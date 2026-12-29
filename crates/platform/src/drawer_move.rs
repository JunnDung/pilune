//! WinEvent move-size tracking for dragging normal app windows onto the pill.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use pilune_core::data::{MonitorId, Rect, WindowId};
use pilune_core::msg::{Emit, Event};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, GetCursorPos, GetWindowRect,
    GetWindowThreadProcessId, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

/// Screen rectangles in physical pixels (same space as `GetCursorPos`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorRects {
    pub monitor: MonitorId,
    pub pill: Rect,
    pub panel: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragSample {
    pub over_pill: Option<MonitorId>,
    pub over_panel: bool,
}

/// True when the window changed size by dragging a border (one edge stays fixed).
pub fn is_border_resize(before: Rect, after: Rect) -> bool {
    if before == after {
        return false;
    }
    let w_changed = before.w != after.w;
    let h_changed = before.h != after.h;
    if !w_changed && !h_changed {
        return false;
    }
    let left = before.x == after.x;
    let top = before.y == after.y;
    let right = before.x + before.w == after.x + after.w;
    let bottom = before.y + before.h == after.y + after.h;
    (w_changed && (left || right)) || (h_changed && (top || bottom))
}

fn rect_contains(r: Rect, p: (i32, i32)) -> bool {
    p.0 >= r.x && p.0 < r.x + r.w && p.1 >= r.y && p.1 < r.y + r.h
}

/// Sample cursor against pill and open panel rects on each monitor.
pub fn sample_drag(cursor: (i32, i32), monitors: &[MonitorRects]) -> DragSample {
    let mut over_pill = None;
    let mut over_panel = false;
    for m in monitors {
        if rect_contains(m.pill, cursor) {
            over_pill = Some(m.monitor);
        }
        if m.panel.as_ref().is_some_and(|p| rect_contains(*p, cursor)) {
            over_panel = true;
        }
    }
    DragSample { over_pill, over_panel }
}

pub fn drop_in_panel(sample: &DragSample) -> bool {
    sample.over_pill.is_some() || sample.over_panel
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Pending {
        window: WindowId,
        start: Rect,
    },
    Active {
        window: WindowId,
        app_id: String,
        last_pill: Option<MonitorId>,
        last_panel: bool,
    },
}

struct Shared {
    emit: Emit,
    skip_pid: u32,
    rects: Vec<MonitorRects>,
    phase: Phase,
    resolve: Arc<dyn Fn(WindowId) -> Option<String> + Send + Sync>,
}

thread_local! {
    static MOVE: RefCell<Option<Arc<Mutex<Shared>>>> = const { RefCell::new(None) };
    static CURSOR: RefCell<Option<(i32, i32)>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_cursor(pos: Option<(i32, i32)>) {
    CURSOR.with(|c| *c.borrow_mut() = pos);
}

fn rect_from_win(r: &RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}

fn cursor_at() -> (i32, i32) {
    if let Some(p) = CURSOR.with(|c| *c.borrow()) {
        return p;
    }
    let mut p = POINT::default();
    // SAFETY: `p` is a valid write target.
    let _ = unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

fn win_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: Reads the frame of a live top-level window.
    unsafe { GetWindowRect(hwnd, &mut r).ok() }.map(|_| rect_from_win(&r))
}

fn win_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: Reads process id for a window handle.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn emit_edges(emit: &Emit, phase: &mut Phase, sample: &DragSample) {
    let Phase::Active {
        last_pill,
        last_panel,
        ..
    } = phase
    else {
        return;
    };
    match (sample.over_pill, *last_pill) {
        (Some(m), None) => emit(Event::DrawerOverPill(m)),
        (Some(m), Some(prev)) if prev != m => emit(Event::DrawerOverPill(m)),
        (None, Some(_)) => emit(Event::DrawerLeftPill),
        _ => {}
    }
    if sample.over_panel && !*last_panel {
        emit(Event::DrawerOverPanel(true));
    } else if !sample.over_panel && *last_panel {
        emit(Event::DrawerOverPanel(false));
    }
    *last_pill = sample.over_pill;
    *last_panel = sample.over_panel;
}

fn promote_pending(st: &mut Shared) {
    let Phase::Pending { window, start } = st.phase.clone() else {
        return;
    };
    let hwnd = HWND(window as *mut c_void);
    let Some(now) = win_rect(hwnd) else {
        st.phase = Phase::Idle;
        return;
    };
    if is_border_resize(start, now) {
        st.phase = Phase::Idle;
        return;
    }
    if now == start {
        return;
    }
    let Some(app_id) = (st.resolve)(window) else {
        st.phase = Phase::Idle;
        return;
    };
    (st.emit)(Event::DrawerMoveStart {
        window,
        app_id: app_id.clone(),
    });
    let sample = sample_drag(cursor_at(), &st.rects);
    let emit = st.emit.clone();
    let mut phase = Phase::Active {
        window,
        app_id,
        last_pill: None,
        last_panel: false,
    };
    emit_edges(&emit, &mut phase, &sample);
    st.phase = phase;
}

fn finish_move(st: &mut Shared, window: WindowId) {
    if let Phase::Active { window: w, .. } = &st.phase
        && *w == window
    {
        let sample = sample_drag(cursor_at(), &st.rects);
        (st.emit)(Event::DrawerDropped {
            window,
            in_panel: drop_in_panel(&sample),
        });
    }
    st.phase = Phase::Idle;
    (st.emit)(Event::DrawerMoveEnd);
}

/// Timer tick from the UI thread (~30 ms while move-size is active).
pub fn poll_active_move() {
    let Some(shared) = MOVE.with(|c| c.borrow().clone()) else {
        return;
    };
    let Ok(mut st) = shared.lock() else { return };
    if matches!(st.phase, Phase::Pending { .. }) {
        promote_pending(&mut st);
    }
    if matches!(st.phase, Phase::Active { .. }) {
        let sample = sample_drag(cursor_at(), &st.rects);
        let emit = st.emit.clone();
        emit_edges(&emit, &mut st.phase, &sample);
    }
}

unsafe extern "system" fn move_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let Some(shared) = MOVE.with(|c| c.borrow().clone()) else {
        return;
    };
    let Ok(mut st) = shared.lock() else { return };
    if win_pid(hwnd) == st.skip_pid {
        return;
    }
    let window = hwnd.0 as isize;
    if window == 0 {
        return;
    }
    match event {
        x if x == EVENT_SYSTEM_MOVESIZESTART => {
            let Some(start) = win_rect(hwnd) else { return };
            (st.emit)(Event::DrawerMoveBegin { window });
            st.phase = Phase::Pending { window, start };
        }
        x if x == EVENT_SYSTEM_MOVESIZEEND => {
            finish_move(&mut st, window);
        }
        _ => {}
    }
}

struct ActiveMove {
    hook: HWINEVENTHOOK,
    shared: Arc<Mutex<Shared>>,
}

impl Drop for ActiveMove {
    fn drop(&mut self) {
        if !self.hook.is_invalid() {
            // SAFETY: This thread installed the hook.
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
        }
        MOVE.with(|c| {
            if c.borrow().as_ref().is_some_and(|a| Arc::ptr_eq(a, &self.shared)) {
                *c.borrow_mut() = None;
            }
        });
    }
}

pub struct DrawerMove {
    inner: Option<ActiveMove>,
}

impl DrawerMove {
    pub fn new(
        emit: Emit,
        skip_pid: u32,
        resolve: impl Fn(WindowId) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            emit,
            skip_pid,
            rects: Vec::new(),
            phase: Phase::Idle,
            resolve: Arc::new(resolve),
        }));
        MOVE.with(|c| *c.borrow_mut() = Some(shared.clone()));
        // SAFETY: Out-of-context hook; callback emits events and updates mutex state only.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_MOVESIZESTART,
                EVENT_SYSTEM_MOVESIZEEND,
                None,
                Some(move_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            MOVE.with(|c| *c.borrow_mut() = None);
            return Self { inner: None };
        }
        Self {
            inner: Some(ActiveMove { hook, shared }),
        }
    }

    pub fn set_monitors(&self, rects: Vec<MonitorRects>) {
        if let Some(inner) = &self.inner
            && let Ok(mut st) = inner.shared.lock()
        {
            st.rects = rects;
        }
    }

    pub fn active(&self) -> bool {
        self.inner.as_ref().is_some_and(|i| {
            i.shared
                .lock()
                .ok()
                .is_some_and(|s| !matches!(s.phase, Phase::Idle))
        })
    }
}

#[cfg(test)]
#[allow(unsafe_op_in_unsafe_fn)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    use std::sync::Arc;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Accessibility::HWINEVENTHOOK;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, SW_SHOWNOACTIVATE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
        WS_VISIBLE,
    };
    use windows::core::w;

    fn emit_channel() -> (Emit, std::sync::mpsc::Receiver<Event>) {
        let (tx, rx) = sync_channel(64);
        let emit: Emit = Arc::new(move |e| {
            let _ = tx.send(e);
        });
        (emit, rx)
    }

    unsafe fn test_top_level(title: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wnd_proc),
                hInstance: GetModuleHandleW(None).unwrap().into(),
                lpszClassName: w!("PiluneDrawerMoveTest"),
                ..Default::default()
            };
            // SAFETY: Registers a window class once for tests.
            let _ = RegisterClassW(&wc);
        });
        let inst = GetModuleHandleW(None).unwrap();
        let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
        // SAFETY: Creates a visible top-level test window.
        CreateWindowExW(
            Default::default(),
            w!("PiluneDrawerMoveTest"),
            windows::core::PCWSTR(wide.as_ptr()),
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
        .unwrap()
    }

    unsafe extern "system" fn test_wnd_proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: Default window procedure for test HWND.
        DefWindowProcW(h, msg, wparam, lparam)
    }

    fn fire_move(hwnd: HWND, start: bool) {
        let event = if start {
            EVENT_SYSTEM_MOVESIZESTART
        } else {
            EVENT_SYSTEM_MOVESIZEEND
        };
        // SAFETY: Calls the hook proc installed by `DrawerMove::new` on this thread.
        unsafe {
            move_event_proc(HWINEVENTHOOK::default(), event, hwnd, 0, 0, 0, 0);
        }
    }

    #[test]
    fn sample_over_pill_and_panel() {
        let rects = vec![MonitorRects {
            monitor: 0,
            pill: Rect { x: 100, y: 0, w: 80, h: 40 },
            panel: Some(Rect { x: 100, y: 40, w: 400, h: 500 }),
        }];
        let s = sample_drag((120, 20), &rects);
        assert_eq!(s.over_pill, Some(0));
        assert!(!s.over_panel);
        let s = sample_drag((200, 200), &rects);
        assert!(s.over_panel);
        assert_eq!(s.over_pill, None);
    }

    #[test]
    fn left_pill_when_cursor_leaves() {
        let rects = vec![MonitorRects {
            monitor: 1,
            pill: Rect { x: 0, y: 0, w: 50, h: 50 },
            panel: None,
        }];
        assert_eq!(sample_drag((10, 10), &rects).over_pill, Some(1));
        assert_eq!(sample_drag((200, 200), &rects).over_pill, None);
    }

    #[test]
    fn border_resize_ignored() {
        let a = Rect { x: 10, y: 20, w: 300, h: 200 };
        let moved = Rect { x: 40, y: 60, w: 300, h: 200 };
        assert!(!is_border_resize(a, moved));
        let resized = Rect { x: 10, y: 20, w: 400, h: 200 };
        assert!(is_border_resize(a, resized));
        let resized_h = Rect { x: 10, y: 20, w: 300, h: 280 };
        assert!(is_border_resize(a, resized_h));
    }

    #[test]
    fn two_monitors_mixed_scale_rects() {
        let rects = vec![
            MonitorRects {
                monitor: 0,
                pill: Rect { x: 1920, y: 10, w: 120, h: 48 },
                panel: None,
            },
            MonitorRects {
                monitor: 1,
                pill: Rect { x: 10, y: 1070, w: 200, h: 60 },
                panel: Some(Rect { x: 10, y: 200, w: 876, h: 800 }),
            },
        ];
        assert_eq!(sample_drag((1950, 30), &rects).over_pill, Some(0));
        assert_eq!(sample_drag((100, 1100), &rects).over_pill, Some(1));
        assert!(sample_drag((400, 500), &rects).over_panel);
    }

    #[test]
    fn drag_begin_move_drop_over_pill() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (emit, rx) = emit_channel();
        // SAFETY: Reads the current process id for hook filtering.
        let pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
        let _dm = DrawerMove::new(emit, pid.saturating_add(1), |_| Some("test.exe".into()));
        let rects = vec![MonitorRects {
            monitor: 0,
            pill: Rect { x: 100, y: 100, w: 200, h: 60 },
            panel: Some(Rect { x: 100, y: 160, w: 500, h: 600 }),
        }];
        _dm.set_monitors(rects);
        // SAFETY: Test window for move-size hooks.
        let hwnd = unsafe { test_top_level("drawer-drag", 300, 300, 320, 200) };
        // SAFETY: Shows the test window without activating.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let wid = hwnd.0 as isize;
        fire_move(hwnd, true);
        // SAFETY: Moves the test window so `promote_pending` sees a real drag.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                None,
                200,
                200,
                320,
                200,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        set_test_cursor(Some((150, 130)));
        poll_active_move();
        fire_move(hwnd, false);
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            events.iter().any(|e| matches!(e, Event::DrawerMoveBegin { window: w } if *w == wid)),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(e, Event::DrawerMoveStart { window: w, .. } if *w == wid)),
            "{events:?}"
        );
        assert!(events.iter().any(|e| matches!(e, Event::DrawerOverPill(0))), "{events:?}");
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::DrawerDropped { window: w, in_panel: true } if *w == wid
            )),
            "{events:?}"
        );
        assert!(events.iter().any(|e| matches!(e, Event::DrawerMoveEnd)));
        set_test_cursor(None);
        // SAFETY: Destroy test window.
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd); }
    }

    #[test]
    fn border_resize_emits_begin_and_end_without_drop() {
        let _serial = crate::apps::tests::LIVE_HWND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (emit, rx) = emit_channel();
        // SAFETY: Reads the current process id for hook filtering.
        let pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
        let _dm = DrawerMove::new(emit, pid.saturating_add(1), |_| None);
        // SAFETY: Test window for resize simulation.
        let hwnd = unsafe { test_top_level("drawer-resize", 50, 50, 400, 300) };
        let wid = hwnd.0 as isize;
        fire_move(hwnd, true);
        // Widen the window while still in Pending — border resize.
        // SAFETY: Resizes the test window during an active move-size.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                None,
                50,
                50,
                520,
                300,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        poll_active_move();
        fire_move(hwnd, false);
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(events.iter().any(|e| matches!(e, Event::DrawerMoveBegin { window: w } if *w == wid)));
        assert!(!events.iter().any(|e| matches!(e, Event::DrawerDropped { .. })));
        assert!(events.iter().any(|e| matches!(e, Event::DrawerMoveEnd)));
        // SAFETY: Destroy test window.
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd); }
    }
}