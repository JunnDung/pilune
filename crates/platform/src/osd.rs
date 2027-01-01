//! Keeps the Windows brightness slider out of sight while the pill shows its own.
//!
//! Explorer draws volume, brightness and airplane mode in one window. Only a brightness change makes it transparent, and only
//! until Explorer hides it, so everything else Windows wants to show there still appears.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GWL_EXSTYLE, GetPropW, GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, LWA_ALPHA, RemovePropW, SetLayeredWindowAttributes, SetPropW, SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{PCWSTR, w};

/// Explorer shows its slider about a millisecond before the brightness event, but a busy PC can be later.
const APPEAR: Duration = Duration::from_millis(120);
/// The slider leaves after about 2.5 s. Each key press keeps it longer.
const CHECK: Duration = Duration::from_millis(150);

/// Set on a window while Pilune covers it, so that no other transparent window of Explorer is ever touched.
const MARK: PCWSTR = w!("PiluneCovered");

static BUSY: AtomicBool = AtomicBool::new(false);

/// Call when the pill shows a new brightness. Returns at once: Explorer may be slow to answer.
pub fn cover_brightness() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let started = thread::Builder::new().name("windows-slider".into()).spawn(|| {
        let until = Instant::now() + APPEAR;
        let found = loop {
            if let Some(h) = windows_of_explorer().find(|&h| slider(h)) {
                break Some(h);
            }
            if Instant::now() >= until {
                break None;
            }
            thread::sleep(Duration::from_millis(4));
        };
        if let Some(h) = found
            && cover(h)
        {
            // SAFETY: Both calls only read, and an old handle answers false.
            while covered(h) && unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() } {
                thread::sleep(CHECK);
            }
            uncover(h);
        }
        BUSY.store(false, Ordering::Release);
    });
    if started.is_err() {
        BUSY.store(false, Ordering::Release);
    }
}

/// Gives the window back after Pilune ended while it was covered.
pub fn restore() {
    windows_of_explorer().filter(|&h| covered(h)).for_each(uncover);
}

fn windows_of_explorer() -> impl Iterator<Item = HWND> {
    // SAFETY: Only looks up top-level windows by class.
    let next = |after: Option<HWND>| unsafe { FindWindowExW(None, after, w!("XamlExplorerHostIslandWindow"), None) }.ok();
    let pid_of = |h: HWND| {
        let mut pid = 0;
        // SAFETY: `pid` can be written. An old handle leaves it at 0.
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        pid
    };
    // SAFETY: Only reads the handle of the desktop window.
    let shell = pid_of(unsafe { GetShellWindow() });
    std::iter::successors(next(None), move |&h| next(Some(h))).filter(move |&h| shell != 0 && pid_of(h) == shell)
}

fn style(h: HWND) -> u32 {
    // SAFETY: Reads one number of any window.
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

fn slider(h: HWND) -> bool {
    let mut r = RECT::default();
    // SAFETY: `r` can be written, the rest only reads.
    let (shown, dpi) = unsafe { (IsWindowVisible(h).as_bool() && GetWindowRect(h, &mut r).is_ok(), GetDpiForWindow(h)) };
    shown && looks_like_slider(style(h), r.right - r.left, r.bottom - r.top, dpi)
}

/// Task View and the Alt+Tab of Windows use the same class, but are far larger.
fn looks_like_slider(style: u32, w: i32, h: i32, dpi: u32) -> bool {
    let flags = WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
    let at = |v: i32| v * dpi.max(96) as i32 / 96;
    style & flags == flags && (1..=at(420)).contains(&w) && (1..=at(120)).contains(&h)
}

fn cover(h: HWND) -> bool {
    let old = style(h);
    if old & WS_EX_LAYERED.0 != 0 {
        return false;
    }
    // SAFETY: Marks and changes one style bit of a window of this user. Windows refuses when it may not.
    unsafe {
        if SetPropW(h, MARK, Some(HANDLE(1 as _))).is_err() {
            return false;
        }
        SetWindowLongPtrW(h, GWL_EXSTYLE, (old | WS_EX_LAYERED.0) as isize);
        if SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA).is_err() {
            uncover(h);
            return false;
        }
    }
    true
}

fn covered(h: HWND) -> bool {
    // SAFETY: Only reads the mark.
    !unsafe { GetPropW(h, MARK) }.is_invalid()
}

fn uncover(h: HWND) {
    // Explorer may have destroyed the slider and Windows may have reused its handle.
    if !covered(h) { return; }
    // SAFETY: Undoes `cover` on the same window.
    unsafe {
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        SetWindowLongPtrW(h, GWL_EXSTYLE, (style(h) & !WS_EX_LAYERED.0) as isize);
        let _ = RemovePropW(h, MARK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_small_slider_is_covered() {
        // Measured on Windows 11 build 26300, at 100 %.
        let style = 0x0820_0088;
        assert!(looks_like_slider(style, 300, 59, 96));
        assert!(looks_like_slider(style, 169, 61, 96));
        assert!(looks_like_slider(style, 600, 118, 192));
        assert!(!looks_like_slider(style, 1920, 1080, 96));
        assert!(!looks_like_slider(style, 600, 300, 96));
        assert!(!looks_like_slider(style, 0, 0, 96));
        assert!(!looks_like_slider(0x0020_0088, 169, 61, 96));
    }

    #[test]
    fn a_covered_window_is_given_back() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: A hidden window of this test.
        unsafe {
            let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP, 0, 0, 169, 61, None, None, None, None).unwrap();
            let before = style(h);
            assert!(!covered(h));
            assert!(cover(h) && covered(h));
            assert!(!cover(h), "a window that is already transparent is left alone");
            uncover(h);
            assert!(!covered(h));
            assert_eq!(style(h), before);
            SetWindowLongPtrW(h, GWL_EXSTYLE, (before | WS_EX_LAYERED.0) as isize);
            uncover(h);
            assert_eq!(style(h), before | WS_EX_LAYERED.0, "leave unmarked windows alone");
            DestroyWindow(h).unwrap();
        }
    }
}
