// SPDX-License-Identifier: GPL-3.0-only
//! Window hiding follows GlazeWM (GPL-3.0), rewritten for Pilune.
//! Hides windows of other apps without touching their state: they keep running, keep their place and are just not drawn.
//!
//! Windows has no documented call for this on other apps' windows. The shell does it for virtual desktops, and this asks the
//! shell the same way GlazeWM does. When it stops working, [`set`] fails and nothing is hidden.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;

use pilune_core::data::WindowId;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWM_CLOAKED_SHELL, DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider,
};
use windows::core::{GUID, HRESULT, IUnknown, Interface, Result};

const IMMERSIVE_SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);

/// Undocumented. The unused methods only keep the order.
#[windows_core::interface("1841c6d7-4f9d-42c0-af41-8747538f10e5")]
unsafe trait IApplicationViewCollection: IUnknown {
    unsafe fn m1(&self);
    unsafe fn m2(&self);
    unsafe fn m3(&self);
    unsafe fn view_for_hwnd(&self, window: isize, view: *mut Option<IApplicationView>) -> HRESULT;
}

/// Undocumented. The unused methods only keep the order.
#[windows_core::interface("372e1d3b-38d3-42e4-a15b-8ab2b178f513")]
unsafe trait IApplicationView: IUnknown {
    unsafe fn m1(&self);
    unsafe fn m2(&self);
    unsafe fn m3(&self);
    unsafe fn m4(&self);
    unsafe fn m5(&self);
    unsafe fn m6(&self);
    unsafe fn m7(&self);
    unsafe fn m8(&self);
    unsafe fn m9(&self);
    unsafe fn set_cloak(&self, kind: u32, flag: i32) -> HRESULT;
    unsafe fn m11(&self);
    unsafe fn m12(&self);
    unsafe fn m13(&self);
    unsafe fn m14(&self);
    unsafe fn m15(&self);
    unsafe fn m16(&self);
    unsafe fn m17(&self);
    unsafe fn m18(&self);
    unsafe fn m19(&self);
    unsafe fn m20(&self);
    unsafe fn m21(&self);
    unsafe fn m22(&self);
    unsafe fn m23(&self);
    unsafe fn m24(&self);
    unsafe fn show_in_switchers(&self, show: *mut i32) -> HRESULT;
}

/// The COM objects stop working when Explorer restarts, so they are made again after a failure.
struct Shell {
    views: Option<IApplicationViewCollection>,
    com: bool,
}

impl Shell {
    fn connect() -> Result<IApplicationViewCollection> {
        // SAFETY: The caller initialized COM on this thread, and the interface comes from the shell itself.
        unsafe {
            let shell: IServiceProvider = CoCreateInstance(&IMMERSIVE_SHELL, None, CLSCTX_ALL)?;
            shell.QueryService(&IApplicationViewCollection::IID)
        }
    }

    fn set(&mut self, id: WindowId, on: bool) -> Result<()> {
        let views = match &self.views {
            Some(views) => views,
            None => self.views.insert(Self::connect()?),
        };
        let mut view = None;
        // SAFETY: `view` can be written to. The shell checks the window handle. 1 is the kind virtual desktops use.
        unsafe {
            views.view_for_hwnd(id, &raw mut view).ok()?;
            let view = view.ok_or_else(windows::core::Error::empty)?;
            if (on && crate::recovery::stopping()) || !crate::recovery::marked(id) { return Err(windows::core::Error::empty()); }
            view.set_cloak(1, if on { 2 } else { 0 }).ok()
        }
    }
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

/// Every thread that called [`set`] calls this before it ends. Left to the end of the thread, Windows would run it under the
/// lock for loading DLLs, where COM can wait forever and the process never goes away.
pub(crate) fn disconnect() {
    let Some(shell) = SHELL.take() else { return };
    // The objects first, they need COM.
    drop(shell.views);
    if shell.com {
        // SAFETY: Pairs with the successful `CoInitializeEx` in `set`, on the same thread.
        unsafe { CoUninitialize() };
    }
}

/// Hide or show one top-level window. The caller keeps COM's message queue running or returns soon.
pub(crate) fn set(id: WindowId, on: bool) -> Result<()> {
    SHELL.with_borrow_mut(|s| {
        let s = s.get_or_insert_with(|| Shell {
            views: None,
            // SAFETY: Starts COM for this thread. A thread that already has it in another mode keeps that mode.
            com: unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok(),
        });
        s.set(id, on).or_else(|_| {
            s.views = None;
            s.set(id, on)
        })
    })
}

/// One lazy connection per enumeration. Drop it on the calling thread before its COM guard.
#[derive(Default)]
pub(crate) struct Switchers(std::cell::OnceCell<Option<IApplicationViewCollection>>);

impl Switchers {
    /// Whether Windows offers this window. Keep suspended apps when the shell cannot answer.
    pub(crate) fn in_switchers(&self, id: WindowId) -> Option<bool> {
        let views = self.0.get_or_init(|| Shell::connect().ok()).as_ref()?;
        let (mut view, mut show) = (None, 0);
        // SAFETY: Both results can be written to, and the shell checks the window handle.
        unsafe {
            views.view_for_hwnd(id, &raw mut view).ok().ok()?;
            view?.show_in_switchers(&raw mut show).ok().ok()?;
        }
        Some(show != 0)
    }
}

/// The shell hides this window, for Pilune or for a virtual desktop. Still true for a moment after Pilune shows it.
pub(crate) fn hidden(id: WindowId) -> Option<bool> {
    let mut cloak = 0u32;
    // SAFETY: The attribute is one `u32`. A closed window gives an error.
    let read = unsafe {
        DwmGetWindowAttribute(HWND(id as *mut c_void), DWMWA_CLOAKED, (&raw mut cloak).cast(), size_of::<u32>() as u32)
    };
    read.is_ok().then_some(cloak & DWM_CLOAKED_SHELL != 0)
}

use std::{collections::HashMap, sync::Mutex, time::{Duration, Instant}};
/// Windows Pilune just showed. Windows can take some 70 ms to act on it and calls them hidden until then.
static COMING: Mutex<Option<HashMap<WindowId, Instant>>> = Mutex::new(None);
const COMING_FOR: Duration = Duration::from_secs(1);
const LANDED: Duration = Duration::from_millis(60);

fn coming_with<T>(f: impl FnOnce(&mut HashMap<WindowId, Instant>) -> T) -> T {
    let mut all = COMING.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    all.retain(|_, at| at.elapsed() < COMING_FOR);
    f(all)
}

pub(crate) fn is_coming(id: WindowId) -> bool {
    coming_with(|c| c.contains_key(&id))
}

/// Too early to hide this window again: hidden now, it would come back by itself. A normal window needs some 15 ms after it
/// shows, a Store app does not even show before 100 ms.
pub(crate) fn is_landing(id: WindowId) -> bool {
    coming_with(|c| c.get(&id).map(|at| at.elapsed())).is_some_and(|age| age < LANDED || is_hidden(id))
}


pub(crate) fn is_hidden(id: WindowId) -> bool {
    hidden(id) != Some(false)
}
pub(crate) fn coming(id: WindowId, on: bool) {
    coming_with(|c| if on { c.remove(&id) } else { c.insert(id, Instant::now()) });
}
