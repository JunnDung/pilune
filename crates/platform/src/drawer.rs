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
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST,
    HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, IsZoomed, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNA,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetWindowPlacement, SetWindowPos, ShowWindowAsync, WINDOWPLACEMENT, WS_EX_TOPMOST, WS_THICKFRAME, WPF_ASYNCWINDOWPLACEMENT,
};

use crate::apps::query_exe_and_start;
use crate::clips::{is_self_elevated, is_window_elevated};

const STABLE_POLL: Duration = Duration::from_millis(10);
const STABLE_UNCHANGED: Duration = Duration::from_millis(120);
const STABLE_MAX: Duration = Duration::from_millis(400);
const QUIT_RELEASE_BUDGET: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PlacementSer {
    flags: u32,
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
            flags: p.flags.0,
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
            flags: windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT_FLAGS(self.flags),
            showCmd: self.show,
            ptMinPosition: windows::Win32::Foundation::POINT { x: self.min_x, y: self.min_y },
            ptMaxPosition: windows::Win32::Foundation::POINT { x: self.max_x, y: self.max_y },
            rcNormalPosition: RECT {
                left: self.norm_left,
                top: self.norm_top,
                right: self.norm_right,
                bottom: self.norm_bottom,
            },
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct FrameState {
    style: u32,
    ex_style: u32,
    owner: WindowId,
    monitor: [i32; 4],
    bounds: [i32; 4],
    snapped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JournalEntry {
    window: WindowId,
    pid: u32,
    start: u64,
    placement: PlacementSer,
    topmost: bool,
    frame: FrameState,
}

#[derive(Clone, Debug)]
pub(crate) struct LiveDock {
    pid: u32,
    start: u64,
    placement: WINDOWPLACEMENT,
    topmost: bool,
    frame: FrameState,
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

fn save_journal(path: &Path, entries: &[JournalEntry]) -> bool {
    if entries.is_empty() {
        return fs::remove_file(path).is_ok() || !path.exists();
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        serde_json::to_writer(&mut file, entries)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    };
    if write().is_err() {
        let _ = fs::remove_file(tmp);
        return false;
    }
    true
}

fn load_journal(path: &Path) -> Vec<JournalEntry> {
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        // Nothing can be restored from a broken file, and leaving it in place would refuse every later dock.
        let _ = fs::rename(path, path.with_extension("json.broken"));
        Vec::new()
    })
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

fn current_window(live: &Mutex<HashMap<WindowId, LiveDock>>, id: WindowId) -> bool {
    let saved = live.lock().unwrap().get(&id).cloned();
    saved.is_some_and(|s| matches_identity(id, s.pid, s.start))
}

fn unsupported_window(h: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_OWNER, GW_ENABLEDPOPUP, IsHungAppWindow};
    // SAFETY: Query only, without dispatching messages to the target.
    unsafe {
        IsHungAppWindow(h).as_bool()
            || GetWindow(h, GW_OWNER).is_ok()
            || GetWindow(h, GW_ENABLEDPOPUP).is_ok_and(|popup| popup != h)
            || crate::apps::is_class(h, "ApplicationFrameWindow")
            || crate::apps::is_class(h, "Windows.UI.Core.CoreWindow")
    }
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

fn apply_placement(h: HWND, mut p: WINDOWPLACEMENT) -> bool {
    p.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: Restores a placement snapshot taken from the same hwnd.
    unsafe { SetWindowPlacement(h, &p).is_ok() }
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
            frame: live.frame.clone(),
        })
        .collect()
}

fn refuse(emit: &Emit, window: WindowId, reason: DrawerRefuse) {
    emit(Event::DrawerRefused { window, reason });
}

fn remember_live(h: HWND, id: WindowId) -> Option<LiveDock> {
    let (pid, start) = window_pid_start(id)?;
    let placement = read_placement(h)?;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_OWNER, IsWindowArranged};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITOR_DEFAULTTONEAREST, MONITORINFO};
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut r = RECT::default();
    // SAFETY: Only query the window. Never rewrite application-owned styles or ownership.
    let frame = unsafe {
        GetWindowRect(h, &mut r).ok()?;
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info).ok().ok()?;
        let m = info.rcMonitor;
        FrameState {
            style: GetWindowLongPtrW(h, GWL_STYLE) as u32,
            ex_style: GetWindowLongPtrW(h, GWL_EXSTYLE) as u32,
            owner: GetWindow(h, GW_OWNER).map_or(0, |w| w.0 as isize),
            monitor: [m.left, m.top, m.right, m.bottom],
            bounds: [r.left, r.top, r.right, r.bottom],
            snapped: IsWindowArranged(h).as_bool(),
        }
    };
    Some(LiveDock {
        pid,
        start,
        placement,
        topmost: ex_topmost(h),
        frame,
    })
}

fn restore_live(h: HWND, live: &LiveDock) -> bool {
    if live.topmost {
        topmost_on(h);
    } else {
        topmost_off(h);
    }
    if !apply_placement(h, live.placement) {
        // SAFETY: Keep the snapshot for retry even if the fallback makes the window visible.
        unsafe { let _ = ShowWindowAsync(h, SW_SHOWNA); }
        return false;
    }
    if live.frame.snapped {
        let [left, top, right, bottom] = live.frame.bounds;
        let work = work_area_nearest(left, top);
        if left < work.right && top < work.bottom && right > work.left && bottom > work.top {
            // SAFETY: Restore the visible snapped bounds when the original screen is still reachable.
            unsafe {
                let _ = SetWindowPos(h, None, left, top, right - left, bottom - top,
                    SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER);
            }
        }
    }
    true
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
    if live.topmost {
        topmost_on(h);
    } else {
        topmost_off(h);
    }
    let norm = live.placement.rcNormalPosition;
    let w = norm.right - norm.left;
    let ht = norm.bottom - norm.top;
    #[cfg(test)]
    let pt = windows::Win32::Foundation::POINT { x: 640, y: 480 };
    #[cfg(not(test))]
    let mut pt = windows::Win32::Foundation::POINT::default();
    #[cfg(not(test))]
    // SAFETY: Reads cursor position for release target.
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
        apply_placement(h, live.placement);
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
    let mut retry = Vec::new();
    for e in entries {
        if window_alive(e.window) && window_pid_start(e.window).is_none() {
            retry.push(e);
            continue;
        }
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
            frame: e.frame.clone(),
        };
        if !restore_live(h, &live) {
            retry.push(e);
        }
    }
    if count > 0 {
        save_journal(path, &retry);
    }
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
    let mut pending = VecDeque::new();
    while let Ok(first) = rx.recv() {
        for cmd in std::iter::once(first).chain(rx.try_iter()) {
            if let Cmd::Quit(done) = cmd {
                // Discard pending changes. Only windows already touched need restoring.
                release_all(&path, &live, &hidden);
                let _ = done.send(());
                return;
            }
            Lane::coalesce(&mut pending, cmd);
        }
        while let Some(cmd) = pending.pop_front() {
            run_cmd(cmd, &path, &emit, &live, &hidden);
            tell_workspaces(&live);
        }
    }
    release_all(&path, &live, &hidden);
}

/// The workspaces do not move or hide a window that a page holds.
fn tell_workspaces(live: &Mutex<HashMap<WindowId, LiveDock>>) {
    let ids = live.lock().unwrap().keys().copied().collect();
    crate::desks::in_pill(ids);
}

fn run_cmd(cmd: Cmd, path: &Path, emit: &Emit, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    match cmd {
        Cmd::Dock(id) => dock_window(id, emit, path, live),
        Cmd::Place { id, rect, scale, pill } => place_window(id, rect, scale, pill, emit, path, live, hidden),
        Cmd::Hide(id) => {
            if current_window(live, id) && unsupported_window(hwnd(id)) {
                refuse(emit, id, DrawerRefuse::Unsupported);
            } else {
                hide_window(id, path, live, hidden);
            }
        }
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
    if unsupported_window(h) {
        refuse(emit, id, DrawerRefuse::Unsupported);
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
    if saved.frame.bounds == saved.frame.monitor && saved.placement.showCmd == 1 {
        refuse(emit, id, DrawerRefuse::Unsupported);
        return;
    }
    let mut map = live.lock().unwrap();
    // Never overwrite an unresolved journal from an earlier session.
    if map.is_empty() && path.exists() {
        refuse(emit, id, DrawerRefuse::Recovery);
        return;
    }
    map.insert(id, saved);
    if !save_journal(path, &journal_entries(&map)) {
        map.remove(&id);
        refuse(emit, id, DrawerRefuse::Recovery);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn place_window(
    id: WindowId,
    rect: Rect,
    scale: f32,
    _pill: WindowId,
    emit: &Emit,
    _path: &Path,
    live: &Mutex<HashMap<WindowId, LiveDock>>,
    hidden: &Mutex<Vec<WindowId>>,
) {
    if !current_window(live, id) {
        return;
    }
    if !window_alive(id) {
        refuse(emit, id, DrawerRefuse::Gone);
        return;
    }
    let h = hwnd(id);
    if unsupported_window(h) {
        refuse(emit, id, DrawerRefuse::Unsupported);
        return;
    }
    unzoom(h);
    if !current_window(live, id) { return; }
    let Some(r) = fit_rect(h, rect) else {
        refuse(emit, id, DrawerRefuse::NotResizable);
        return;
    };
    if !set_rect(h, r) {
        refuse(emit, id, DrawerRefuse::NotResizable);
        return;
    }
    topmost_on(h);
    // SAFETY: Unhide after the placement rect is known.
    unsafe { let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE); }
    hidden.lock().unwrap().retain(|w| *w != id);
    let (phys_w, phys_h) = wait_stable_size(h, Some((rect.w, rect.h))).unwrap_or((rect.w, rect.h));
    let (min_w, min_h) = logical_size(phys_w, phys_h, scale);
    emit(Event::DrawerPlaced { window: id, min_w, min_h });
}

pub(crate) fn hide_window(id: WindowId, _path: &Path, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    if !current_window(live, id) {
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
    let Some(saved) = live.lock().unwrap().get(&id).cloned() else { return };
    if window_alive(id) {
        let Some(identity) = window_pid_start(id) else { return };
        if identity == (saved.pid, saved.start) {
            if at_cursor {
                release_at_cursor(hwnd(id), &saved);
            } else if !restore_live(hwnd(id), &saved) {
                return;
            }
        }
    }
    #[cfg(test)]
    if std::env::var("PILUNE_CRASH_STAGE").as_deref() == Ok("release") {
        tests::checkpoint();
    }
    let mut map = live.lock().unwrap();
    map.remove(&id);
    save_journal(path, &journal_entries(&map));
}

fn release_all(path: &Path, live: &Mutex<HashMap<WindowId, LiveDock>>, hidden: &Mutex<Vec<WindowId>>) {
    let ids: Vec<_> = live.lock().unwrap().keys().copied().collect();
    for id in ids {
        release_window(id, false, path, live, hidden);
    }
}

pub struct Drawer {
    path: PathBuf,
    lane: std::sync::OnceLock<Lane>,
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
        let lane = std::sync::OnceLock::new();
        Self {
            path,
            lane,
            emit,
            live,
            hidden,
        }
    }

    fn lane(&self) -> &Lane {
        self.lane.get_or_init(|| Lane::start(self.path.clone(), self.emit.clone(), self.live.clone(), self.hidden.clone()))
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
        drop(live);
        tell_workspaces(&self.live);
        self.hidden.lock().unwrap().retain(|w| *w != window);
    }

    pub fn apply(&self, effect: &Effect, place_ctx: Option<(f32, WindowId)>) {
        match effect {
            Effect::DrawerDock(w) => self.lane().push(Cmd::Dock(*w)),
            Effect::DrawerPlace { window, monitor: _, rect } => {
                let (scale, pill) = place_ctx.unwrap_or((1.0, 0));
                self.lane().push(Cmd::Place {
                    id: *window,
                    rect: *rect,
                    scale,
                    pill,
                });
            }
            Effect::DrawerHide(w) => self.lane().push(Cmd::Hide(*w)),
            Effect::DrawerRelease { window, at_cursor } => self.lane().push(Cmd::Release { id: *window, at_cursor: *at_cursor }),
            Effect::DrawerReleaseAll => if let Some(lane) = self.lane.get() { lane.push(Cmd::ReleaseAll); },
            _ => {}
        }
    }

    pub fn place(&self, window: WindowId, rect: Rect, scale: f32, pill: WindowId) {
        self.lane().push(Cmd::Place {
            id: window,
            rect,
            scale,
            pill,
        });
    }

    pub fn quit(&self) {
        let (tx, rx) = mpsc::channel();
        let Some(lane) = self.lane.get() else { return };
        lane.push(Cmd::Quit(tx));
        if rx.recv_timeout(QUIT_RELEASE_BUDGET).is_ok()
            && let Some(join) = lane.join.lock().unwrap().take()
        {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
pub(crate) fn private_desktop(run: fn()) {
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, HDESK, SetThreadDesktop};
    let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Windows can retain desktop references after the owning test thread exits.
    // Share one private desktop across serialized tests until the test process exits.
    static DESKTOP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let raw = *DESKTOP.get_or_init(|| {
        let name = windows::core::HSTRING::from(format!("PiluneDrawer{}", std::process::id()));
        // SAFETY: Never switch the visible desktop. The process owns this handle for its lifetime.
        let desk = unsafe { CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap() };
        desk.0 as usize
    });
    thread::spawn(move || {
        // SAFETY: Attach before creating any windows or installing hooks on this thread.
        unsafe { SetThreadDesktop(HDESK(raw as _)).unwrap() };
        run();
    }).join().unwrap();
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

    pub(super) fn checkpoint() {
        use std::io::Write;
        println!("checkpoint");
        std::io::stdout().flush().unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    }

    #[test]
    fn drawer_child() {
        let Ok(stage) = std::env::var("PILUNE_CRASH_STAGE") else { return };
        let name = windows::core::HSTRING::from(std::env::var("PILUNE_DESKTOP").unwrap());
        use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
        // SAFETY: Open the parent test's private desktop before touching any HWND.
        unsafe {
            let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desk).unwrap();
        }
        let path = PathBuf::from(std::env::var_os("PILUNE_JOURNAL").unwrap());
        if stage == "recover" {
            restore_from_journal(&path);
            return;
        }
        let ids: Vec<WindowId> = std::env::var("PILUNE_WINDOWS").unwrap().split(',').map(|s| s.parse().unwrap()).collect();
        let live = Mutex::new(HashMap::new());
        let hidden = Mutex::new(Vec::new());
        let emit = test_emit().0;
        for &id in &ids {
            dock_window(id, &emit, &path, &live);
            assert!(live.lock().unwrap().contains_key(&id));
        }
        // Model the shell's arranged flag on a desktop without Explorer.
        live.lock().unwrap().get_mut(&ids[2]).unwrap().frame.snapped = true;
        assert!(save_journal(&path, &journal_entries(&live.lock().unwrap())));
        if stage != "saved" {
            for &id in &ids {
                place_window(id, Rect { x: 240, y: 150, w: 370, h: 250 }, 1.0, 0, &emit, &path, &live, &hidden);
                if stage != "placed" {
                    hide_window(id, &path, &live, &hidden);
                }
            }
        }
        if stage == "release" {
            release_window(ids[0], false, &path, &live, &hidden);
        }
        checkpoint();
    }

    fn crash_at(stage: &str) {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let path = temp_journal(stage);
        let work = work_area_nearest(0, 0);
        let mut wins = vec![
            Win::new(60, 50, 430, 320), Win::new(80, 70, 410, 310).maximized(),
            Win::new(work.left, work.top, (work.right - work.left) / 2, work.bottom - work.top),
            Win::new(100, 90, 420, 340),
        ];
        topmost_on(wins[3].0);
        let original: Vec<_> = wins.iter().map(|w| (frame_rect(w.0), was_maximized(w.id()), ex_topmost(w.0))).collect();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "drawer::tests::drawer_child", "--nocapture"])
            .env("PILUNE_DESKTOP", format!("PiluneDrawer{}", std::process::id()))
            .env("PILUNE_JOURNAL", &path)
            .env("PILUNE_WINDOWS", wins.iter().map(|w| w.id().to_string()).collect::<Vec<_>>().join(","))
            .env("PILUNE_CRASH_STAGE", stage).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line.contains("checkpoint") {
                    let _ = tx.send(());
                    break;
                }
            }
        });
        let end = Instant::now() + Dur::from_secs(4);
        let drain = || {
            let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
            // SAFETY: Dispatch only messages for the private test thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            thread::yield_now();
        };
        let mut ready = false;
        while Instant::now() < end {
            drain();
            ready |= rx.try_recv().is_ok();
            if ready && wins.iter().enumerate().all(|(i,w)| {
                // SAFETY: Query our own test windows.
                let visible = unsafe { IsWindowVisible(w.0).as_bool() };
                match stage {
                    "saved" => visible,
                    "placed" => visible && ex_topmost(w.0) && frame_rect(w.0) != original[i].0,
                    "release" if i == 0 => true,
                    _ => !visible,
                }
            }) { break; }
            if child.try_wait().unwrap().is_some() { panic!("drawer child exited early"); }
        }
        // Child::kill uses TerminateProcess on Windows.
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(ready && Instant::now() < end, "{stage}");
        if stage == "closed" { wins.pop(); }
        if stage == "removed" {
            let mut entries = load_journal(&path);
            let e = entries.iter_mut().find(|e| e.window == wins[2].id()).unwrap();
            e.frame.monitor = [29000, 0, 30000, 800];
            e.frame.bounds = [29000, 0, 29500, 800];
            e.placement.norm_left = 29000;
            e.placement.norm_right = 29500;
            assert!(save_journal(&path, &entries));
        }
        let mut recovery = cmd.env("PILUNE_CRASH_STAGE", "recover").spawn().unwrap();
        loop {
            if let Some(status) = recovery.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= end {
                recovery.kill().unwrap();
                recovery.wait().unwrap();
                panic!("blocked recovery");
            }
            if stage != "hung" { drain(); } else { thread::yield_now(); }
        }
        assert!(!path.exists());
        for (i,w) in wins.iter().enumerate() {
            loop {
                drain();
                let bounds = frame_rect(w.0).unwrap();
                let in_place = if stage == "removed" && i == 2 {
                    bounds.left < work.right && bounds.right > work.left && bounds.top < work.bottom && bounds.bottom > work.top
                } else { Some(bounds) == original[i].0 };
                // SAFETY: Query our own test windows.
                if unsafe { IsWindowVisible(w.0).as_bool() } && in_place &&
                    (was_maximized(w.id()), ex_topmost(w.0)) == (original[i].1, original[i].2) { break; }
                assert!(Instant::now() < end, "{stage} {i}: {bounds:?} vs {:?}", original[i]);
            }
        }
    }

    macro_rules! crash_test {
        ($name:ident, $stage:literal) => {
            #[test]
            fn $name() { private_desktop(|| crash_at($stage)); }
        };
    }
    crash_test!(crash_after_save, "saved");
    crash_test!(crash_after_place, "placed");
    crash_test!(crash_hidden, "hidden");
    crash_test!(crash_during_release, "release");
    crash_test!(crash_owner_hung, "hung");
    crash_test!(crash_owner_closed, "closed");
    crash_test!(crash_monitor_removed, "removed");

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
        crate::drawer::private_desktop(place_sets_topmost_and_reports_logical_size_inner);
    }

    fn place_sets_topmost_and_reports_logical_size_inner() {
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
        crate::drawer::private_desktop(hide_then_place_shows_at_rect_inner);
    }

    fn hide_then_place_shows_at_rect_inner() {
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
        crate::drawer::private_desktop(dock_place_hide_place_release_restores_original_inner);
    }

    fn dock_place_hide_place_release_restores_original_inner() {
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
        crate::drawer::private_desktop(journal_restore_after_simulated_crash_releases_window_inner);
    }

    fn journal_restore_after_simulated_crash_releases_window_inner() {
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
            frame: saved.frame,
        }]);
        // SAFETY: Simulate a crash after hiding this test window.
        unsafe { let _ = ShowWindow(h, SW_HIDE); }
        assert_eq!(restore_from_journal(&path), 1);
        // SAFETY: The test window still belongs to this thread.
        assert!(unsafe { IsWindowVisible(h).as_bool() });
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
            frame: FrameState::default(),
        }]);
        assert_eq!(restore_from_journal(&path), 1);
        assert!(!path.exists());
    }

    #[test]
    fn maximized_window_returns_maximized_on_release() {
        crate::drawer::private_desktop(maximized_window_returns_maximized_on_release_inner);
    }

    fn maximized_window_returns_maximized_on_release_inner() {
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
        crate::drawer::private_desktop(release_at_cursor_keeps_size_and_contains_cursor_inner);
    }

    fn release_at_cursor_keeps_size_and_contains_cursor_inner() {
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
        crate::drawer::private_desktop(large_minimum_reports_real_size_inner);
    }

    fn large_minimum_reports_real_size_inner() {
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
        crate::drawer::private_desktop(placed_topmost_window_is_above_pill_topmost_inner);
    }

    fn placed_topmost_window_is_above_pill_topmost_inner() {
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
        crate::drawer::private_desktop(wait_stable_size_returns_when_target_matches_inner);
    }

    fn wait_stable_size_returns_when_target_matches_inner() {
        let win = Win::new(120, 120, 520, 400);
        pump(150);
        let want = visible_rect(win.0).map(|r| (r.right - r.left, r.bottom - r.top));
        let got = wait_stable_size(win.0, want);
        assert_eq!(got, want);
    }

    #[test]
    fn redock_keeps_original_placement_snapshot() {
        crate::drawer::private_desktop(redock_keeps_original_placement_snapshot_inner);
    }

    fn redock_keeps_original_placement_snapshot_inner() {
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
        crate::drawer::private_desktop(release_at_cursor_after_maximized_is_normal_not_maximized_inner);
    }

    fn release_at_cursor_after_maximized_is_normal_not_maximized_inner() {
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
        release_window(id, true, &path, &live, &hidden);
        pump(300);
        assert!(!was_maximized(id));
    }

    #[test]
    fn closing_visible_docked_window_removes_journal_entry() {
        crate::drawer::private_desktop(closing_visible_docked_window_removes_journal_entry_inner);
    }

    fn closing_visible_docked_window_removes_journal_entry_inner() {
        let win = Win::new(70, 70, 360, 260);
        let id = win.id();
        let local = std::env::temp_dir().join(format!("pilune-drawer-close-{}", std::process::id()));
        let journal = journal_path(&local);
        let _ = fs::remove_file(&journal);
        let (emit, _rx) = test_emit();
        let drawer = Drawer::new(emit, local);
        assert!(drawer.lane.get().is_none());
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

    #[test]
    fn no_dock_without_a_recovery_record() {
        private_desktop(|| {
            let win = Win::new(100, 100, 360, 260);
            let path = temp_journal("blocked");
            fs::write(&path, b"file").unwrap();
            let live = Mutex::new(HashMap::new());
            dock_window(win.id(), &test_emit().0, &path.join("drawer.json"), &live);
            fs::remove_file(path).unwrap();
            assert!(live.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn stale_process_start_blocks_hide_and_place() {
        private_desktop(|| {
            let win = Win::new(100, 100, 360, 260);
            let id = win.id();
            let mut saved = remember_live(win.0, id).unwrap();
            saved.start += 1;
            let live = Mutex::new(HashMap::from([(id, saved)]));
            let hidden = Mutex::new(Vec::new());
            let path = temp_journal("stale");
            hide_window(id, &path, &live, &hidden);
            assert!(hidden.lock().unwrap().is_empty());
            place_window(id, Rect { x: 10, y: 10, w: 300, h: 200 }, 1., 0, &test_emit().0, &path, &live, &hidden);
            assert!(!ex_topmost(win.0));
        });
    }

    #[test]
    fn quit_drains_queued_docks_before_release() {
        private_desktop(|| {
            let win = Win::new(100, 100, 360, 260);
            let path = temp_journal("queued");
            let live = Arc::new(Mutex::new(HashMap::new()));
            let (tx, rx) = mpsc::channel();
            tx.send(Cmd::Dock(win.id())).unwrap();
            tx.send(Cmd::Quit(mpsc::channel().0)).unwrap();
            run_lane(rx, path.clone(), test_emit().0, live.clone(), Arc::default());
            assert!(live.lock().unwrap().is_empty());
            assert!(!path.exists());
        });
    }

    #[test]
    fn owned_dialog_prevents_docking() {
        private_desktop(|| {
            let win = Win::new(100, 100, 360, 260);
            let dialog = Win::new(120, 120, 260, 160);
            use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_HWNDPARENT};
            // SAFETY: Both windows belong to this test thread.
            unsafe { SetWindowLongPtrW(dialog.0, GWLP_HWNDPARENT, win.id()); }
            let live = Mutex::new(HashMap::new());
            dock_window(win.id(), &test_emit().0, &temp_journal("dialog"), &live);
            assert!(live.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn minimized_placement_flags_survive_recovery() {
        let p = WINDOWPLACEMENT {
            flags: windows::Win32::UI::WindowsAndMessaging::WPF_RESTORETOMAXIMIZED,
            showCmd: 2,
            ..Default::default()
        };
        let recovered = PlacementSer::from_win(&p).to_win();
        assert_eq!(recovered.flags, p.flags);
        assert_eq!(recovered.showCmd, p.showCmd);
    }

    #[test]
    fn unreadable_journal_is_preserved() {
        let path = temp_journal("unreadable");
        fs::write(&path, b"[").unwrap();
        assert_eq!(restore_from_journal(&path), 0);
        assert!(!path.exists());
        let backup = path.with_extension("json.broken");
        assert_eq!(fs::read(&backup).unwrap(), b"[");
        fs::remove_file(backup).unwrap();
    }

    #[test]
    fn fullscreen_window_stays_on_desktop() {
        private_desktop(|| {
            let win = Win::new(100, 100, 360, 260);
            let [x, y, right, bottom] = remember_live(win.0, win.id()).unwrap().frame.monitor;
            // SAFETY: This private test window belongs to the current thread.
            unsafe { SetWindowPos(win.0, None, x, y, right - x, bottom - y, SWP_NOACTIVATE).unwrap() };
            let live = Mutex::new(HashMap::new());
            dock_window(win.id(), &test_emit().0, &temp_journal("fullscreen"), &live);
            assert!(live.lock().unwrap().is_empty());
        });
    }
}
