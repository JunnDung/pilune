//! Non-activating desktop widgets. Reuse the shell event queue and display inventory.
use super::*;
use pilune_core::{
    desktop::{Do, Landing, Size, Source},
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
            self.src.apps.widget_windows(self.desktop.iter().flat_map(|v| v.win.widget_windows()).collect());
            self.src.apps.own(&self.own_hwnds());
        }
    }

    pub(super) fn drag_desktop(&mut self, drag: Drag, effects: &mut Vec<Effect>) {
        let id = drag.id;
        if !drag.done && self.widget_drag.is_none() && !self.app.config.bar.locked
            && !self.app.saved.desktop_look.locked && !self.app.away
        {
            self.begin_widget(id, Source::Desktop, 0);
        }
        if drag.done {
            if self.widget_drag.is_none() { return; }
            self.end_widget();
        }
        let zoom = self.app.desktop_zoom();
        let source_scale = self.app.saved.desktop.get(id).and_then(|w| self.monitors.get(self.app.desktop_monitor(w)))
            .map(|m| m.screen.info.scale);
        let Some(v) = self.desktop.iter_mut().find(|v| v.id == id) else { return };
        if v.moving == drag.done { v.win.held(!drag.done); }
        v.moving = !drag.done;
        if drag.cancel || self.app.away || self.app.config.bar.locked || self.app.saved.desktop_look.locked {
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
        let corner = scaled_corner(drag.pointer, drag.at, source_scale.unwrap_or(screen.info.scale), screen.info.scale);
        let at = self.app.desktop_position(mon, id, room(screen, zoom), logical(screen, zoom, corner), snap);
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
        if escape_pressed() { return; }
        let action = if !self.app.saved.disable_widget_drag {
            let target = surface(m, &self.app, mon, [px, py], id)
                .map_or(Landing::Desktop(room(screen, zoom), at), |s| s.target);
            Do::Move(id, Source::Desktop, target)
        } else if m.pill.is_visible() && (inside(m.pill_rect) || m.pill_frames.iter().any(|f| inside(f.rect))) {
            Do::Pill(id)
        } else if m.bar.is_visible() && m.bar_frames.iter().any(|f| inside(f.rect)) {
            Do::Bar(id)
        } else {
            Do::Place(id, room(screen, zoom), at)
        };
        self.feed(Msg::Do(mon, Action::Settings(settings::Do::Desktop(action))), effects);
    }

    fn begin_widget(&mut self, id: WidgetId, from: Source, mon: MonitorId) {
        self.end_widget();
        let _ = escape_pressed(); // Forget a press from before the drag.
        self.app.desktop_hover = None;
        self.widget_drag = Some(Track { id, from, mon, last: None, preview: None, style: None });
        self.timer(TIMER_WIDGET_DRAG, Some(32));
    }

    fn end_widget(&mut self) {
        if let Some(mut drag) = self.widget_drag.take() {
            drag.pass_through(&self.monitors, false);
            self.timer(TIMER_WIDGET_DRAG, None);
        }
    }

    pub(super) fn cancel_widget_drag(&mut self, effects: &mut Vec<Effect>) {
        let Some(drag) = &self.widget_drag else { return };
        let (id, from, mon) = (drag.id, drag.from, drag.mon);
        self.end_widget();
        if from == Source::Desktop && let Some(v) = self.desktop.iter_mut().find(|v| v.id == id) {
            v.moving = false;
            v.win.held(false);
        }
        // SAFETY: Release only this UI thread's capture. Its normal lost-capture path clears the press.
        let _ = unsafe { ReleaseCapture() };
        effects.extend(self.app.on(now(), Msg::Do(mon, Action::Settings(settings::Do::Desktop(
            Do::Move(id, from, Landing::Cancel),
        )))));
    }

    pub(super) fn widget_step(&mut self, mon: MonitorId, action: settings::Do, at: Option<[i32; 2]>, fx: &mut Vec<Effect>) {
        use settings::Do as S;
        let (from, code, step) = match action {
            S::Sort { id, step, .. } => (Source::Bar, id, step),
            S::TileSort { id, step } => (Source::Pill, id, step),
            S::Desktop(Do::Gallery(id, step)) => (Source::Gallery, id, step),
            _ => return,
        };
        if step == Sorted::Start {
            if from != Source::Gallery { self.feed(Msg::Do(mon, Action::Settings(action)), fx); }
            let id = match from {
                Source::Bar => self.app.sorting.as_ref().map(|s| s.id)
                    .filter(|id| !matches!(*id, settings::PILL_ID | settings::STATUS_ID)),
                Source::Pill => self.app.tile_sorting.as_ref().map(|s| s.id),
                _ => widget::ALL.iter().chain(widget::PILL_ONLY.iter()).map(|w| w.id)
                    .chain(self.app.widgets.plugins.iter().map(|p| p.id)).find(|id| settings::code(id) == code),
            };
            if let Some(id) = id && !self.app.saved.disable_widget_drag && !self.app.config.bar.locked {
                self.begin_widget(id, from, mon);
            }
            return;
        }
        if let Some(drag) = &self.widget_drag && drag.from == from && settings::code(drag.id) == code
            && matches!(step, Sorted::Cancel | Sorted::Drop)
        {
            let id = drag.id;
            let destination = match at {
                Some(point) if step == Sorted::Drop && !escape_pressed() => {
                    // Look while the lifted tile still lets the pointer through. Once the drag ends it covers the wallpaper.
                    let outside = self.outside(from);
                    if let Some(drag) = &mut self.widget_drag { drag.pass_through(&self.monitors, outside); }
                    self.landing(id, from, point).map(|(m, hit)| (m, hit.target))
                }
                _ => Some((mon, Landing::Cancel)),
            };
            self.end_widget();
            if let Some((m, target)) = destination {
                self.feed(Msg::Do(m, Action::Settings(S::Desktop(Do::Move(id, from, target)))), fx);
                return;
            }
        }
        if from != Source::Gallery { self.feed(Msg::Do(mon, Action::Settings(action)), fx); }
    }

    fn landing(&self, id: WidgetId, from: Source, point: [i32; 2]) -> Option<(MonitorId, Hit)> {
        locate(&self.monitors, &self.app, id, from, point, self.outside(from), pilune_platform::desks::stage::blank)
    }

    fn outside(&self, source: Source) -> bool {
        match source {
            Source::Bar => self.app.sorting.as_ref().is_some_and(|s| s.away),
            Source::Pill => self.app.tile_sorting.as_ref().is_some_and(|s| s.away),
            Source::Gallery => true,
            Source::Desktop => false,
        }
    }

    pub(super) fn widget_tick(&mut self) {
        let Some(drag) = &self.widget_drag else { return };
        if escape_pressed() || self.app.away || self.app.config.bar.locked
            || (drag.from == Source::Desktop && self.app.saved.desktop_look.locked)
        {
            self.queue.push(Item::CancelWidgetDrag);
            return;
        }
        let Some(point) = float::pointer() else { return };
        let (id, from) = (drag.id, drag.from);
        let outside = self.outside(from);
        let drag = self.widget_drag.as_mut().unwrap();
        if drag.last == Some((point, outside)) { return; }
        drag.last = Some((point, outside));
        // The lifted tile covers the pointer during capture. Let the wallpaper probe see through it.
        drag.pass_through(&self.monitors, outside);
        let hit = self.landing(id, from, point);
        let mon = hit.as_ref().map_or_else(|| self.cursor_monitor(), |h| h.0);
        let Some(m) = self.monitors.get(mon) else { return };
        let info = &m.screen.info;
        let pos = [point[0] - info.rect.x, point[1] - info.rect.y].map(|v| v as f32 / info.scale);
        let hint = hit.map(|(_, h)| h);
        let label = match &hint {
            Some(h) if !self.app.accepts_widget(id, h.target) => {
                if matches!(h.target, Landing::Desktop(..)) && self.app.saved.desktop.contains_key(id) {
                    pilune_core::t!("Đã khoá vị trí", "Positions locked")
                } else {
                    pilune_core::t!("Không thể đặt tiện ích này ở đây", "This widget does not fit here")
                }
            }
            Some(h) => match h.target {
                Landing::Bar(..) => pilune_core::t!("Chuyển lên thanh", "Move to bar"),
                Landing::Pill(..) => pilune_core::t!("Chuyển vào pill", "Move to pill"),
                _ => pilune_core::t!("Đặt trên màn hình nền", "Put on desktop"),
            },
            None if outside && from == Source::Bar && id == "discord" => pilune_core::t!("Thả tay để cho nổi", "Release to let it float"),
            None if outside && from == Source::Bar => pilune_core::t!("Bỏ khỏi thanh", "Remove from bar"),
            None if outside && from == Source::Pill => pilune_core::t!("Bỏ khỏi pill", "Remove from pill"),
            None => {
                self.widget_drag.as_mut().unwrap().preview = None;
                return;
            }
        };
        let hint = hint.filter(|h| self.app.accepts_widget(id, h.target));
        let frames = frames::widget_hint(&self.cx(mon), pos, label, hint.map(|h| (h.rect, h.gap)));
        let preview = &mut self.widget_drag.as_mut().unwrap().preview;
        if preview.is_none() {
            let Ok(win) = Win::new(&self.ui, false, |_| {}) else { return };
            let mut style = None;
            passive_pill(&win, &mut style, true);
            if style.is_none() { return; }
            *preview = Some(win);
        }
        if let Some(win) = preview {
            win.origin(info.rect.x, info.rect.y, info.scale);
            win.set_slide(frames, 0);
            win.visible(true);
        }
    }
}

// Preserve the grabbed point within the widget across displays with different DPI.
fn scaled_corner(pointer: [i32; 2], corner: [i32; 2], source: f32, dest: f32) -> [i32; 2] {
    [0, 1].map(|i| pointer[i] - ((pointer[i] - corner[i]) as f32 * dest / source).round() as i32)
}

fn escape_pressed() -> bool {
    // SAFETY: Non-activating windows do not receive key messages. The low bit
    // also tells of a short press between two ticks.
    unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) != 0 }
}

pub(super) struct Track {
    id: WidgetId,
    from: Source,
    mon: MonitorId,
    last: Option<([i32; 2], bool)>,
    preview: Option<Win<Action>>,
    style: Option<i32>,
}

impl Track {
    fn pass_through(&mut self, monitors: &[Monitor], on: bool) {
        let Some(m) = monitors.get(self.mon) else { return };
        let win = match self.from {
            Source::Bar => &m.bar,
            Source::Pill => &m.pill,
            _ => return,
        };
        passive_pill(win, &mut self.style, on);
    }
}

struct Hit {
    target: Landing,
    rect: RectF,
    gap: Option<RectF>,
}

fn gap(r: RectF, after: bool, vertical: bool) -> RectF {
    if vertical {
        RectF { x: r.x, y: r.y + if after { r.h } else { 0. } - 1.5, w: r.w, h: 3. }
    } else {
        RectF { x: r.x + if after { r.w } else { 0. } - 1.5, y: r.y, w: 3., h: r.h }
    }
}

fn locate(
    monitors: &[Monitor], app: &App, id: WidgetId, from: Source, point: [i32; 2], outside: bool,
    blank: impl FnOnce(POINT) -> bool,
) -> Option<(MonitorId, Hit)> {
    if app.saved.disable_widget_drag || app.config.bar.locked || app.away { return None; }
    let [x, y] = point;
    let (mon, m) = monitors.iter().enumerate().find(|(_, m)| {
        let r = m.screen.info.rect;
        (r.x..r.x + r.w).contains(&x) && (r.y..r.y + r.h).contains(&y)
    })?;
    let screen = &m.screen;
    let info = &screen.info;
    let pos = [x - info.rect.x, y - info.rect.y].map(|v| v as f32 / info.scale);
    if let Some(hit) = surface(m, app, mon, pos, id) {
        return match (from, hit.target) {
            (Source::Bar, Landing::Bar(..)) | (Source::Pill, Landing::Pill(..)) => None,
            _ => Some((mon, hit)),
        };
    }
    if from == Source::Desktop || !outside || !blank(POINT { x, y }) {
        return None;
    }
    let zoom = app.desktop_zoom();
    let [x, y] = logical(screen, zoom, point);
    let [w, h] = app.saved.desktop.get(id).map_or(Size::Medium, |w| w.size).dimensions();
    let room = room(screen, zoom);
    let at = app.desktop_position(mon, id, room, [x - w / 2, y - h / 2], true);
    let [x, y] = on_screen(screen, zoom, at);
    let rect = RectF { x: x * zoom, y: y * zoom, w: w as f32 * zoom, h: h as f32 * zoom };
    Some((mon, Hit { target: Landing::Desktop(room, at), rect, gap: None }))
}

fn surface(m: &Monitor, app: &App, mon: MonitorId, [x, y]: [f32; 2], id: WidgetId) -> Option<Hit> {
    let inside = |r: RectF| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
    if m.pill.is_visible() && inside(m.pill_rect) {
        let home = matches!(app.open, Some(Open { monitor, place: Place::Panel(pilune_core::msg::Page::Home), .. }) if monitor == mon);
        let page = if home { app.page_index() } else { 0 };
        if home && let Some((slot, after, rect, vertical)) = m.pill.sort_gap(view::panel::TILES, settings::code(id), x, y) {
            return Some(Hit { target: Landing::Pill(page, Some((slot, after))), rect, gap: Some(gap(rect, after, vertical)) });
        }
        return Some(Hit { target: Landing::Pill(page, None), rect: m.pill_rect, gap: None });
    }
    if !m.bar.is_visible() || !m.bar_frames.iter().any(|f| inside(f.rect)) { return None; }
    let vertical = app.bar_edge(mon).vertical();
    let info = &m.screen.info;
    let length = if vertical { info.rect.h } else { info.rect.w } as f32 / info.scale;
    Some(bar_hit(&m.clusters, id, [x, y], vertical, length))
}

fn bar_hit(clusters: &[(Cluster, RectF)], id: WidgetId, [x, y]: [f32; 2], vertical: bool, length: f32) -> Hit {
    let along = if vertical { y } else { x };
    let axis = |r: RectF| if vertical { (r.y, r.h) } else { (r.x, r.w) };
    let distance = |r| {
        let (start, width) = axis(r);
        (start - along).max(along - start - width).max(0.)
    };
    if let Some(&(c, rect)) = clusters.iter().filter(|(c, _)| !matches!(c.id(), settings::PILL_ID | "wallpaper") && c.id() != id)
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1))).filter(|p| distance(p.1) < 24.)
    {
        let (start, width) = axis(rect);
        let after = along > start + width / 2.;
        return Hit { target: Landing::Bar(settings::code(c.id()), after), rect, gap: Some(gap(rect, after, vertical)) };
    }
    let zone = settings::Zone::ALL[((along / length * 4.) as usize).min(3)];
    let rect = RectF { x: x - 14., y: y - 14., w: 28., h: 28. };
    Hit { target: Landing::Bar(settings::zone_mark(zone), false), rect, gap: Some(gap(rect, false, vertical)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::{lang, sample};
    use pilune_ui::{layout, paint, sample_pic, save_png, node::{row, stack}};
    use pilune_core::color::Color;

    #[test]
    fn widget_gaps_on_private_desktop() {
        use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
        // SAFETY: Only this test thread uses the new non-interactive desktop.
        unsafe {
            let desk = CreateDesktopW(windows::core::w!("PiluneWidgetGap"), None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desk).unwrap();
        }
        let ui = Ui::new().unwrap();
        let mut app = sample::app(&|s| sample_pic(ui.ink(), s));
        app.config.pill.tiles = vec!["clock".into(), "weather".into(), "machine".into()];
        app.pill_page = 0;
        app.open = Some(Open { monitor: 0, place: Place::Panel(pilune_core::msg::Page::Home), held: true });
        let mut m = Monitor {
            corner_edges: Default::default(),
            screen: Screen { info: app.monitors[0].clone(), work: app.monitors[0].rect, handle: 0, adapter: (0, 0),
                device: String::new(), key: String::new() },
            bar: Win::new(&ui, false, |_| {}).unwrap(),
            pill: Win::new(&ui, false, |_| {}).unwrap(),
            clusters: vec![], pill_rect: RectF::default(), last_pill_page: 0, bar_tucked: false, pill_tucked: false,
            pill_open: true, interactive_style: None, bar_frames: vec![], pill_frames: vec![], lyric_room: LYRIC_W,
            fs_peek: EdgePeek::default(), wait_for_display: false,
        };
        assert_eq!(scaled_corner([-300, 500], [-400, 460], 1., 1.5), [-450, 440]);
        assert_eq!(scaled_corner([300, 500], [150, 440], 1.5, 1.), [200, 460]);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            app.config.bar.position = edge;
            for scale in [1., 1.5] {
                app.monitors[0].scale = scale;
                let cx = Cx::new(&app, 0, ui.ink());
                m.screen.info.scale = scale;
                m.screen.info.rect.x = -1920;
                m.screen.work = m.screen.info.rect;
                m.pill.origin(-1920, 0, scale);
                m.bar.origin(-1920, 0, scale);
                m.pill_frames = frames::pill(&cx, cx.screen_w());
                m.pill_rect = m.pill_frames[0].rect;
                m.pill.set_slide(m.pill_frames.clone(), 0);
                m.pill.visible(true);
                let r = m.pill.rect_of(Key::at("tile", "clock")).unwrap();
                let hit = m.pill.sort_gap(view::panel::TILES, settings::code("music"), r.x + 2., r.y + 2.).unwrap();
                assert_eq!((hit.0, hit.1), (settings::code("clock"), false));
                (m.bar_frames, m.clusters) = frames::bar(&cx, cx.screen_w());
                m.bar.set_slide(m.bar_frames.clone(), 0);
                m.bar.visible(true);
                let clusters = &m.clusters;
                let physical = |x: f32, y: f32| [-1920 + (x * scale).round() as i32, (y * scale).round() as i32];
                let tile = physical(r.x + 3., r.y + 3.);
                let status = clusters.iter().find(|(c, _)| *c == Cluster::Status).unwrap().1;
                let bar = physical(status.x + status.w * 0.25, status.y + status.h * 0.25);
                let wallpaper = [-1560, 575];
                let route = |app: &App, from, at, blank| {
                    locate(std::slice::from_ref(&m), app, "timer", from, at, true, |_| blank).map(|(_, h)| h.target)
                };
                for from in [Source::Bar, Source::Pill, Source::Desktop, Source::Gallery] {
                    if from != Source::Bar {
                        assert_eq!(route(&app, from, bar, false), Some(Landing::Bar(settings::code("status"), false)));
                    }
                    if from != Source::Pill {
                        assert_eq!(route(&app, from, tile, false), Some(Landing::Pill(0, Some((settings::code("clock"), false)))));
                    }
                    if from != Source::Desktop {
                        assert!(matches!(route(&app, from, wallpaper, true), Some(Landing::Desktop(..))));
                        assert!(route(&app, from, wallpaper, false).is_none());
                    }
                }
                let vertical = edge.vertical();
                let length = if vertical { cx.screen_h() } else { cx.screen_w() };
                for (c, r) in clusters {
                    if matches!(c.id(), settings::PILL_ID | "wallpaper") { continue; }
                    for after in [false, true] {
                        let f = if after { 0.75 } else { 0.25 };
                        let hit = bar_hit(clusters, "music", [r.x + r.w * f, r.y + r.h * f], vertical, length);
                        assert_eq!(hit.target, Landing::Bar(settings::code(c.id()), after), "{edge:?} {scale} {c:?}");
                    }
                }
                app.saved.disable_widget_drag = true;
                assert!(route(&app, Source::Bar, tile, false).is_none());
                app.saved.disable_widget_drag = false;
                app.config.bar.locked = true;
                assert!(route(&app, Source::Pill, bar, false).is_none());
                app.config.bar.locked = false;
                for (i, z) in settings::Zone::ALL.into_iter().enumerate() {
                    let t = length * (i as f32 + 0.5) / 4.;
                    assert_eq!(bar_hit(&[], "clock", [t, t], vertical, length).target, Landing::Bar(settings::zone_mark(z), false));
                }
            }
        }
    }

    #[test]
    fn widget_landing_pictures() {
        let Some(dir) = std::env::var_os("PILUNE_OUT").map(std::path::PathBuf::from) else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let ink = pilune_ui::Ink::new().unwrap();
        let mut app = sample::app(&|s| sample_pic(&ink, s));
        for language in ["vi", "en", "de"] {
            // Other tests search in Vietnamese concurrently. Never change the process language here.
            let index = lang::all().position(|l| l.0 == language).unwrap() as u8;
            let translated = |vi, en| if index == 0 { vi } else { lang::contextual(index, en, en) };
            for light in [true, false] {
                app.themes[0].surface.light = light;
                let bg = Color::rgb(if light { 0xd8e1ea } else { 0x212937 });
                let cx = Cx::new(&app, 0, &ink);
                let mut layers = vec![row([]).size(460., 400.).bg(bg)];
                let mut sample = |id, rect: RectF| {
                    let n = view::cluster(&cx, Cluster::of(id));
                    layers.push(row([row([n]).size(rect.w, rect.h).center().radius((rect.h * 0.32).min(20.)).bg(Color::rgb(0x323641))])
                        .pad(rect.x, rect.y, 0., 0.));
                };
                sample("clock", RectF { x: 42., y: 298., w: 128., h: 42. });
                sample("timer", RectF { x: 266., y: 282., w: 154., h: 90. });
                for (i, (r, label)) in [
                    (RectF { x: 58., y: 24., w: 344., h: 164. }, translated("Đặt trên màn hình nền", "Put on desktop")),
                    (RectF { x: 42., y: 298., w: 128., h: 42. }, translated("Chuyển lên thanh", "Move to bar")),
                    (RectF { x: 266., y: 282., w: 154., h: 90. }, translated("Chuyển vào pill", "Move to pill")),
                ].into_iter().enumerate() {
                    let at = [r.x + r.w / 2., if i == 0 { 106. } else { 290. }];
                    let gap = (i > 0).then(|| gap(r, i == 1, false));
                    for f in frames::widget_hint(&cx, at, label, Some((r, gap))) {
                        layers.push(row([f.content]).pad(f.rect.x, f.rect.y, 0., 0.));
                    }
                }
                let n = stack(layers).size(460., 400.);
                let layout = layout(&ink, &n, 460., 400.);
                let theme = if light { "light" } else { "dark" };
                save_png(&paint(&ink, &n, &layout, 1.5), &dir.join(format!("drag-{language}-{theme}.png"))).unwrap();
            }
        }
    }
}
