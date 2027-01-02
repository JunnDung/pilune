//! The window of the floating Discord item: always on top, never focused, dragged with the left button.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pilune_core::data::MonitorId;
use pilune_core::msg::{Action, Msg};
use pilune_ui::{Frame, Ui, Win};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXDRAG, SM_CYDRAG, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use super::{Item, Queue, Role, item};

pub struct VoiceFloat {
    pub win: Win<Action>,
    spot: Rc<Spot>,
    frames: Vec<Frame<Action>>,
    fly: Option<Fly>,
    scale: f32,
}

/// On its way to the edge after the mouse let it go.
struct Fly {
    from: [i32; 2],
    to: [i32; 2],
    start: Instant,
}

const FLY: Duration = Duration::from_millis(260);

/// Fast at first, then slowing down into its place.
fn between(from: [i32; 2], to: [i32; 2], part: f32) -> [i32; 2] {
    let left = (1.0 - part.clamp(0.0, 1.0)).powi(3);
    [0, 1].map(|i| to[i] - ((to[i] - from[i]) as f32 * left).round() as i32)
}

/// What the window procedure needs, apart from the shell: it may run while the shell is borrowed.
#[derive(Default)]
pub(super) struct Spot {
    pub locked: Cell<bool>,
    pub monitor: Cell<MonitorId>,
    /// Corner of the item. The window itself is larger by the shadow.
    pub at: Cell<[i32; 2]>,
    drag: Cell<Option<Drag>>,
}

#[derive(Clone, Copy)]
struct Drag {
    pointer: [i32; 2],
    at: [i32; 2],
    moving: bool,
}

pub fn pointer() -> Option<[i32; 2]> {
    let mut p = POINT::default();
    // SAFETY: Windows only writes to the local variable.
    unsafe { GetCursorPos(&mut p) }.ok().map(|()| [p.x, p.y])
}

pub(super) fn drag(win: &Win<Action>, s: Rc<Spot>, swallow_right: bool, send: impl Fn([i32; 2], bool, bool) + 'static) {
    let hwnd = win.hwnd();
    win.raw_input(move |msg, w, l| {
        match msg {
            WM_RBUTTONDOWN | WM_RBUTTONUP => swallow_right,
            WM_LBUTTONDOWN if !s.locked.get() => {
                s.drag.set(pointer().map(|pointer| Drag { pointer, at: s.at.get(), moving: false }));
                false
            }
            WM_MOUSEMOVE => {
                let (Some(mut drag), Some(now)) = (s.drag.get(), pointer()) else { return false };
                if w & 1 == 0 {
                    s.drag.set(None);
                    if drag.moving { send(drag.at, true, true); }
                    return false;
                }
                let by = [now[0] - drag.pointer[0], now[1] - drag.pointer[1]];
                if !drag.moving {
                    // SAFETY: Only reads two system settings.
                    let far = unsafe { [GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)] };
                    if by[0].abs() < far[0] && by[1].abs() < far[1] {
                        return false;
                    }
                    // Without the capture the window drops its press, so letting go is not a click.
                    // Both calls come back here as WM_CAPTURECHANGED, before `moving` is set.
                    // SAFETY: The window belongs to this thread and is alive while it handles a message.
                    unsafe {
                        let _ = ReleaseCapture();
                        SetCapture(hwnd);
                    }
                    drag.moving = true;
                    s.drag.set(Some(drag));
                    // Held first, so that closing its card does not give the focus back and end the drag.
                    send(drag.at, false, false);
                }
                send([drag.at[0] + by[0], drag.at[1] + by[1]], false, false);
                true
            }
            WM_LBUTTONUP => {
                let Some(drag) = s.drag.take().filter(|d| d.moving) else { return false };
                // SAFETY: Gives back the capture taken when the drag began.
                let _ = unsafe { ReleaseCapture() };
                let now = pointer().unwrap_or(drag.pointer);
                let at = [drag.at[0] + now[0] - drag.pointer[0], drag.at[1] + now[1] - drag.pointer[1]];
                send(at, true, false);
                true
            }
            WM_CAPTURECHANGED if l != hwnd.0 as isize => {
                // Something else took the mouse: back to where the drag began.
                if let Some(drag) = s.drag.get().filter(|d| d.moving) {
                    s.drag.set(None);
                    send(drag.at, true, true);
                }
                false
            }
            _ => false,
        }
    });
}

impl VoiceFloat {
    /// `at`: where it starts, the pointer when it was just pulled off the bar.
    pub fn open(ui: &Rc<Ui>, queue: &Arc<Queue>, at: [i32; 2]) -> windows::core::Result<Self> {
        let spot = Rc::new(Spot { at: Cell::new(at), ..Spot::default() });
        let win = {
            let (queue, spot) = (queue.clone(), spot.clone());
            Win::new(ui, false, move |input| queue.push(item(input, Role::VoiceFloat, spot.monitor.get())))?
        };
        let (queue, s) = (queue.clone(), spot.clone());
        drag(&win, spot.clone(), true, move |at, done, _| {
            queue.push(Item::Msg(Msg::Do(s.monitor.get(), Action::VoiceMoved { at, done })));
            if !done && at == s.at.get() { queue.push(Item::Msg(Msg::Do(s.monitor.get(), Action::Dismiss))); }
        });
        Ok(Self { win, spot, frames: Vec::new(), fly: None, scale: 1.0 })
    }

    /// `glide`: move there in a short flight instead of at once. True while it is flying.
    pub fn show(&mut self, monitor: MonitorId, at: [i32; 2], scale: f32, frame: Frame<Action>, glide: bool) -> bool {
        self.spot.monitor.set(monitor);
        self.scale = scale;
        if !glide {
            self.fly = None;
        } else if self.fly.as_ref().map_or(self.spot.at.get(), |f| f.to) != at {
            self.fly = Some(Fly { from: self.spot.at.get(), to: at, start: Instant::now() });
        }
        if self.fly.is_none() {
            self.place(at);
        }
        let flying = self.step();
        if self.frames.first() != Some(&frame) {
            self.frames = vec![frame];
            self.win.set(self.frames.clone());
        }
        self.win.visible(true);
        flying
    }

    fn place(&self, at: [i32; 2]) {
        self.spot.at.set(at);
        self.win.origin(at[0], at[1], self.scale);
    }

    /// Next step of the flight. False once it has landed, or the mouse picked it up on the way.
    pub fn step(&mut self) -> bool {
        let Some(f) = &self.fly else { return false };
        if self.spot.drag.get().is_some() {
            return true;
        }
        let part = f.start.elapsed().as_secs_f32() / FLY.as_secs_f32();
        self.place(between(f.from, f.to, part));
        if part >= 1.0 {
            self.fly = None;
        }
        self.fly.is_some()
    }
}

#[test]
fn the_flight_starts_and_lands_exactly() {
    let (from, to) = ([900, 40], [10, 300]);
    assert_eq!((between(from, to, 0.0), between(from, to, 1.0), between(from, to, 7.0)), (from, to, to));
    let xs: Vec<i32> = (0..=10).map(|i| between(from, to, i as f32 / 10.0)[0]).collect();
    assert!(xs.windows(2).all(|w| w[0] >= w[1]), "{xs:?}");
}
