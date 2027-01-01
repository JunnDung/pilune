//! One non-activating window per desktop widget. Reuse the shell event queue and display inventory.
use super::*;
use pilune_core::{
    desktop::{Do, Size},
    msg::Sorted,
    widget::WidgetId,
};
use pilune_ui::node::{Fill, Lens};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_MENU};
use windows::Win32::UI::WindowsAndMessaging::{GW_HWNDPREV, GetWindow, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};

pub(super) struct Window {
    pub id: WidgetId,
    pub win: Win<Action>,
    /// Right above the desktop, as far as Windows has told.
    pub seated: bool,
    spot: Rc<float::Spot>,
    frame: Option<Frame<Action>>,
    moving: bool,
}

pub(super) struct Drag {
    id: WidgetId,
    at: [i32; 2],
    pointer: [i32; 2],
    pub done: bool,
    cancel: bool,
}

// Widget units: logical pixels times the size chosen for all widgets.
fn room(screen: &Screen, zoom: f32) -> [i32; 2] {
    let r = usable_rect(screen);
    [r.w, r.h].map(|v| (v as f32 / (screen.info.scale * zoom)).floor() as i32)
}

fn logical(screen: &Screen, zoom: f32, at: [i32; 2]) -> [i32; 2] {
    let r = usable_rect(screen);
    [at[0] - r.x, at[1] - r.y].map(|v| (v as f32 / (screen.info.scale * zoom)).round() as i32)
}

/// From a place in the work area to one counted from the corner of the screen.
fn on_screen(screen: &Screen, zoom: f32, at: [i32; 2]) -> [f32; 2] {
    let (work, full) = (usable_rect(screen), screen.info.rect);
    let unit = screen.info.scale * zoom;
    [at[0] as f32 + (work.x - full.x) as f32 / unit, at[1] as f32 + (work.y - full.y) as f32 / unit]
}

impl Window {
    fn new(shell: &Shell, id: WidgetId) -> windows::core::Result<Self> {
        let spot = Rc::new(float::Spot::default());
        let (queue, s) = (shell.queue.clone(), spot.clone());
        let win = Win::desktop(&shell.ui, move |input| {
            if let Input::Do(action) = input {
                queue.push(Item::Msg(Msg::Do(s.monitor.get(), action)));
            }
        })?;
        let queue = shell.queue.clone();
        float::drag(&win, spot.clone(), false, move |at, done, cancel| {
            let pointer = float::pointer().unwrap_or(at);
            queue.push(Item::DesktopDrag(Drag { id, at, pointer, done, cancel }));
        });
        Ok(Self { id, win, seated: false, spot, frame: None, moving: false })
    }

    fn place(&self, screen: &Screen, zoom: f32, mon: MonitorId, pos: [i32; 2]) {
        let r = usable_rect(screen);
        let scale = screen.info.scale * zoom;
        let [x, y] = pos.map(|v| (v as f32 * scale).round() as i32);
        self.spot.monitor.set(mon);
        self.spot.at.set([r.x + x, r.y + y]);
        self.win.origin(r.x + x, r.y + y, scale);
    }

    fn level(&mut self) {
        if self.seated {
            return;
        }
        // "Show desktop" lifts the desktop above the app windows. Stand right above it, wherever it is:
        // after a plain click on the desktop that is still below every app.
        // SAFETY: Only reads the window order.
        let after = unsafe { GetWindow(apps::desktop_window(), GW_HWNDPREV) }.unwrap_or(HWND_BOTTOM);
        // SAFETY: The HWND is owned by this thread. Never activate it or move it here.
        self.seated = after == self.win.hwnd()
            || unsafe { SetWindowPos(self.win.hwnd(), Some(after), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE) }.is_ok();
    }
}

impl Shell {
    pub(super) fn render_desktop(&mut self) {
        if self.desktop.is_empty() && self.app.saved.desktop.is_empty() {
            return;
        }
        let old = self.desktop.len();
        let zoom = self.app.desktop_zoom();
        let look = self.app.saved.desktop_look;
        let locked = look.locked || self.app.config.bar.locked;
        self.desktop.retain(|v| self.app.saved.desktop.contains_key(v.id) && self.app.desktop_id(v.id).is_some());
        let removed = self.desktop.len() != old;
        for (key, widget) in &self.app.saved.desktop {
            let Some(id) = self.app.desktop_id(key) else { continue };
            let mon = self.app.desktop_monitor(widget);
            let Some(m) = self.monitors.get(mon) else { continue };
            let index = self.desktop.iter().position(|v| v.id == id);
            if !self.app.desktop_uncovered(mon) {
                if let Some(i) = index
                    && !self.desktop[i].moving
                {
                    let v = &mut self.desktop[i];
                    v.seated = false;
                    if v.win.is_visible() {
                        // A hidden window never hears that the mouse has left.
                        v.win.held(false);
                        v.win.visible(false);
                    }
                }
                continue;
            }
            let i = if let Some(i) = index {
                i
            } else {
                match Window::new(self, id) {
                    Ok(window) => self.desktop.push(window),
                    Err(e) => {
                        self.files.log("desktop", &e.to_string());
                        continue;
                    }
                }
                self.desktop.len() - 1
            };
            if self.desktop[i].moving {
                continue;
            }
            let at = widget.position(room(&m.screen, zoom));
            let frame = frames::desktop(&self.cx(mon), id, widget.size, on_screen(&m.screen, zoom, at));
            let v = &mut self.desktop[i];
            v.spot.locked.set(locked);
            v.place(&m.screen, zoom, mon, at);
            if v.frame.as_ref() != Some(&frame) {
                v.win.set(vec![frame.clone()]);
                v.frame = Some(frame);
            }
            v.win.hover_effect(look.hover);
            v.win.visible(true);
            v.level();
        }
        if removed || self.desktop.len() != old {
            self.src.apps.widget_windows(self.desktop.iter().map(|v| v.win.hwnd().0 as isize).collect());
            self.src.apps.own(&self.own_hwnds());
        }
    }

    pub(super) fn drag_desktop(&mut self, drag: Drag, effects: &mut Vec<Effect>) {
        let id = drag.id;
        let zoom = self.app.desktop_zoom();
        let Some(v) = self.desktop.iter_mut().find(|v| v.id == id) else { return };
        if v.moving == drag.done { v.win.held(!drag.done); }
        v.moving = !drag.done;
        if drag.cancel || self.app.config.bar.locked || self.app.saved.desktop_look.locked {
            v.moving = false;
            return;
        }
        let [x, y] = drag.pointer;
        let mon = self
            .monitors
            .iter()
            .position(|m| {
                let r = m.screen.info.rect;
                (r.x..r.x + r.w).contains(&x) && (r.y..r.y + r.h).contains(&y)
            })
            .unwrap_or(0);
        let Some(m) = self.monitors.get(mon) else { return };
        let screen = &m.screen;
        let r = screen.info.rect;
        let (px, py) = ((x - r.x) as f32 / screen.info.scale, (y - r.y) as f32 / screen.info.scale);
        let inside = |f: RectF| px >= f.x && px < f.x + f.w && py >= f.y && py < f.y + f.h;
        // SAFETY: Read only the modifier for this input message.
        let snap = unsafe { GetKeyState(VK_MENU.0 as i32) } >= 0;
        let at = self.app.desktop_position(mon, id, room(screen, zoom), logical(screen, zoom, drag.at), snap);
        if !drag.done {
            v.place(screen, zoom, mon, at);
            // The piece of the wallpaper behind it follows.
            let at = on_screen(screen, zoom, at);
            if let Some(f) = &mut v.frame
                && let Fill::Lens(Lens { bounds, .. }, _) | Fill::Mica(_, bounds) = &mut f.fill
            {
                [bounds[0], bounds[1]] = at.map(|v| -v);
                v.win.set(vec![f.clone()]);
            }
            return;
        }
        let action = if m.pill.is_visible() && (inside(m.pill_rect) || m.pill_frames.iter().any(|f| inside(f.rect))) {
            Do::Pill(id)
        } else if m.bar.is_visible() && m.bar_frames.iter().any(|f| inside(f.rect)) {
            Do::Bar(id)
        } else {
            Do::Place(id, room(screen, zoom), at)
        };
        self.feed(Msg::Do(mon, Action::Settings(settings::Do::Desktop(action))), effects);
    }

    pub(super) fn desktop_drop(&self, msg: &Msg) -> Option<(MonitorId, Do)> {
        if !self.app.saved.drag_to_desktop || self.app.config.bar.locked {
            return None;
        }
        let Msg::Do(_, Action::Settings(action)) = msg else { return None };
        let id = match action {
            settings::Do::Sort { step: Sorted::Drop, bar: true, .. } => {
                self.app.sorting.as_ref().filter(|s| s.away)?.id
            }
            settings::Do::TileSort { step: Sorted::Drop, .. } => self.app.tile_sorting.as_ref().filter(|s| s.away)?.id,
            _ => return None,
        };
        let id = self.app.desktop_id(id)?;
        let [x, y] = float::pointer()?;
        if !pilune_platform::desks::stage::blank(POINT { x, y }) {
            return None;
        }
        let mon = self.cursor_monitor();
        let screen = &self.monitors.get(mon)?.screen;
        let zoom = self.app.desktop_zoom();
        let [x, y] = logical(screen, zoom, [x, y]);
        let [w, h] = self.app.saved.desktop.get(id).map_or(Size::Medium, |w| w.size).dimensions();
        Some((mon, Do::Drop(id, room(screen, zoom), [x - w / 2, y - h / 2])))
    }
}
