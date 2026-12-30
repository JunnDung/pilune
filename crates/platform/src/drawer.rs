//! Dock normal app windows over the pill page: place, topmost, hide, and restore on release.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pilune_core::data::{Rect, WindowId};
use pilune_core::msg::{DrawerRefuse, Effect, Emit, Event};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED, DwmGetWindowAttribute, DwmSetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST,
    HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, IsZoomed, SW_HIDE, SW_MAXIMIZE, SW_SHOWNOACTIVATE, SW_SHOWNA,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetWindowPlacement, SetWindowPos, ShowWindowAsync, WINDOWPLACEMENT, WS_EX_TOPMOST, WS_THICKFRAME, WPF_ASYNCWINDOWPLACEMENT,
};

use crate::apps::query_exe_and_start;
use crate::clips::{is_self_elevated, is_window_elevated};

const TRANSITIONS_ON: u32 = 1;
const TRANSITIONS_OFF: u32 = 0;
const STABLE_POLL: Duration = Duration::from_millis(10);
const STABLE_UNCHANGED: Duration = Duration::from_millis(120);
const STABLE_MAX: Duration = Duration::from_millis(400);
const QUIT_RELEASE_BUDGET: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PlacementSer {
    show: u32,
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
    norm_left: i32,
    norm_top: i32,
    norm_right: i32,
    norm_bottom: i32,
}

impl PlacementSer {
    fn from_win(p: &WINDOWPLACEMENT) -> Self {
        Self {
            show: p.showCmd,
            min_x: p.ptMinPosition.x,
            min_y: p.ptMinPosition.y,
            max_x: p.ptMaxPosition.x,
            max_y: p.ptMaxPosition.y,
            norm_left: p.rcNormalPosition.left,
            norm_top: p.rcNormalPosition.top,
            norm_right: p.rcNormalPosition.right,
            norm_bottom: p.rcNormalPosition.bottom,
        }
    }

    fn to_win(&self) -> WINDOWPLACEMENT {
        WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: self.show,
            ptMinPosition: windows::Win32::Foundation::POINT { x: self.min_x, y: self.min_y },
            ptMaxPosition: windows::Win32::Foundation::POINT { x: self.max_x, y: self.max_y },
            rcNormalPosition: RECT {
                left: self.norm_left,
                top: self.norm_top,
                right: self.norm_right,
                bottom: self.norm_bottom,
            },
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JournalEntry {
    window: WindowId,
    pid: u32,
    start: u64,
    placement: PlacementSer,
    topmost: bool,
    transitions_forced: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct LiveDock {
    pid: u32,
    start: u64,
    placement: WINDOWPLACEMENT,
    topmost: bool,
    transitions_forced: bool,
}

enum Cmd {
    Dock(WindowId),
    Place {
        id: WindowId,
        rect: Rect,
        scale: f32,
        pill: WindowId,
    },
    Hide(WindowId),
    Release {
        id: WindowId,
        at_cursor: bool,
    },
    ReleaseAll,
    Quit(Sender<()>),
}

pub fn journal_path(local_dir: &Path) -> PathBuf {
    local_dir.join("drawer.json")
}

fn save_journal(path: &Path, entries: &[JournalEntry]) {
    if entries.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(entries) {
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
}

fn load_journal(path: &Path) -> Vec<JournalEntry> {
    fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn hwnd(id: WindowId) -> HWND {
    HWND(id as *mut c_void)
}

fn window_alive(id: WindowId) -> bool {
    // SAFETY: `IsWindow` only checks handle validity.
    unsafe { IsWindow(Some(hwnd(id))).as_bool() }
}

fn window_pid_start(id: WindowId) -> Option<(u32, u64)> {
    let h = hwnd(id);
    let mut pid = 0;
    // SAFETY: Reads process id for a live top-level window.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    query_exe_and_start(pid).map(|(_, start)| (pid, start))
}

fn matches_identity(id: WindowId, pid: u32, start: u64) -> bool {
    window_pid_start(id).is_some_and(|(p, s)| p == pid && s == start)
}

fn resizable(h: HWND) -> bool {
    // SAFETY: Read window style only.
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
    style & WS_THICKFRAME.0 != 0
}

fn frame_rect(h: HWND) -> Option<RECT> {
    // SAFETY: `GetWindowRect` on a live, non-iconic window.
    unsafe {
        if !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).is_ok().then_some(r)
    }
}

fn visible_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: DWM extended frame bounds for a live window; fall back to `GetWindowRect`.
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size_of::<RECT>() as u32).is_ok() {
            return Some(r);
        }
    }
    frame_rect(h)
}

fn fit_rect(h: HWND, to: Rect) -> Option<RECT> {
    let full = frame_rect(h)?;
    let seen = visible_rect(h)?;
    Some(RECT {
        left: to.x - (seen.left - full.left),
        top: to.y - (seen.top - full.top),
        right: to.x + to.w + (full.right - seen.right),
        bottom: to.y + to.h + (full.bottom - seen.bottom),
    })
}

fn set_rect(h: HWND, r: RECT) -> bool {
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    // SAFETY: Async position request; fails safely for dead or elevated windows.
    unsafe { SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags).is_ok() }
}

fn unzoom(h: HWND) {
    // SAFETY: Reads window state for a live top-level window.
    if !unsafe { IsZoomed(h).as_bool() || IsIconic(h).as_bool() } {
        return;
    }
    // SAFETY: Async show without waiting on the app.
    unsafe { let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE); }
    for _ in 0..30 {
        // SAFETY: Reads window state for a live top-level window.
        if !unsafe { IsZoomed(h).as_bool() || IsIconic(h).as_bool() } {
            return;
        }
        thread::sleep(STABLE_POLL);
    }
}

fn read_placement(h: HWND) -> Option<WINDOWPLACEMENT> {
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: Placement buffer is sized correctly for this window.
    unsafe { GetWindowPlacement(h, &mut p).is_ok().then_some(p) }
}

fn apply_placement(h: HWND, mut p: WINDOWPLACEMENT) {
    p.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: Restores a placement snapshot taken from the same hwnd.
    unsafe { let _ = SetWindowPlacement(h, &p); }
}

fn topmost_on(h: HWND) {
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
    // SAFETY: Async topmost request from another process.
    unsafe { let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, flags); }
}

fn topmost_off(h: HWND) {
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
    // SAFETY: Clears topmost asynchronously.
    unsafe { let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags); }
}

fn ex_topmost(h: HWND) -> bool {
    // SAFETY: Read extended style only.
    unsafe { (GetWindowLongPtrW(h, GWL_EXSTYLE) as u32) & WS_EX_TOPMOST.0 != 0 }
}

fn set_transitions(h: HWND, disable: bool) {
    let v = if disable { TRANSITIONS_ON } else { TRANSITIONS_OFF };
    // SAFETY: Writes one DWM BOOL (0 or 1); the attribute cannot be read back reliably.
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, (&raw const v).cast(), size_of::<u32>() as u32);
    }
}

fn wait_stable_size(h: HWND, target: Option<(i32, i32)>) -> Option<(i32, i32)> {
    let deadline = Instant::now() + STABLE_MAX;
    // SAFETY: Uses visible-window geometry only.
    let first = visible_rect(h)?;
    let mut last = (first.right - first.left, first.bottom - first.top);
    let mut stable_since = Instant::now();
    while Instant::now() < deadline {
        thread::sleep(STABLE_POLL);
        let r = visible_rect(h)?;
        let size = (r.right - r.left, r.bottom - r.top);
        // SAFETY: Visibility read after async position requests.
        let visible = unsafe { IsWindowVisible(h).as_bool() };
        if target.is_some_and(|t| size == t && visible) {
            return Some(size);
        }
        if size != last {
            last = size;
            stable_since = Instant::now();
        } else if visible && stable_since.elapsed() >= STABLE_UNCHANGED {
            return Some(size);
        }
    }
    visible_rect(h).map(|r| (r.right - r.left, r.bottom - r.top))
}

fn logical_size(phys_w: i32, phys_h: i32, scale: f32) -> (i32, i32) {
    let s = scale.max(0.01);
    ((phys_w as f32 / s).round() as i32, (phys_h as f32 / s).round() as i32)
}

fn journal_entries(map: &HashMap<WindowId, LiveDock>) -> Vec<JournalEntry> {
    map.iter()
        .map(|(&window, live)| JournalEntry {
            window,
            pid: live.pid,
            start: live.start,
            placement: PlacementSer::from_win(&live.placement),
            topmost: live.topmost,
            transitions_forced: live.transitions_forced,
        })
        .collect()
}

fn refuse(emit: &Emit, window: WindowId, reason: DrawerRefuse) {
    emit(Event::DrawerRefused { window, reason });
}

fn remember_live(h: HWND, id: WindowId) -> Option<LiveDock> {
    let (pid, start) = window_pid_start(id)?;
    let placement = read_placement(h)?;
    Some(LiveDock {
        pid,
        start,
        placement,
        topmost: ex_topmost(h),
        transitions_forced: false,
    })
}

fn restore_live(h: HWND, live: &LiveDock) {
    set_transitions(h, false);
    if live.topmost {
        topmost_on(h);
    } else {
        topmost_off(h);
    }
    apply_placement(h, live.placement);
}

fn show_restored(h: HWND, live: &LiveDock) {
    let cmd = live.placement.showCmd;
    // SAFETY: Shows asynchronously using the saved show command when not maximized.
    unsafe {
        if cmd == SW_MAXIMIZE.0 as u32 {
            let _ = ShowWindowAsync(h, SW_MAXIMIZE);
        } else {
            let _ = ShowWindowAsync(h, SW_SHOWNA);
        }
    }
}

fn work_area_nearest(x: i32, y: i32) -> RECT {
    let pt = windows::Win32::Foundation::POINT { x, y };
    // SAFETY: Maps a screen point to a monitor and reads its work area.
    unsafe {
        let mon = windows::Win32::Graphics::Gdi::MonitorFromPoint(
            pt,
            windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST,
        );
        let mut info = windows::Win32::Graphics::Gdi::MONITORINFO {
            cbSize: size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
            ..Default::default()
        };
        if windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut info).as_bool() {
            return info.rcWork;
        }
    }
    RECT { left: 0, top: 0, right: 4096, bottom: 2160 }
}

fn release_at_cursor(h: HWND, live: &LiveDock) {
    set_transitions(h, false);
    if live.topmost {
        topmost_on(h);
    } else {
        topmost_off(h);
    }
    let norm = live.placement.rcNormalPosition;
    let w = norm.right - norm.left;
    let ht = norm.bottom - norm.top;
    let mut pt = windows::Win32::Foundation::POINT::default();
    // SAFETY: Reads cursor position for release target.
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
        apply_placement(h, live.placement);
        show_restored(h, live);
        return;
    }
    let work = work_area_nearest(pt.x, pt.y);
    let (left, mut top) = clamp_left_top(work, w, ht, pt.x - w / 2, pt.y);
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    // SAFETY: Repositions at the saved size with the title bar origin at the cursor.
    unsafe { let _ = SetWindowPos(h, None, left, top, w, ht, flags); }
    for _ in 0..40 {
        thread::sleep(STABLE_POLL);
        if let (Some(seen), Some(full)) = (visible_rect(h), frame_rect(h)) {
            if (seen.top - pt.y).abs() <= 4 {
                break;
            }
            let title = seen.top - full.top;
            (_, top) = clamp_left_top(work, w, ht, left, pt.y - title);
            // SAFETY: Fine-tune after the window frame is measurable.
            unsafe { let _ = SetWindowPos(h, None, left, top, w, ht, flags); }
        }
    }
    // SAFETY: Show at the normal size under the cursor; do not restore maximized show command.
    unsafe { let _ = ShowWindowAsync(h, SW_SHOWNA); }
}

fn clamp_left_top(work: RECT, w: i32, ht: i32, left: i32, top: i32) -> (i32, i32) {
    let work_w = work.right.saturating_sub(work.left).max(1);
    let work_h = work.bottom.saturating_sub(work.top).max(1);
    let left = if w > work_w {
        work.left
    } else {
        left.clamp(work.left, work.right.saturating_sub(w))
    };
    let top = if ht > work_h {
        work.top
    } else {
        top.clamp(work.top, work.bottom.saturating_sub(ht))
    };
    (left, top)
}

/// Restores every journal entry whose window still matches the saved process identity.
pub fn restore_drawer_windows() {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let path = journal_path(&PathBuf::from(local).join("Pilune"));
        let _ = restore_from_journal(&path);
    }
}

pub fn restore_from_journal(path: &Path) -> usize {
    let entries = load_journal(path);
    let count = entries.len();
    for e in entries {
        if !matches_identity(e.window, e.pid, e.start) {
            continue;
        }
        let h = hwnd(e.window);
        if !window_alive(e.window) {
            continue;
        }
        let live = LiveDock {
            pid: e.pid,
            start: e.start,
            placement: e.placement.to_win(),
            topmost: e.topmost,
            transitions_forced: e.transitions_forced,
        };
        restore_live(h, &live);
        show_restored(h, &live);
        set_transitions(h, false);
    }
    let _ = fs::remove_file(path);
    count
}

struct Lane {
    tx: Sender<Cmd>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Lane {
    fn start(
        path: PathBuf,
        emit: Emit,
        live: Arc<Mutex<HashMap<WindowId, LiveDock>>>,
        hidden: Arc<Mutex<Vec<WindowId>>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let join = thread::Builder::new().name("drawer".into()).spawn(move || run_lane(rx, path, emit, live, hidden)).expect("drawer thread");
        Self {
            tx,
            join: Mutex::new(Some(join)),
        }
    }

    fn push(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    fn coalesce(queue: &mut VecDeque<Cmd>, cmd: Cmd) {
        match &cmd {
            Cmd::Place { id, .. } => queue.retain(|c| !matches!(c, Cmd::Place { id: other, .. } | Cmd::Hide(other) if *other == *id)),
            Cmd::Hide(id) => queue.retain(|c| !matches!(c, Cmd::Place { id: other, .. } | Cmd::Hide(other) if *other == *id)),
            _ => {}
        }
        queue.push_back(cmd);
    }
}

fn run_lane(rx: Receiver<Cmd>, path: PathBuf, emit: Emit, live: Arc<Mutex<HashMap<WindowId, LiveDock>>>, hidden: Arc<Mutex<Vec<WindowId>>>) {
    let mut pending: VecDeque<Cmd> = VecDeque::new();
    loop {
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, Cmd::Quit(_)) {
                while let Some(next) = pending.pop_front() {
                    if !matches!(next, Cmd::Quit(_)) {
                        run_cmd(next, &path, &emit, &live, &hidden);
                    }
                }
                if let Cmd::Quit(done) = cmd {
                    let _ = done.send(());
                }
                return;
            }
            Lane::coalesce(&mut pending, cmd);
        }
        if let Some(cmd) = pending.pop_front() {
            run_cmd(cmd, &path, &emit, &live, &hidden);
            continue;
        }
        let Ok(cmd) = rx.recv() else { return };
        if matches!(cmd, Cmd::Quit(_)) {
            while let Some(next) = pending.pop_front() {
                if !matches!(next, Cmd::Quit(_)) {
                    run_cmd(next, &path, &emit, &live, &hidden);
                }
            }
            if let Cmd::Quit(done) = cmd {
                let _ = done.send(());
            }
            return;
        }
        Lane::coalesce(&mut pending, cmd);
    }
}

fn run_cmd(cmd: Cmd, path: &Path, emit: &Emit, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    match cmd {
        Cmd::Dock(id) => dock_window(id, emit, path, live),
        Cmd::Place { id, rect, scale, pill } => place_window(id, rect, scale, pill, emit, path, live, hidden),
        Cmd::Hide(id) => hide_window(id, path, live, hidden),
        Cmd::Release { id, at_cursor } => release_window(id, at_cursor, path, live, hidden),
        Cmd::ReleaseAll => release_all(path, live, hidden),
        Cmd::Quit(_) => {}
    }
}

pub(crate) fn dock_window(id: WindowId, emit: &Emit, path: &Path, live: &Mutex<HashMap<WindowId, LiveDock>>) {
    if live.lock().unwrap().contains_key(&id) {
        return;
    }
    if !window_alive(id) {
        refuse(emit, id, DrawerRefuse::Gone);
        return;
    }
    let h = hwnd(id);
    if !is_self_elevated() && is_window_elevated(h) {
        refuse(emit, id, DrawerRefuse::Administrator);
        return;
    }
    if !resizable(h) {
        refuse(emit, id, DrawerRefuse::NotResizable);
        return;
    }
    let Some(saved) = remember_live(h, id) else {
        refuse(emit, id, DrawerRefuse::Gone);
        return;
    };
    let entries = {
        let mut map = live.lock().unwrap();
        map.insert(id, saved);
        journal_entries(&map)
    };
    save_journal(path, &entries);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn place_window(
    id: WindowId,
    rect: Rect,
    scale: f32,
    pill: WindowId,
    emit: &Emit,
    path: &Path,
    live: &Mutex<HashMap<WindowId, LiveDock>>,
    hidden: &Mutex<Vec<WindowId>>,
) {
    if !live.lock().unwrap().contains_key(&id) {
        return;
    }
    if !window_alive(id) {
        refuse(emit, id, DrawerRefuse::Gone);
        return;
    }
    let h = hwnd(id);
    unzoom(h);
    let Some(r) = fit_rect(h, rect) else {
        refuse(emit, id, DrawerRefuse::NotResizable);
        return;
    };
    if !set_rect(h, r) {
        refuse(emit, id, DrawerRefuse::NotResizable);
        return;
    }
    set_transitions(h, true);
    topmost_on(h);
    let _ = pill;
    {
        let mut map = live.lock().unwrap();
        if let Some(entry) = map.get_mut(&id) {
            entry.transitions_forced = true;
        }
        save_journal(path, &journal_entries(&map));
    }
    // SAFETY: Unhide after the placement rect is known.
    unsafe { let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE); }
    hidden.lock().unwrap().retain(|w| *w != id);
    let (phys_w, phys_h) = wait_stable_size(h, Some((rect.w, rect.h))).unwrap_or((rect.w, rect.h));
    let (min_w, min_h) = logical_size(phys_w, phys_h, scale);
    emit(Event::DrawerPlaced { window: id, min_w, min_h });
}

pub(crate) fn hide_window(id: WindowId, _path: &Path, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    if !live.lock().unwrap().contains_key(&id) {
        return;
    }
    if !window_alive(id) {
        return;
    }
    let h = hwnd(id);
    // SAFETY: Hide asynchronously; hidden windows leave the app enumerator.
    unsafe { let _ = ShowWindowAsync(h, SW_HIDE); }
    let mut list = hidden.lock().unwrap();
    if !list.contains(&id) {
        list.push(id);
    }
}

pub(crate) fn release_window(
    id: WindowId,
    at_cursor: bool,
    path: &Path,
    live: &Mutex<HashMap<WindowId, LiveDock>>,
    hidden: &Mutex<Vec<WindowId>>,
) {
    hidden.lock().unwrap().retain(|w| *w != id);
    let saved = live.lock().unwrap().remove(&id);
    let Some(saved) = saved.filter(|s| matches_identity(id, s.pid, s.start)) else {
        return;
    };
    if !window_alive(id) {
        save_journal(path, &journal_entries(&live.lock().unwrap()));
        return;
    }
    let h = hwnd(id);
    if at_cursor {
        release_at_cursor(h, &saved);
    } else {
        restore_live(h, &saved);
        show_restored(h, &saved);
    }
    set_transitions(h, false);
    save_journal(path, &journal_entries(&live.lock().unwrap()));
}

fn release_all(path: &Path, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    let drained: Vec<_> = live.lock().unwrap().drain().collect();
    hidden.lock().unwrap().clear();
    for (id, saved) in drained {
        if !matches_identity(id, saved.pid, saved.start) || !window_alive(id) {
            continue;
        }
        let h = hwnd(id);
        restore_live(h, &saved);
        show_restored(h, &saved);
        set_transitions(h, false);
    }
    let _ = fs::remove_file(path);
}

pub struct Drawer {
    path: PathBuf,
    lane: Lane,
    #[allow(dead_code)]
    emit: Emit,
    live: Arc<Mutex<HashMap<WindowId, LiveDock>>>,
    hidden: Arc<Mutex<Vec<WindowId>>>,
}

impl Drawer {
    pub fn new(emit: Emit, local_dir: PathBuf) -> Self {
        let path = journal_path(&local_dir);
        let _ = restore_from_journal(&path);
        let live = Arc::new(Mutex::new(HashMap::new()));
        let hidden = Arc::new(Mutex::new(Vec::new()));
        let lane = Lane::start(path.clone(), emit.clone(), live.clone(), hidden.clone());
        Self {
            path,
            lane,
            emit,
            live,
            hidden,
        }
    }

    pub fn hidden_windows(&self) -> Vec<WindowId> {
        self.hidden.lock().unwrap().clone()
    }

    pub fn docked_windows(&self) -> Vec<WindowId> {
        self.live.lock().unwrap().keys().copied().collect()
    }

    pub fn on_closed(&self, window: WindowId) {
        let mut live = self.live.lock().unwrap();
        if live.remove(&window).is_some() {
            save_journal(&self.path, &journal_entries(&live));
        }
        self.hidden.lock().unwrap().retain(|w| *w != window);
    }

    pub fn apply(&self, effect: &Effect, place_ctx: Option<(f32, WindowId)>) {
        match effect {
            Effect::DrawerDock(w) => self.lane.push(Cmd::Dock(*w)),
            Effect::DrawerPlace { window, monitor: _, rect } => {
                let (scale, pill) = place_ctx.unwrap_or((1.0, 0));
                self.lane.push(Cmd::Place {
                    id: *window,
                    rect: *rect,
                    scale,
                    pill,
                });
            }
            Effect::DrawerHide(w) => self.lane.push(Cmd::Hide(*w)),
            Effect::DrawerRelease { window, at_cursor } => self.lane.push(Cmd::Release { id: *window, at_cursor: *at_cursor }),
            Effect::DrawerReleaseAll => self.lane.push(Cmd::ReleaseAll),
            _ => {}
        }
    }

    pub fn place(&self, window: WindowId, rect: Rect, scale: f32, pill: WindowId) {
        self.lane.push(Cmd::Place {
            id: window,
            rect,
            scale,
            pill,
        });
    }

    pub fn quit(&self) {
        release_all(&self.path, &self.live, &self.hidden);
        let deadline = Instant::now() + QUIT_RELEASE_BUDGET;
        while Instant::now() < deadline && !self.live.lock().unwrap().is_empty() {
            thread::sleep(STABLE_POLL);
            release_all(&self.path, &self.live, &self.hidden);
        }
        let (tx, rx) = mpsc::channel();
        self.lane.push(Cmd::Quit(tx));
        let _ = rx.recv_timeout(QUIT_RELEASE_BUDGET);
        if let Some(join) = self.lane.join.lock().unwrap().take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;
    use std::sync::mpsc;
    use std::time::{Duration as Dur, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use pilune_core::msg::Effect;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindow, IsWindow, PeekMessageW,
        RegisterClassExW, SW_MAXIMIZE, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage, WM_GETMINMAXINFO,
        WNDCLASSEXW, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE, MINMAXINFO,
    };
    use windows::core::{PCWSTR, w};

    static CLASS_ONCE: std::sync::Once = std::sync::Once::new();
    static MIN_ONCE: std::sync::Once = std::sync::Once::new();
    const CLASS: PCWSTR = w!("Pilune.Drawer.Test");
    const MIN_CLASS: PCWSTR = w!("Pilune.Drawer.Test.Min");

    unsafe extern "system" fn wnd_proc(
        h: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Default procedure for test window messages.
        unsafe { DefWindowProcW(h, msg, wparam, lparam) }
    }

    unsafe extern "system" fn min_wnd_proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_GETMINMAXINFO {
            // SAFETY: Writes minimum track size requested by the test.
            unsafe {
                if let Some(info) = (lparam.0 as *mut MINMAXINFO).as_mut() {
                    info.ptMinTrackSize.x = 520;
                    info.ptMinTrackSize.y = 400;
                }
            }
            return LRESULT(0);
        }
        // SAFETY: Default procedure for remaining messages.
        unsafe { DefWindowProcW(h, msg, wparam, lparam) }
    }

    struct Win(HWND, bool);

    impl Win {
        fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
            Self(Self::create(CLASS, &CLASS_ONCE, wnd_proc, x, y, w, h), false)
        }

        fn with_min(x: i32, y: i32, w: i32, h: i32) -> Self {
            Self(Self::create(MIN_CLASS, &MIN_ONCE, min_wnd_proc, x, y, w, h), false)
        }

        fn create(class: PCWSTR, once: &std::sync::Once, proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT, x: i32, y: i32, w: i32, h: i32) -> HWND {
            // SAFETY: Registers and creates a owned test window on this thread.
            unsafe {
                let inst = GetModuleHandleW(None).unwrap();
                once.call_once(|| {
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(proc),
                        hInstance: inst.into(),
                        lpszClassName: class,
                        ..Default::default()
                    };
                    RegisterClassExW(&wc);
                });
                let hwnd = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    class,
                    w!("drawer-test"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    x,
                    y,
                    w,
                    h,
                    None,
                    None,
                    Some(inst.into()),
                    None,
                )
                .unwrap();
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                hwnd
            }
        }

        fn maximized(mut self) -> Self {
            // SAFETY: Maximizes the owned test window.
            unsafe { let _ = ShowWindow(self.0, SW_MAXIMIZE); }
            self.1 = true;
            self
        }

        fn id(&self) -> WindowId {
            self.0 .0 as isize
        }
    }

    impl Drop for Win {
        fn drop(&mut self) {
            // SAFETY: Destroy test window created by this test.
            unsafe {
                if IsWindow(Some(self.0)).as_bool() {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    fn pump(ms: u64) {
        let end = Instant::now() + Dur::from_millis(ms);
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while Instant::now() < end {
            // SAFETY: Pump messages on the test thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            thread::sleep(Dur::from_millis(5));
        }
    }

    fn temp_journal(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("pilune-drawer-test-{tag}-{}.json", std::process::id()))
    }

    fn norm_rect(id: WindowId) -> RECT {
        read_placement(hwnd(id)).unwrap().rcNormalPosition
    }

    fn test_emit() -> (Emit, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        (emit, rx)
    }

    fn was_maximized(id: WindowId) -> bool {
        read_placement(hwnd(id)).is_some_and(|p| p.showCmd == SW_MAXIMIZE.0 as u32)
    }

    #[test]
    fn place_sets_topmost_and_reports_logical_size() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(80, 80, 420, 320);
        let id = win.id();
        let path = temp_journal("topmost");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        let rect = Rect { x: 100, y: 120, w: 400, h: 300 };
        place_window(id, rect, 1.0, 0, &emit, &path, &live, &hidden);
        pump(450);
        assert!(ex_topmost(hwnd(id)));
    }

    #[test]
    fn hide_then_place_shows_at_rect() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(90, 90, 400, 300);
        let id = win.id();
        let path = temp_journal("hide-place");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 50, y: 60, w: 380, h: 280 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        hide_window(id, &path, &live, &hidden);
        pump(100);
        // SAFETY: Window must be hidden asynchronously.
        assert!(!unsafe { IsWindowVisible(hwnd(id)).as_bool() });
        place_window(id, Rect { x: 70, y: 90, w: 360, h: 260 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(450);
        // SAFETY: Visible again at the requested placement.
        assert!(unsafe { IsWindowVisible(hwnd(id)).as_bool() });
        let seen = visible_rect(hwnd(id)).unwrap();
        assert!((seen.right - seen.left - 360).abs() <= 4);
    }

    #[test]
    fn dock_place_hide_place_release_restores_original() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(80, 80, 420, 320);
        let id = win.id();
        let path = temp_journal("cycle");
        let _ = fs::remove_file(&path);
        let orig_top = ex_topmost(hwnd(id));
        let orig = norm_rect(id);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 100, y: 120, w: 400, h: 300 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        hide_window(id, &path, &live, &hidden);
        pump(100);
        place_window(id, Rect { x: 110, y: 130, w: 390, h: 290 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        release_window(id, false, &path, &live, &hidden);
        pump(200);
        let after = norm_rect(id);
        assert_eq!(after.left, orig.left);
        assert_eq!(after.top, orig.top);
        assert_eq!(ex_topmost(hwnd(id)), orig_top);
        // SAFETY: Shown with the original normal rect.
        assert!(unsafe { IsWindowVisible(hwnd(id)).as_bool() });
        assert!(!path.exists());
    }

    #[test]
    fn journal_restore_after_simulated_crash_releases_window() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(120, 120, 360, 280);
        let id = win.id();
        let path = temp_journal("crash");
        let _ = fs::remove_file(&path);
        let before = norm_rect(id);
        let h = hwnd(id);
        let saved = remember_live(h, id).unwrap();
        save_journal(&path, &[JournalEntry {
            window: id,
            pid: saved.pid,
            start: saved.start,
            placement: PlacementSer::from_win(&saved.placement),
            topmost: saved.topmost,
            transitions_forced: saved.transitions_forced,
        }]);
        assert_eq!(restore_from_journal(&path), 1);
        assert!(!path.exists());
        pump(100);
        let after = norm_rect(id);
        assert_eq!(after.left, before.left);
        assert_eq!(after.top, before.top);
    }

    #[test]
    fn journal_ignores_reused_hwnd_with_other_process() {
        let path = temp_journal("reuse");
        let _ = fs::remove_file(&path);
        save_journal(&path, &[JournalEntry {
            window: 0xdeadbeef,
            // SAFETY: Reads the current process id for hook filtering.
            pid: unsafe { GetCurrentProcessId() },
            start: 1,
            placement: PlacementSer::from_win(&WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                rcNormalPosition: RECT { left: 1, top: 2, right: 3, bottom: 4 },
                ..Default::default()
            }),
            topmost: false,
            transitions_forced: false,
        }]);
        assert_eq!(restore_from_journal(&path), 1);
        assert!(!path.exists());
    }

    #[test]
    fn maximized_window_returns_maximized_on_release() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(100, 100, 400, 300).maximized();
        let id = win.id();
        let path = temp_journal("max");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 40, y: 40, w: 320, h: 240 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        release_window(id, false, &path, &live, &hidden);
        pump(200);
        assert!(was_maximized(id));
    }

    #[test]
    fn release_at_cursor_keeps_size_and_contains_cursor() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(200, 200, 500, 400);
        let id = win.id();
        let path = temp_journal("cursor");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        let orig = read_placement(hwnd(id)).unwrap().rcNormalPosition;
        let ow = orig.right - orig.left;
        let oh = orig.bottom - orig.top;
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 10, y: 10, w: 300, h: 200 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        let pt = windows::Win32::Foundation::POINT { x: 640, y: 480 };
        // SAFETY: Synthetic cursor position for the release target.
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(pt.x, pt.y); }
        release_window(id, true, &path, &live, &hidden);
        pump(300);
        let after = norm_rect(id);
        assert_eq!(after.right - after.left, ow);
        assert_eq!(after.bottom - after.top, oh);
        // SAFETY: Window is shown again at the saved normal size.
        assert!(unsafe { IsWindowVisible(hwnd(id)).as_bool() });
    }

    #[test]
    fn large_minimum_reports_real_size() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::with_min(50, 50, 300, 200);
        let id = win.id();
        let path = temp_journal("minmax");
        let _ = fs::remove_file(&path);
        let (emit, rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 0, y: 0, w: 300, h: 200 }, 2.0, 0, &emit, &path, &live, &hidden);
        pump(500);
        let mut placed = None;
        while let Ok(ev) = rx.try_recv() {
            if let Event::DrawerPlaced { window: w, min_w, min_h } = ev
                && w == id
            {
                placed = Some((min_w, min_h));
            }
        }
        let (pw, ph) = wait_stable_size(hwnd(id), Some((300, 200))).unwrap();
        let want = logical_size(pw, ph, 2.0);
        assert_eq!(placed, Some(want));
        let (mw, mh) = placed.unwrap();
        assert!(mw > 150 || mh > 100, "report logical size at least the enforced minimum");
        assert!(pw >= 300 && ph >= 200);
    }

    fn is_above_in_z(upper: HWND, lower: HWND) -> bool {
        // SAFETY: Walk GW_HWNDNEXT from the upper window; lower windows sit further down the chain.
        unsafe {
            let mut h = upper;
            for _ in 0..512 {
                let Ok(next) = GetWindow(h, windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT) else {
                    break;
                };
                if next == lower {
                    return true;
                }
                if next.0.is_null() {
                    break;
                }
                h = next;
            }
        }
        false
    }

    #[test]
    fn placed_topmost_window_is_above_pill_topmost() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let placed = Win::new(60, 60, 400, 300);
        let pill = Win::new(500, 60, 200, 40);
        let placed_id = placed.id();
        let pill_id = pill.id();
        topmost_on(pill.0);
        topmost_on(placed.0);
        let path = temp_journal("z-order");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(placed_id, &emit, &path, &live);
        place_window(
            placed_id,
            Rect { x: 80, y: 80, w: 380, h: 280 },
            1.0,
            pill_id,
            &emit,
            &path,
            &live,
            &hidden,
        );
        pump(450);
        assert!(is_above_in_z(placed.0, pill.0));
    }

    #[test]
    fn wait_stable_size_returns_when_target_matches() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(120, 120, 520, 400);
        pump(150);
        let want = visible_rect(win.0).map(|r| (r.right - r.left, r.bottom - r.top));
        let got = wait_stable_size(win.0, want);
        assert_eq!(got, want);
    }

    #[test]
    fn redock_keeps_original_placement_snapshot() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(90, 90, 420, 320);
        let id = win.id();
        let path = temp_journal("redock");
        let _ = fs::remove_file(&path);
        let orig = norm_rect(id);
        let (emit, _rx) = test_emit();
        let live: Mutex<HashMap<WindowId, LiveDock>> = Mutex::new(HashMap::new());
        let _hidden: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        let first = live.lock().unwrap().get(&id).unwrap().placement.rcNormalPosition;
        dock_window(id, &emit, &path, &live);
        let second = live.lock().unwrap().get(&id).unwrap().placement.rcNormalPosition;
        assert_eq!(first.left, second.left);
        assert_eq!(first.top, second.top);
        assert_eq!(orig.left, first.left);
    }

    #[test]
    fn release_at_cursor_after_maximized_is_normal_not_maximized() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(100, 100, 450, 350).maximized();
        let id = win.id();
        let path = temp_journal("max-cursor");
        let _ = fs::remove_file(&path);
        let (emit, _rx) = test_emit();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        dock_window(id, &emit, &path, &live);
        place_window(id, Rect { x: 30, y: 30, w: 320, h: 240 }, 1.0, 0, &emit, &path, &live, &hidden);
        pump(200);
        let pt = windows::Win32::Foundation::POINT { x: 700, y: 400 };
        // SAFETY: Synthetic cursor for release target.
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(pt.x, pt.y); }
        release_window(id, true, &path, &live, &hidden);
        pump(300);
        assert!(!was_maximized(id));
    }

    #[test]
    fn closing_visible_docked_window_removes_journal_entry() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let win = Win::new(70, 70, 360, 260);
        let id = win.id();
        let local = std::env::temp_dir().join(format!("pilune-drawer-close-{}", std::process::id()));
        let journal = journal_path(&local);
        let _ = fs::remove_file(&journal);
        let (emit, _rx) = test_emit();
        let drawer = Drawer::new(emit, local);
        drawer.apply(&Effect::DrawerDock(id), None);
        drawer.place(id, Rect { x: 20, y: 20, w: 340, h: 240 }, 1.0, 0);
        pump(400);
        assert!(load_journal(&journal).iter().any(|e| e.window == id));
        std::mem::drop(win);
        pump(100);
        drawer.on_closed(id);
        assert!(!journal.exists() || load_journal(&journal).is_empty());
        drawer.quit();
    }
}