//! The unread numbers that apps hand to the taskbar with `ITaskbarList3::SetOverlayIcon`.
//!
//! Windows finds the receiver of these calls through the `TaskbandHWND` property of the first `Shell_TrayWnd`, which is
//! ours. A hidden window stands there, reads the number and sends every message on to Explorer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use pilune_core::msg::{Emit, Event};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{SHLockShared, SHUnlockShared};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, ISMEX_NOSEND, InSendMessageEx, IsWindow,
    MSGFLT_ALLOW, PostMessageW, RegisterClassW, UnregisterClassW, WM_USER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::host::{forward_sync, pid_of, process_alive, query_process_full_path};

const CLASS: PCWSTR = w!("Pilune.Taskband");
/// `wParam` is the window of the app, `lParam` the icon, or none to remove it.
const OVERLAY_ICON: u32 = WM_USER + 79;
/// Follows the icon. `lParam` is a shared block of the app with the text for screen readers.
const OVERLAY_TEXT: u32 = WM_USER + 85;
/// Longer texts hold no number worth reading.
const MAX_TEXT: usize = 128;

struct Badge {
    exe: String,
    shown: bool,
}

thread_local! {
    static OWN: Cell<HWND> = Cell::new(HWND::default());
    static EXPLORER: Cell<HWND> = Cell::new(HWND::default());
    static EMIT: RefCell<Option<Emit>> = const { RefCell::new(None) };
    /// By process.
    static BADGES: RefCell<HashMap<u32, Badge>> = RefCell::new(HashMap::new());
}

/// Lives on the tray thread.
pub(super) struct Band;

impl Band {
    /// Without this window everything still goes straight to Explorer, only the numbers are missing.
    pub fn open(emit: Emit) -> Self {
        // SAFETY: Static class name, a hidden window of this thread, closed by `drop`.
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: CLASS, ..Default::default() });
            if let Ok(h) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, None, WS_POPUP, 0, 0, 0, 0, None, None, None, None) {
                // Apps with fewer rights than Pilune reach Explorer, so they must get through here too.
                for m in WM_USER + 40..=WM_USER + 100 {
                    let _ = ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, None);
                }
                OWN.set(h);
            }
        }
        EMIT.set(Some(emit));
        Self
    }
}

impl Drop for Band {
    fn drop(&mut self) {
        EMIT.set(None);
        BADGES.take();
        // SAFETY: The window belongs to this thread.
        unsafe {
            let own = OWN.take();
            if !own.is_invalid() {
                let _ = DestroyWindow(own);
            }
            let _ = UnregisterClassW(CLASS, None);
        }
    }
}

/// The window for `TaskbandHWND`, given the one of Explorer.
pub(super) fn stand_in(explorer: HWND) -> HWND {
    EXPLORER.set(explorer);
    let own = OWN.get();
    if own.is_invalid() { explorer } else { own }
}

/// Whether messages that arrive at `band` still reach Explorer.
pub(super) fn alive(band: HWND) -> bool {
    let end = if band == OWN.get() { EXPLORER.get() } else { band };
    // SAFETY: Only asks whether the window exists.
    !end.is_invalid() && unsafe { IsWindow(Some(end)).as_bool() }
}

/// An app that has ended has no number any more.
pub(super) fn drop_dead() {
    let gone: Vec<Badge> = BADGES.with_borrow_mut(|b| b.extract_if(|pid, _| !process_alive(*pid)).map(|(_, b)| b).collect());
    for b in gone {
        send(b.exe, None);
    }
}

fn send(exe: String, count: Option<u32>) {
    if let Some(emit) = EMIT.with_borrow(Clone::clone) {
        emit(Event::AppBadge(exe, count));
    }
}

/// The first number in a text such as `3`, `99+` or `5 unread messages`.
fn number(text: &str) -> Option<u32> {
    let digits = text.trim_start_matches(|c: char| !c.is_ascii_digit());
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

fn shared_text(block: LPARAM, pid: u32) -> Option<String> {
    if block.0 == 0 {
        return None;
    }
    // SAFETY: The app keeps the block until its call returns, and it ends with a zero. Reading stops there.
    unsafe {
        let p = SHLockShared(HANDLE(block.0 as _), pid).cast::<u16>();
        if p.is_null() {
            return None;
        }
        let len = (0..MAX_TEXT).take_while(|&i| p.add(i).read_unaligned() != 0).count();
        let text: Vec<u16> = (0..len).map(|i| p.add(i).read_unaligned()).collect();
        let _ = SHUnlockShared(p.cast());
        Some(String::from_utf16_lossy(&text))
    }
}

fn observe(m: u32, w: WPARAM, l: LPARAM) {
    let pid = pid_of(HWND(w.0 as _));
    if pid == 0 {
        return;
    }
    if m == OVERLAY_ICON {
        let shown = l.0 != 0;
        let known = BADGES.with_borrow_mut(|b| b.get_mut(&pid).map(|b| b.shown = shown).is_some());
        if !known {
            let Some(exe) = query_process_full_path(pid) else { return };
            BADGES.with_borrow_mut(|b| b.insert(pid, Badge { exe, shown }));
        }
        if !shown && let Some(exe) = BADGES.with_borrow(|b| b.get(&pid).map(|b| b.exe.clone())) {
            send(exe, Some(0));
        }
    } else if let Some(exe) = BADGES.with_borrow(|b| b.get(&pid).filter(|b| b.shown).map(|b| b.exe.clone())) {
        // A picture without a number, such as "busy", says nothing about messages.
        send(exe, shared_text(l, pid).as_deref().and_then(number));
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if !(WM_USER..=0xBFFF).contains(&m) {
        // SAFETY: Passes the parameters on unchanged.
        return unsafe { DefWindowProcW(h, m, w, l) };
    }
    if matches!(m, OVERLAY_ICON | OVERLAY_TEXT) {
        observe(m, w, l);
    }
    let explorer = EXPLORER.get();
    if explorer.is_invalid() || explorer == h {
        return LRESULT(0);
    }
    // SAFETY: Whole numbers and handles, passed on the way they came.
    unsafe {
        if InSendMessageEx(None) == ISMEX_NOSEND {
            let _ = PostMessageW(Some(explorer), m, w, l);
            return LRESULT(0);
        }
    }
    LRESULT(forward_sync(explorer, m, w, l).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use windows::Win32::UI::Shell::{SHAllocShared, SHFreeShared};
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, SendMessageW};

    #[test]
    fn numbers_are_found_in_badge_texts() {
        let cases = [("3", Some(3)), ("99+", Some(99)), ("5 unread messages", Some(5)), ("Có 12 tin", Some(12)), ("Busy", None), ("", None)];
        for (text, n) in cases {
            assert_eq!(number(text), n, "{text}");
        }
    }

    thread_local!(static GOT: RefCell<Vec<u32>> = const { RefCell::new(vec![]) });

    unsafe extern "system" fn explorer(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if (WM_USER..=0xBFFF).contains(&m) {
            GOT.with_borrow_mut(|g| g.push(m));
            return LRESULT(7);
        }
        // SAFETY: Passes the parameters on unchanged.
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    #[test]
    fn badges_are_read_and_passed_on() {
        let seen = Arc::new(Mutex::new(vec![]));
        let sink = seen.clone();
        let band = Band::open(Arc::new(move |e| if let Event::AppBadge(exe, n) = e { sink.lock().unwrap().push((exe, n)) }));
        // SAFETY: Hidden windows of this thread and a shared block that is freed after the call.
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(explorer), lpszClassName: w!("Pilune.Test.Band"), ..Default::default() });
            let target = CreateWindowExW(WS_EX_NOACTIVATE, w!("Pilune.Test.Band"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
            let own = stand_in(target);
            assert!(own != target && alive(own));
            // Real apps send from another process, so the test sends from another thread.
            let (to, app) = (own.0 as isize, target.0 as usize);
            let sender = std::thread::spawn(move || {
                let send = |m, l| SendMessageW(HWND(to as _), m, Some(WPARAM(app)), Some(LPARAM(l))).0;
                let pid = std::process::id();
                for (icon, text) in [(1, "3"), (1, "Busy"), (0, "0")] {
                    assert_eq!(send(OVERLAY_ICON, icon), 7, "the answer of Explorer");
                    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
                    let block = SHAllocShared(Some(text.as_ptr().cast()), (text.len() * 2) as u32, pid);
                    send(OVERLAY_TEXT, block.0 as isize);
                    let _ = SHFreeShared(block, pid);
                }
                send(WM_USER + 64, 5);
            });
            while !sender.is_finished() {
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_REMOVE);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            sender.join().unwrap();
            assert_eq!(GOT.take(), [OVERLAY_ICON, OVERLAY_TEXT, OVERLAY_ICON, OVERLAY_TEXT, OVERLAY_ICON, OVERLAY_TEXT, WM_USER + 64]);
            let _ = DestroyWindow(target);
        }
        assert!(!alive(OWN.get()));
        let exe = query_process_full_path(std::process::id()).unwrap();
        assert_eq!(*seen.lock().unwrap(), [(exe.clone(), Some(3)), (exe.clone(), None), (exe, Some(0))]);
        drop(band);
        assert!(OWN.get().is_invalid());
    }
}
