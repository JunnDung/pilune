//! Pin của chuột và bàn phím nối qua đầu thu USB 2.4G. Windows không biết mức pin này nên phải hỏi thẳng thiết bị.
//!
//! Thiết bị chỉ trả lời lúc đang thức, nên chỉ hỏi khi người dùng vừa chạm chuột hoặc phím, và thường có số rồi thì năm phút
//! sau mới hỏi lại. Mọi câu hỏi đều chỉ đọc.

mod mouse;
mod nova;

use pilune_core::t;
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::DeviceKind;
use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{BatteryLevel, Data, DeviceBattery};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
    CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;

use super::{Ctx, Source};
use crate::hid::{self, Port, Shape};
use crate::idle::still_ms;

/// Có số rồi thì chừng này sau mới hỏi lại.
const FRESH: Duration = Duration::from_secs(300);
/// Thiết bị không trả lời thì chờ chừng này rồi hỏi lại.
const RETRY: Duration = Duration::from_secs(15);
/// Nhịp xem người dùng đã chạm chuột hay phím chưa, chỉ chạy khi có thiết bị tới lượt hỏi.
const TICK: Duration = Duration::from_secs(2);
/// Bàn phím Sonix đo pin theo điện áp, đèn sáng mạnh là số tụt cả chục phần trăm rồi lại lên. Điện áp chỉ có thể sụt chứ
/// không tự tăng, nên số cao nhất trong khoảng này là số sát thật nhất.
const SAG: Duration = Duration::from_secs(30 * 60);
/// Chưa đủ chừng này lần đọc thì hỏi lại sớm.
const SAG_READS: usize = 4;
/// Vừa chạm trong khoảng này thì coi như thiết bị đang thức.
const AWAKE_MS: u32 = 2_500;
/// Một thiết bị có hàng chục nhóm khung, cắm vào là Windows báo từng nhóm một.
const PLUG_SETTLE: Duration = Duration::from_millis(600);
const ANSWER: Duration = Duration::from_millis(400);

enum Job {
    /// Vừa cắm hoặc rút một thiết bị HID.
    Plugged(Option<String>),
    /// Thẻ pin đang mở hay đóng.
    Open(bool),
    Stop,
}

pub(super) struct Receivers {
    tx: Sender<Job>,
    _plug: Option<PlugWatch>,
}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let (tx, rx) = mpsc::channel();
    let emit = ctx.emit.clone();
    let spawned = thread::Builder::new().name("battery-2g4".into()).spawn(move || run(&rx, &emit));
    drop(spawned);
    Box::new(Receivers { _plug: PlugWatch::new(tx.clone()), tx })
}

impl Source for Receivers {
    fn open(&mut self, on: bool) {
        let _ = self.tx.send(Job::Open(on));
    }
}

impl Drop for Receivers {
    fn drop(&mut self) {
        // Không chờ luồng: nó có thể đang đợi một thiết bị ngủ trả lời.
        let _ = self.tx.send(Job::Stop);
    }
}

/// Windows gọi lại mỗi khi cắm hoặc rút thiết bị HID.
struct PlugWatch {
    handle: HCMNOTIFICATION,
    /// Địa chỉ này đang nằm trong tay Windows tới khi huỷ đăng ký.
    _tx: Box<Sender<Job>>,
}

// SAFETY: Handle đăng ký dùng được ở mọi luồng, chỉ huỷ một lần trong `drop`.
unsafe impl Send for PlugWatch {}

impl PlugWatch {
    fn new(tx: Sender<Job>) -> Option<Self> {
        let tx = Box::new(tx);
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface.ClassGuid = GUID_DEVINTERFACE_HID;
        let mut handle = HCMNOTIFICATION::default();
        let context: *const Sender<Job> = &*tx;
        // SAFETY: `context` trỏ vào `tx`, sống tới sau khi `drop` huỷ đăng ký.
        let status = unsafe { CM_Register_Notification(&filter, Some(context.cast()), Some(plugged), &mut handle) };
        if status == CR_SUCCESS {
            Some(Self { handle, _tx: tx })
        } else {
            None
        }
    }
}

impl Drop for PlugWatch {
    fn drop(&mut self) {
        // SAFETY: Lời gọi này chờ mọi lần gọi lại đang chạy xong, sau đó `_tx` mới được trả.
        unsafe {
            CM_Unregister_Notification(self.handle);
        }
    }
}

unsafe extern "system" fn plugged(
    _: HCMNOTIFICATION, context: *const c_void, action: CM_NOTIFY_ACTION, data: *const CM_NOTIFY_EVENT_DATA, size: u32,
) -> u32 {
    // SAFETY: `context` là `Sender` của `PlugWatch`, còn sống tới khi huỷ đăng ký xong.
    let tx = unsafe { &*context.cast::<Sender<Job>>() };
    // A reconnect can reuse the same interface path before the arrival notifications settle.
    let removed = if action == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL && !data.is_null() {
        let offset = std::mem::offset_of!(CM_NOTIFY_EVENT_DATA, u.DeviceInterface.SymbolicLink);
        let len = (size as usize).saturating_sub(offset) / size_of::<u16>();
        (len > 0).then(|| {
            // SAFETY: The registered interface filter supplies a variable-length UTF-16 link within size bytes.
            let link = unsafe { std::slice::from_raw_parts(data.cast::<u8>().add(offset).cast::<u16>(), len) };
            String::from_utf16_lossy(link.split(|c| *c == 0).next().unwrap_or_default())
        })
    } else {
        None
    };
    let _ = tx.send(Job::Plugged(removed));
    0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Talk {
    /// Chip Compx trong chuột ATK, VXE, Pulsar, Lamzu…
    Compx,
    /// Chip Sonix trong bàn phím cơ AJAZZ, AULA, M87…
    Sonix,
    /// HID++ của Logitech: một đầu thu có tới sáu thiết bị.
    Logitech,
    LogitechDirect,
    UnifyingShort,
    Standard,
    CloudII,
    Nova(nova::Receiver),
    Vaxee(&'static str),
    Pelta,
    Mouse(&'static str, mouse::Protocol),
}

const VAXEE: Talk = Talk::Vaxee("VAXEE");

// Match the USB collection carrying the battery command for each product.
fn vendor_battery(path: &str, vid: u16, pid: u16, shape: Shape, feature: u16) -> Option<Talk> {
    let hardware = path.split('#').nth(1)?.to_ascii_lowercase();
    if !hardware.starts_with("vid_") { return None; }
    let interface = hardware.split('&').find_map(|part| part.strip_prefix("mi_"));
    match (vid, pid, shape, feature) {
        (0x1038, _, _, _) if interface == Some("03") && shape.page == 0xffc0 =>
            nova::Receiver::identify(pid, shape).map(Talk::Nova),
        // Control Center lists the wired mouse IDs separately from the receivers.
        (0x3057, 0x0005 | 0x1001..=0x1009 | 0x1010..=0x1015 | 0x2001 | 0x2002,
            Shape { page: 0xFF05, usage: 1, .. }, 64) => Some(VAXEE),
        (0x3710, 0x5602 | 0x9604, Shape { page: 0xFF05, usage: 1, .. }, 64)
            if interface == Some("01") => {
                Some(Talk::Vaxee(if pid == 0x9604 { "Pulsar eS Xlite" } else { "Pulsar eS" }))
            }
        (0x0B05, 0x1B84 | 0x1B82, Shape { page: 0xFF00, usage: 1, input: 64, output: 64 }, _)
            if interface == Some("03") => Some(Talk::Pelta),
        _ => mouse::identify(vid, pid, interface?, shape, feature).map(|(name, protocol)| Talk::Mouse(name, protocol)),
    }
}

fn direct_logitech(pid: u16) -> bool {
    matches!(pid, 0xC08A | 0xC094 | 0xB012 | 0xB019 | 0xB020 | 0xB023 | 0xB342 | 0xB350 | 0xB35B)
}

fn talk(vid: u16, pid: u16, shape: Shape) -> Option<Talk> {
    match (vid, pid, shape) {
        (0x373B | 0x3554 | 0x3710, _, Shape { page: 0xFF02, usage: 2, input: 17, output: 17 }) => Some(Talk::Compx),
        (0x0C45, 0xFEFE | 0xFDFD, Shape { page: 0xFF60, usage: 0x61, input: 33, output: 33 })
        | (0x05AC, 0x024F, Shape { page: 0xFF60, usage: 0x61, input: 33, output: 33 }) => Some(Talk::Sonix),
        (0x03F0, 0x0696 | 0x018B, Shape { page: 0xFF90, usage: 0x0303, input: 20, output: 52 }) => Some(Talk::CloudII),
        (0x046D, 0xC52B, Shape { page: 0xFF00, usage: 1, input: 7, output: 7 }) => Some(Talk::UnifyingShort),
        (0x046D, _, Shape { page: 0xFF00, usage: 2, input: 20, output: 20 })
        | (0x046D, _, Shape { page: 0xFF43, usage: 0x0302, input: 20, output: 20 }) => match pid {
            0xC500..=0xC5FF => Some(Talk::Logitech),
            _ if direct_logitech(pid) => Some(Talk::LogitechDirect),
            _ => None,
        },
        _ => None,
    }
}

struct Observation {
    slot: u8,
    device: DeviceBattery,
    read_at: Option<Instant>,
}

impl Observation {
    fn new(slot: u8, mut device: DeviceBattery, id: &str) -> Self {
        device.id = if (1..=6).contains(&slot) { format!("hid:{id}:slot:{slot}") } else { id.to_owned() };
        let read_at = device.has_reading().then(Instant::now);
        Self { slot, device, read_at }
    }
}

struct PeltaStatus {
    charging: bool,
    at: Instant,
    until: Instant,
}

struct Dongle {
    id: String,
    path: String,
    input: u16,
    talk: Talk,
    devices: Vec<Observation>,
    /// Các số vừa đọc, chỉ cho loại đo theo điện áp.
    recent: Vec<(Instant, u8)>,
    due: Instant,
    pelta_status: Option<PeltaStatus>,
}

pub(super) fn device_info(emit: &Emit) {
    emit(Event::Widget(WidgetData::Machine(Data::DeviceInfo(hid::diagnostics()))));
}

fn publish(dongles: &[Dongle], sent: &mut Option<Vec<DeviceBattery>>, emit: &Emit) {
    let list = merged(dongles);
    if sent.as_ref() != Some(&list) {
        *sent = Some(list.clone());
        emit(Event::Widget(WidgetData::Machine(Data::ReceiverBatteries(list))));
    }
}

fn run(rx: &Receiver<Job>, emit: &Emit) {
    let mut dongles = scan(Vec::new());
    let mut sent = None;
    // Lần đầu hỏi luôn: người dùng thường vừa bật tiện ích.
    let mut force = true;
    let mut opened_at = None::<Instant>;
    let mut rescanned = false;
    loop {
        let force_now = std::mem::take(&mut force);
        let just_scanned = std::mem::take(&mut rescanned);
        let open = opened_at.is_some();
        let due = |d: &Dongle, visible: bool| {
            force_now || (d.due <= Instant::now() && (visible || (d.watch_charging() && just_scanned) || still_ms() < AWAKE_MS))
        };
        for i in 0..dongles.len() {
            let d = &dongles[i];
            if d.talk != Talk::Standard { continue; }
            // Renew the preferred level while the visible Pelta is being watched, even without input.
            let watching = open && d.devices[0].read_at.is_some()
                && dongles.iter().any(|p| p.talk == Talk::Pelta && p.id == d.id);
            if !due(d, watching) { continue; }
            let level = hid::read_battery(&d.path);
            let obs = &mut dongles[i].devices[0];
            obs.device.percent = level.map(|l| l.0);
            obs.device.charging = level.and_then(|l| l.1).unwrap_or(false);
            obs.read_at = level.map(|_| Instant::now());
            dongles[i].due = Instant::now() + FRESH;
        }
        for i in 0..dongles.len() {
            let d = &dongles[i];
            if d.talk == Talk::Standard { continue; }
            let standard = if matches!(d.talk, Talk::Vaxee(_) | Talk::Pelta | Talk::Mouse(..) | Talk::Nova(_)) {
                dongles.iter().filter(|s| s.talk == Talk::Standard && s.id == d.id)
                    .filter_map(|s| s.devices[0].read_at)
                    .filter(|at| at.elapsed() < FRESH).max()
            } else { None };
            // Allow a bounded wake-up window even if the first level was pending.
            let visible = open && match d.talk {
                Talk::Pelta => standard.is_some() || d.devices[0].read_at.is_some_and(|at| at.elapsed() < FRESH)
                    || opened_at.is_some_and(|at| at.elapsed() < RETRY * 3),
                VAXEE => d.devices[0].read_at.is_some(),
                _ => false,
            };
            if !due(d, visible) { continue; }
            if d.talk == Talk::Pelta {
                dongles[i].ask_pelta(open, standard.is_some());
                continue;
            }
            if let Some(at) = standard {
                dongles[i].due = at + FRESH;
                continue;
            }
            dongles[i].ask(open);
        }
        publish(&dongles, &mut sent, emit);

        // An early refresh of one slot must not postpone expiry of its siblings.
        let now = Instant::now();
        let expiry = dongles.iter().flat_map(|d| &d.devices)
            .filter_map(|obs| obs.read_at.map(|at| at + FRESH)).filter(|at| *at > now);
        let status_expiry = dongles.iter().filter_map(|d| d.pelta_status.as_ref().map(|s| s.until)).filter(|at| *at > now);
        let job = match dongles.iter().map(|d| d.due).chain(expiry).chain(status_expiry).min() {
            Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now()).max(TICK)),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Job::Open(on)) => { opened_at = on.then(Instant::now); force |= on; }
            Ok(Job::Plugged(mut removed)) => {
                loop {
                    if let Some(path) = removed.take() {
                        dongles.retain(|d| !d.path.eq_ignore_ascii_case(&path));
                        publish(&dongles, &mut sent, emit);
                    }
                    match rx.recv_timeout(PLUG_SETTLE) {
                        Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                        Ok(Job::Open(on)) => { opened_at = on.then(Instant::now); force |= on; }
                        Ok(Job::Plugged(path)) => removed = path,
                        Err(RecvTimeoutError::Timeout) => break,
                    }
                }
                dongles = scan(dongles);
                rescanned = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Các đầu thu đang cắm. Cái nào còn đó thì giữ nguyên số đã đọc.
fn scan(mut old: Vec<Dongle>) -> Vec<Dongle> {
    let mut out = Vec::new();
    for (path, vid, pid) in hid::list(|_, _| true) {
        let Some(hid::Collection { shape, feature, battery, attributes }) = hid::inspect(&path) else { continue };
        let (vid, pid) = attributes.unwrap_or((vid, pid));
        let vendor = talk(vid, pid, shape).or_else(|| vendor_battery(&path, vid, pid, shape, feature));
        if vendor.is_none() && battery.is_none() { continue; }
        let id = hid::battery_id(&path);
        for talk in [vendor, battery.as_ref().map(|_| Talk::Standard)].into_iter().flatten() {
            if let Some(i) = old.iter().position(|d| d.path == path && d.id == id && d.talk == talk) {
                out.push(old.swap_remove(i));
                continue;
            }
            let devices = match talk {
                Talk::Compx => Some(hid::identity(vid, pid, DeviceKind::Mouse)),
                Talk::Sonix => Some(hid::identity(vid, pid, DeviceKind::Keyboard)),
                Talk::CloudII => Some((DeviceKind::Headphones, "HyperX Cloud II Wireless".into())),
                Talk::Nova(rx) => Some((DeviceKind::Headphones, rx.name.into())),
                Talk::Vaxee(name) | Talk::Mouse(name, _) => Some((DeviceKind::Mouse, name.into())),
                Talk::Pelta => Some((DeviceKind::Headphones, "ROG Pelta".into())),
                Talk::Standard => battery.clone(),
                Talk::Logitech | Talk::LogitechDirect | Talk::UnifyingShort => None,
            };
            out.push(Dongle {
                path: path.clone(),
                id: id.clone(),
                input: shape.input,
                talk,
                devices: devices.into_iter().map(|(kind, name)| Observation::new(0, DeviceBattery {
                    id: String::new(), name, kind, percent: None, level: None, charging: false,
                }, &id)).collect(),
                recent: vec![],
                due: Instant::now(),
                pelta_status: None,
            });
        }
    }
    out
}

fn merged(dongles: &[Dongle]) -> Vec<DeviceBattery> {
    let now = Instant::now();
    let mut out: Vec<(bool, Option<Instant>, DeviceBattery)> = Vec::new();
    for d in dongles {
        for obs in &d.devices {
            let at = obs.read_at.filter(|at| now.duration_since(*at) < FRESH);
            let standard = d.talk == Talk::Standard;
            if standard && at.is_none() { continue; }
            let mut device = obs.device.clone();
            if at.is_none() {
                device.percent = None;
                device.level = None;
                device.charging = false;
            }
            if let Some((preferred, time, old)) = out.iter_mut().find(|(_, _, old)| old.id == device.id) {
                if old.kind == DeviceKind::Other && device.kind != DeviceKind::Other {
                    old.kind = device.kind;
                    old.name.clone_from(&device.name);
                }
                if (standard, at) > (*preferred, *time) {
                    (*preferred, *time) = (standard, at);
                    (old.percent, old.level, old.charging) = (device.percent, device.level, device.charging);
                }
            } else {
                out.push((standard, at, device));
            }
        }
    }
    // A validated Pelta status takes precedence regardless of which endpoint supplied the level.
    for d in dongles {
        if let Some(status) = &d.pelta_status
            && let Some((_, Some(at), device)) = out.iter_mut().find(|(_, _, device)| device.id == d.id)
        {
            // Expiry must not resurrect an older, conflicting standard report.
            if status.until > now {
                device.charging = status.charging;
            } else if *at <= status.at {
                device.charging = false;
            }
        }
    }
    let read: Vec<_> = out.iter().filter(|(_, at, _)| at.is_some()).map(|(_, _, d)| (d.kind, d.name.clone())).collect();
    // A mouse on its cable is a second USB device. Its receiver has nothing to say meanwhile.
    out.into_iter()
        .filter(|(_, at, d)| at.is_some() || !read.iter().any(|(kind, name)| (*kind, name) == (d.kind, &d.name)))
        .map(|(_, _, device)| device)
        .collect()
}

impl Dongle {
    fn watch_charging(&self) -> bool {
        matches!(self.talk, VAXEE | Talk::Pelta | Talk::Nova(_))
    }

    fn ask_pelta(&mut self, open: bool, standard: bool) {
        let result = Port::open(&self.path, self.input).and_then(|port| {
            // A fresh standard level only needs command 08. Otherwise wait for a valid 07 after wake.
            if !standard {
                match pelta_query(&port, 7)? {
                    PeltaReply::Data([_, percent @ 0..=100]) => {
                        let obs = &mut self.devices[0];
                        obs.device.percent = Some(percent);
                        obs.read_at = Some(Instant::now());
                    }
                    PeltaReply::Data(_) => return None, // FE is pending after wake.
                    PeltaReply::Asleep => return Some(PeltaReply::Asleep),
                }
            }
            pelta_query(&port, 8)
        });
        let now = Instant::now();
        let interval = Duration::from_secs(if open { 5 } else { 60 });
        match result {
            Some(PeltaReply::Data([value @ 0..=1, _])) => {
                let until = now + Duration::from_secs(if open { 12 } else { 75 });
                self.pelta_status = Some(PeltaStatus { charging: value == 1, at: now, until });
                self.due = now + interval;
            }
            Some(PeltaReply::Asleep) => {
                self.devices[0].read_at = None;
                self.pelta_status = None;
                self.due = now + RETRY;
            }
            _ => {
                // A timeout cannot confirm unplugging or extend the last confirmation.
                if open && let Some(status) = &mut self.pelta_status {
                    status.until = status.until.min(status.at + Duration::from_secs(12));
                }
                self.due = now + if standard || self.devices[0].read_at.is_some_and(|at| at.elapsed() < FRESH) {
                    interval
                } else { RETRY };
            }
        }
    }

    fn ask(&mut self, open: bool) {
        for obs in &mut self.devices { obs.device.charging = false; }
        let port = if matches!(self.talk, Talk::Vaxee(_))
            || matches!(self.talk, Talk::Mouse(_, protocol) if protocol.feature_only())
        {
            Port::open_feature(&self.path)
        } else {
            Port::open(&self.path, self.input)
        };
        let answered = port.is_some_and(|port| self.read(&port));
        let now = Instant::now();
        // An explicit refresh can encounter sleep or a pending level before the old value expires.
        if !answered && matches!(self.talk, Talk::Vaxee(_) | Talk::Mouse(..) | Talk::Nova(_)) {
            self.devices[0].read_at = None;
        }
        let settled = self.talk != Talk::Sonix || self.recent.len() >= SAG_READS;
        self.due = now + if answered && self.watch_charging() {
            Duration::from_secs(if open { 15 } else { 60 })
        } else if answered && settled {
            FRESH
        } else {
            RETRY
        };
    }

    fn read(&mut self, port: &Port) -> bool {
        let level = match self.talk {
            Talk::Standard | Talk::Pelta => unreachable!(),
            Talk::Vaxee(_) => vaxee_level(port),
            Talk::Mouse(_, protocol) => protocol.read(port),
            Talk::Nova(rx) => rx.read(port),
            Talk::CloudII => cloud_level(|request| {
                port.ask(&request, Duration::from_secs(1), |frame| {
                    (frame.len() == 20 && frame[..4] == request[..4]).then(|| [frame[4], frame[7]])
                })
            }),
            Talk::Compx => port.ask(&compx_request(), ANSWER, compx_level),
            Talk::Sonix => port.ask(&sonix_request(), ANSWER, |f| sonix_level(f).map(|p| (p, false))),
            Talk::UnifyingShort => {
                self.devices = (1..=6).filter_map(|slot| {
                    let device = legacy_device(slot, |request| {
                        port.ask(&request, ANSWER, |f| {
                            if f.len() != 7 || f[..2] != request[..2] { return None; }
                            if f[2..5] == [0x8F, request[2], request[3]] { return Some(Err(f[5])); }
                            (f[2..4] == request[2..4]).then(|| Ok([f[4], f[5], f[6]]))
                        })
                    })?;
                    Some(Observation::new(slot, device, &self.id))
                }).collect();
                // A receiver with only modern peripherals should not trigger rapid retries.
                return true;
            }
            Talk::Logitech | Talk::LogitechDirect => {
                let mut any = false;
                for slot in if self.talk == Talk::LogitechDirect { 255..=255 } else { 1..=6 } {
                    let mut responded = false;
                    let found = logitech_device(|index, func, params| {
                        let reply = port.ask(&logitech_request(slot, index, func, params), ANSWER, |f| {
                            logitech_answer(f, slot, index, func)
                        });
                        responded |= reply.is_some();
                        reply.flatten()
                    });
                    let Some(found) = found else {
                        // A partial reply cannot establish that the same peripheral still owns this slot.
                        self.devices.retain(|d| d.slot != slot || (!responded
                            && d.read_at.is_some_and(|at| at.elapsed() < FRESH * 2)));
                        continue;
                    };
                    // Replace the entire slot even when the new occupant has no battery feature.
                    let obs = Observation::new(slot, found, &self.id);
                    // An awake device without a supported level needs no rapid retries.
                    any = true;
                    match self.devices.iter_mut().find(|d| d.slot == slot) {
                        Some(d) => *d = obs,
                        None => self.devices.push(obs),
                    }
                }
                return any;
            }
        };
        let (Some((mut percent, charging)), Some(obs)) = (level, self.devices.first_mut()) else { return false };
        let d = &mut obs.device;
        obs.read_at = Some(Instant::now());
        if self.talk == Talk::Sonix {
            percent = steady(&mut self.recent, Instant::now(), percent);
        }
        (d.percent, d.charging) = (Some(percent), charging);
        true
    }
}

fn vaxee_level(port: &Port) -> Option<(u8, bool)> {
    let ask = |cmd| {
        let mut request = [0; 64];
        request[..5].copy_from_slice(&[0x0E, 0xA5, cmd, 1, 1]);
        port.feature(&request, Duration::from_millis(100), 6, |frame| {
            let data = frame.strip_prefix(&[0x0E]).unwrap_or(frame).strip_prefix(&[0xA5, cmd])?;
            match data {
                [3, 1, 1, value, ..] => Some(*value),
                // A short zero reply is indistinguishable from an echo of the request.
                [1, 1, value, ..] if *value != 0 => Some(*value),
                _ => None,
            }
        })
    };
    let steps @ 1..=20 = ask(0x0B)? else { return None };
    Some((steps * 5, ask(0x10).is_some_and(|v| v != 0)))
}

enum PeltaReply {
    Data([u8; 2]),
    Asleep,
}

fn pelta_query(port: &Port, cmd: u8) -> Option<PeltaReply> {
    let mut request = [0; 64];
    request[..3].copy_from_slice(&[0xCC, 0x12, cmd]);
    // The first reply after reconnect can take 750 ms. Skip unsolicited level and wake events.
    port.ask_fresh(&request, Duration::from_millis(1200), |frame| match frame {
        [0xCC, 0xFF, 0xAA, ..] => Some(None),
        [0xCC, 0x12, code, 0, 0, a, b, _, ..] if *code == cmd => {
            Some(Some(match [*a, *b] {
                [0xFF, 0xAA] => PeltaReply::Asleep,
                data => PeltaReply::Data(data),
            }))
        }
        _ => None,
    }).flatten()
}


// HyperX Cloud II Wireless: level and charger are separate read-only commands.
fn cloud_level(mut ask: impl FnMut([u8; 52]) -> Option<[u8; 2]>) -> Option<(u8, bool)> {
    let mut request = [0; 52];
    request[..4].copy_from_slice(&[6, 0xFF, 0xBB, 2]);
    let [_, percent @ 0..=100] = ask(request)? else { return None };
    request[3] = 3;
    Some((percent, ask(request).is_some_and(|[status, _]| status == 1)))
}

// ---- Compx ----

/// Khung 17 byte: mã khung 8, lệnh 4 hỏi nguồn điện, byte cuối là 0x55 trừ tổng các byte trước.
fn compx_request() -> [u8; 17] {
    let mut f = [0; 17];
    (f[0], f[1]) = (8, 4);
    f[16] = compx_sum(&f);
    f
}

fn compx_sum(frame: &[u8]) -> u8 {
    frame[..16].iter().fold(0x55, |sum: u8, b| sum.wrapping_sub(*b))
}

/// Phần trăm và đang sạc hay không.
fn compx_level(f: &[u8]) -> Option<(u8, bool)> {
    let ok = f.len() == 17 && f[..2] == [8, 4] && f[16] == compx_sum(f) && f[6] <= 100;
    ok.then(|| (f[6], f[7] == 1))
}

// ---- Sonix ----

/// Khung 33 byte: mã khung 0, lệnh `20 01`, byte cuối là tổng các byte trước.
fn sonix_request() -> [u8; 33] {
    let mut f = [0; 33];
    (f[1], f[2], f[32]) = (0x20, 1, 0x21);
    f
}

/// Bàn phím tắt hoặc không ở chế độ 2.4G thì đầu thu trả 0.
fn sonix_level(f: &[u8]) -> Option<u8> {
    let ok = f.len() == 33 && f[..4] == [0, 0x20, 1, 0] && (1..=100).contains(&f[4]);
    ok.then(|| f[4])
}

/// Ghi thêm một lần đọc, trả số cao nhất trong [`SAG`] vừa qua.
fn steady(recent: &mut Vec<(Instant, u8)>, now: Instant, percent: u8) -> u8 {
    recent.retain(|(at, _)| now.saturating_duration_since(*at) < SAG);
    recent.push((now, percent));
    recent.iter().map(|r| r.1).max().unwrap_or(percent)
}

// ---- Logitech ----

/// Số nhận ra câu trả lời của mình giữa câu trả lời cho phần mềm khác.
const SOFTWARE: u8 = 0x0B;

// HID++ 1.0 rejects the protocol version query with INVALID_SUB_ID_COMMAND.
// Only then read the charge register, falling back to coarse levels on older devices.
fn legacy_device(slot: u8, mut ask: impl FnMut([u8; 7]) -> Option<Result<[u8; 3], u8>>) -> Option<DeviceBattery> {
    if ask([0x10, slot, 0, 0x10 | SOFTWARE, 0, 0, 0xA5])? != Err(1) {
        return None;
    }
    let mut read = |reg| ask([0x10, slot, 0x81, reg, 0, 0, 0])?.ok();
    let (percent, level, charging) = match read(0x0D) {
        Some([p @ 0..=100, _, status]) if matches!(status & 0xF0, 0x30 | 0x50 | 0x90) => (Some(p), None, status & 0xF0 == 0x50),
        _ => {
            let [level, state, _] = read(7)?;
            let band = match level {
                1 => BatteryLevel::Empty,
                3 => BatteryLevel::Low,
                5 => BatteryLevel::Medium,
                7 => BatteryLevel::Full,
                _ => return None,
            };
            (None, Some(band), state & 0x23 == 0x21)
        }
    };
    Some(DeviceBattery {
        id: String::new(), name: format!("Logitech Unifying #{slot}"), kind: DeviceKind::Other,
        percent, level, charging,
    })
}

fn logitech_request(slot: u8, index: u8, func: u8, params: [u8; 3]) -> [u8; 20] {
    let mut f = [0; 20];
    f[..4].copy_from_slice(&[0x11, slot, index, func << 4 | SOFTWARE]);
    f[4..7].copy_from_slice(&params);
    f
}

/// `Some(None)` là thiết bị báo lỗi, không cần chờ thêm.
fn logitech_answer(f: &[u8], slot: u8, index: u8, func: u8) -> Option<Option<[u8; 16]>> {
    let call = func << 4 | SOFTWARE;
    if f.len() != 20 || f[0] != 0x11 || (f[1] != slot && !(slot == 255 && f[1] == 0)) {
        return None;
    }
    if f[2..5] == [0xFF, index, call] {
        return Some(None);
    }
    (f[2..4] == [index, call]).then(|| f[4..].try_into().ok())
}

/// Đọc tên và pin của một thiết bị HID++ 2.0. `call(mục, hàm, tham số)` trả 16 byte, hoặc `None` khi im lặng.
fn logitech_device(mut call: impl FnMut(u8, u8, [u8; 3]) -> Option<[u8; 16]>) -> Option<DeviceBattery> {
    let feature = |call: &mut dyn FnMut(u8, u8, [u8; 3]) -> Option<[u8; 16]>, id: u16| {
        let [hi, lo] = id.to_be_bytes();
        call(0, 0, [hi, lo, 0]).map(|r| r[0])
    };
    // Im lặng ngay câu đầu là ô trống hoặc thiết bị đang ngủ.
    let naming = feature(&mut call, 0x0005)?;
    let mut name = String::new();
    let mut kind = DeviceKind::Other;
    if naming != 0 {
        let len = call(naming, 0, [0; 3])?[0];
        while name.len() < usize::from(len) {
            let part = call(naming, 1, [name.len() as u8, 0, 0])?;
            let part = part.iter().take(usize::from(len) - name.len()).take_while(|b| (b' '..=b'~').contains(*b));
            let part: String = part.map(|b| char::from(*b)).collect();
            if part.is_empty() {
                break;
            }
            name.push_str(&part);
        }
        kind = match call(naming, 2, [0; 3])?[0] {
            0 | 2 => DeviceKind::Keyboard,
            3..=5 => DeviceKind::Mouse,
            _ => DeviceKind::Other,
        };
    }
    let mut level = None;
    for (id, func) in [(0x1004, 1), (0x1000, 0), (0x1001, 0)] {
        match feature(&mut call, id)? {
            0 => {}
            index => {
                level = logitech_level(id, call(index, func, [0; 3])?);
                break;
            }
        }
    }
    let name = hid::model(&name).map_or(t!("Thiết bị Logitech", "Logitech device").into(), |m| format!("Logitech {m}"));
    let (percent, level, charging) = level.unwrap_or_default();
    Some(DeviceBattery { id: String::new(), name, kind, percent, level, charging })
}

fn logitech_level(feature: u16, r: [u8; 16]) -> Option<(Option<u8>, Option<BatteryLevel>, bool)> {
    let percent = |p: u8| (1..=100).contains(&p).then_some(p);
    match feature {
        // Unified battery may expose only a coarse level flag.
        0x1004 => {
            let percent = percent(r[0]);
            let band = match (percent, r[1], r[2]) {
                (Some(_), _, _) => None,
                (_, _, 3) | (_, 8, _) => Some(BatteryLevel::Full),
                (_, 4, _) => Some(BatteryLevel::Medium),
                (_, 2, _) => Some(BatteryLevel::Low),
                (_, 1, _) => Some(BatteryLevel::Empty),
                _ => None,
            };
            Some((percent, band, matches!(r[2], 1 | 2 | 4)))
        }
        // Đời cũ: phần trăm, mức kế, trạng thái (1, 2, 4 đang sạc, 3 đầy).
        0x1000 => Some((percent(r[0]).or((r[2] == 3).then_some(100)), None, matches!(r[2], 1 | 2 | 4))),
        // Chỉ báo điện áp.
        0x1001 => Some((Some(li_ion_percent(u16::from_be_bytes([r[0], r[1]]))), None, r[2] & 0x83 == 0x80)),
        _ => None,
    }
}

/// Phần trăm của một viên pin Li-ion theo điện áp lúc đang xả.
fn li_ion_percent(mv: u16) -> u8 {
    const CURVE: [(u16, u8); 13] = [
        (4186, 100), (4067, 90), (3989, 80), (3922, 70), (3859, 60), (3811, 50), (3778, 40), (3751, 30), (3717, 20),
        (3671, 10), (3646, 5), (3579, 2), (3500, 0),
    ];
    let Some(i) = CURVE.iter().position(|(at, _)| mv >= *at) else { return 0 };
    if i == 0 {
        return 100;
    }
    let ((lo_mv, lo), (hi_mv, hi)) = (CURVE[i], CURVE[i - 1]);
    lo + ((u32::from(mv - lo_mv) * u32::from(hi - lo)) / u32::from(hi_mv - lo_mv)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Đọc từ chuột và bàn phím thật.
    const MOUSE: [u8; 17] = [8, 4, 0, 0, 0, 2, 0x37, 0, 0x0F, 0xBF, 0, 0, 0, 0, 0, 0, 0x42];
    const MOUSE_LINK: [u8; 17] = [8, 3, 0, 0, 0, 1, 1, 0xF2, 0x14, 0x4C, 0, 0, 0, 0, 0, 0, 0xF6];

    fn keyboard(level: u8) -> [u8; 33] {
        let mut f = [0; 33];
        (f[1], f[2], f[4], f[32]) = (0x20, 1, level, 0x21 + level);
        f
    }

    #[test]
    fn compx_reads_level_and_charging_only_from_a_valid_frame() {
        assert_eq!(compx_request()[16], 0x49);
        assert_eq!(compx_level(&MOUSE), Some((55, false)));
        assert_eq!(compx_level(&MOUSE_LINK), None);
        let mut f = MOUSE;
        f[7] = 1;
        assert_eq!(compx_level(&f), None, "sai tổng kiểm");
        f[16] -= 1;
        assert_eq!(compx_level(&f), Some((55, true)));
        assert_eq!(compx_level(&MOUSE[..16]), None);
    }

    #[test]
    fn cloud_reads_only_level_and_charge_state() {
        for status in [0, 1, 2, 255] {
            let level = cloud_level(|q| {
                assert_eq!(q[..3], [6, 255, 187]);
                assert_eq!(q[4..], [0; 48]);
                match q[3] {
                    2 => Some([0, 77]),
                    3 => Some([status, 0]),
                    _ => panic!(),
                }
            });
            assert_eq!(level, Some((77, status == 1)));
        }
        assert_eq!(cloud_level(|_| Some([1, 255])), None);
    }

    #[test]
    fn sonix_reads_level_and_ignores_zero() {
        assert_eq!(sonix_level(&keyboard(0x1B)), Some(27));
        assert_eq!(sonix_level(&keyboard(0)), None);
        assert_eq!(sonix_level(&keyboard(101)), None);
        assert_eq!(sonix_level(&[0; 33]), None);
    }

    /// Số thật của một bàn phím trong vài phút: đèn bật thì tụt, rồi lại lên.
    #[test]
    fn a_sagging_keyboard_keeps_its_highest_recent_level() {
        let (mut recent, start) = (vec![], Instant::now());
        let mut at = |mins: u64, p| steady(&mut recent, start + Duration::from_secs(mins * 60), p);
        assert_eq!([at(0, 8), at(1, 21), at(2, 23), at(3, 22), at(20, 9)], [8, 21, 23, 23, 23]);
        // Tụt thật thì nửa giờ sau số cũng xuống theo.
        assert_eq!([at(33, 19), at(51, 18)], [19, 19]);
        assert_eq!(at(64, 95), 95, "vừa sạc thì lên ngay");
    }

    #[test]
    fn only_the_battery_collection_is_asked() {
        let s = |page, usage, input, output| Shape { page, usage, input, output };
        assert_eq!(talk(0x373B, 0x11FE, s(0xFF02, 2, 17, 17)), Some(Talk::Compx));
        assert_eq!(talk(0x373B, 0x11FE, s(0xFF06, 2, 49, 49)), None);
        assert_eq!(talk(0x0C45, 0xFEFE, s(0xFF60, 0x61, 33, 33)), Some(Talk::Sonix));
        assert_eq!(talk(0x0C45, 0xFEFE, s(0xFF60, 0x61, 65, 65)), None);
        assert_eq!(talk(0x046D, 0xC52B, s(0xFF00, 2, 20, 20)), Some(Talk::Logitech));
        assert_eq!(talk(0x046D, 0xC52B, s(0xFF00, 1, 7, 7)), Some(Talk::UnifyingShort));
        assert_eq!(talk(0x046D, 0xB023, s(0xFF43, 0x0302, 20, 20)), Some(Talk::LogitechDirect));
        assert_eq!(talk(0x046D, 0xC08A, s(0xFF00, 2, 20, 20)), Some(Talk::LogitechDirect));
        assert_eq!(talk(0x046D, 0x0825, s(0xFF00, 2, 20, 20)), None);
        assert_eq!(talk(0x0C45, 0x6366, s(0xFF60, 0x61, 33, 33)), None);
        assert_eq!(talk(0x03F0, 0x0696, s(0xFF90, 0x303, 20, 52)), Some(Talk::CloudII));
        assert_eq!(talk(0x03F0, 0x0696, s(0xFF90, 0x303, 20, 53)), None);
        assert_eq!(talk(0x03F0, 0x0697, s(0xFF90, 0x303, 20, 52)), None);
    }

    /// Một con chuột HID++ 2.0 giả: tên ở mục 3, pin hợp nhất ở mục 6.
    fn fake_mouse(index: u8, func: u8, p: [u8; 3]) -> Option<[u8; 16]> {
        let name = b"G304 Lightspeed Wireless Gaming Mouse";
        let mut r = [0; 16];
        match (index, func) {
            (0, 0) => r[0] = match u16::from_be_bytes([p[0], p[1]]) { 0x0005 => 3, 0x1004 => 6, _ => 0 },
            (3, 0) => r[0] = name.len() as u8,
            (3, 1) => {
                let rest = &name[p[0].into()..];
                let n = rest.len().min(16);
                r[..n].copy_from_slice(&rest[..n]);
            }
            (3, 2) => r[0] = 3,
            (6, 1) => (r[0], r[2]) = (64, 1),
            _ => return None,
        }
        Some(r)
    }

    #[test]
    fn logitech_reads_name_kind_and_battery() {
        let d = logitech_device(fake_mouse).unwrap();
        assert_eq!(d, DeviceBattery { id: String::new(), name: "Logitech G304 Lightspeed".into(), kind: DeviceKind::Mouse, percent: Some(64), level: None, charging: true });
        assert_eq!(logitech_device(|_, _, _| None), None, "ô trống");
        assert_eq!(logitech_level(0x1000, [0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Some((Some(100), None, false)));
        assert_eq!([4300, 4186, 3835, 3500, 3000].map(li_ion_percent), [100, 100, 55, 0, 0]);
    }

    #[test]
    fn full_or_faulted_batteries_do_not_show_a_bolt() {
        for feature in [0x1000, 0x1004, 0x1001] {
            let mut reply = [0; 16];
            for state in [0, 1, 2, 3, 4, 5, 6, 0x80, 0x81, 0x82, 0x83] {
                reply[2] = state;
                let expected = if feature == 0x1001 { state == 0x80 } else { matches!(state, 1 | 2 | 4) };
                assert_eq!(logitech_level(feature, reply).unwrap().2, expected);
            }
        }
    }

    #[test]
    fn coarse_levels_are_never_displayed_as_percentages() {
        use BatteryLevel::*;
        for (flag, code, expected) in [(1, 1, Empty), (2, 3, Low), (4, 5, Medium), (8, 7, Full)] {
            let mut data = [0; 16];
            data[1] = flag;
            assert_eq!(logitech_level(0x1004, data), Some((None, Some(expected), false)));
            data[0] = 42;
            assert_eq!(logitech_level(0x1004, data), Some((Some(42), None, false)));
            let d = legacy_device(1, |q| match q[3] {
                0x1B => Some(Err(1)),
                13 => Some(Err(2)),
                7 => Some(Ok([code, 0x21, 0])),
                _ => panic!(),
            }).unwrap();
            assert_eq!((d.percent, d.level, d.charging), (None, Some(expected), true));
        }
    }

    #[test]
    fn legacy_reads_only_after_version_confirmation() {
        assert!(legacy_device(2, |q| { assert_eq!(q[2], 0); Some(Ok([2, 0, 0xA5])) }).is_none());
        for (status, charging) in [(0x30, false), (0x51, true), (0x90, false)] {
            let d = legacy_device(2, |q| match q {
                [0x10, 2, 0, 0x1B, 0, 0, 0xA5] => Some(Err(1)),
                [0x10, 2, 0x81, 13, 0, 0, 0] => Some(Ok([72, 0, status])),
                _ => panic!(),
            }).unwrap();
            assert_eq!((d.percent, d.charging), (Some(72), charging));
        }
    }

    #[test]
    fn logitech_answers_are_matched_to_the_question() {
        let mut f = [0u8; 20];
        f[..5].copy_from_slice(&[0x11, 2, 6, 0x1B, 64]);
        assert_eq!(logitech_answer(&f, 2, 6, 1).unwrap().unwrap()[0], 64);
        assert_eq!(logitech_answer(&f, 1, 6, 1), None);
        f[1] = 0;
        assert!(logitech_answer(&f, 255, 6, 1).is_some());
        f[0] = 0x10;
        assert_eq!(logitech_answer(&f, 255, 6, 1), None);
        assert_eq!(logitech_answer(&f, 2, 6, 0), None);
        f[..5].copy_from_slice(&[0x11, 2, 0xFF, 6, 0x1B]);
        assert_eq!(logitech_answer(&f, 2, 6, 1), Some(None));
    }

    #[test]
    fn matching_device_ids_keep_only_the_newest_number() {
        let now = Instant::now();
        let dongle = |percent, charging, read_at| Dongle {
            id: "hid:1".into(),
            path: String::new(),
            input: 17,
            talk: Talk::Compx,
            devices: vec![Observation {
                slot: 0, read_at,
                device: DeviceBattery { id: "hid:1".into(), name: "A9".into(), kind: DeviceKind::Mouse, percent, level: None, charging },
            }],
            recent: vec![],
            due: now,
            pelta_status: None,
        };
        let list = merged(&[dongle(Some(20), false, Some(now)), dongle(Some(95), true, Some(now + TICK)), dongle(None, false, None)]);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].percent, list[0].charging), (Some(95), true));

        // Its cable and its receiver are two USB devices. Two mice of one model that both answer stay apart.
        let other = |mut d: Dongle| { d.id = "hid:2".into(); d.devices[0].device.id = "hid:2".into(); d };
        let list = merged(&[dongle(None, false, None), other(dongle(Some(95), true, Some(now)))]);
        assert_eq!(list.iter().map(|d| (&*d.id, d.percent)).collect::<Vec<_>>(), [("hid:2", Some(95))]);
        assert_eq!(merged(&[dongle(Some(20), false, Some(now)), other(dongle(Some(95), true, Some(now)))]).len(), 2);
        assert_eq!(merged(&[dongle(None, false, None), other(dongle(None, false, None))]).len(), 2);
    }

    /// Hỏi thiết bị thật nếu máy có: danh sách phải về ngay cả khi mọi thứ đang ngủ.
    #[test]
    fn real_receivers_are_listed_right_after_start() {
        let (tx, rx) = mpsc::channel();
        let (stop, jobs) = mpsc::channel();
        let emit: Emit = std::sync::Arc::new(move |e| {
            if let Event::Widget(WidgetData::Machine(Data::ReceiverBatteries(list))) = e {
                let _ = tx.send(list);
            }
        });
        let plug = PlugWatch::new(stop.clone());
        assert!(plug.is_some(), "Windows phải nhận đăng ký báo cắm rút");
        thread::spawn(move || run(&jobs, &emit));
        let list = rx.recv_timeout(Duration::from_secs(10)).expect("phải báo danh sách, kể cả khi trống");
        println!("{list:?}");
        assert!(list.iter().all(|d| !d.name.is_empty() && d.percent.is_none_or(|p| p <= 100)));
        let _ = stop.send(Job::Stop);
    }
}
