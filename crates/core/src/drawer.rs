//! App drawer: dock a normal app window over an extra pill page and hide it when the page is away.

use std::collections::{HashMap, HashSet};

use crate::app::{App, Open};
use crate::config::{MAX_PAGES, PillPage};
use crate::data::{AppWindow, MonitorId, Pic, Rect, WindowId};
pub use crate::msg::DrawerRefuse;
use crate::msg::{Action, Effect, Event, Place, Page};

const LAUNCH_DOCK_MS: crate::data::Ms = 15_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Docked {
    pub window: WindowId,
    /// Minimum size in logical pixels at the monitor's scale factor.
    pub min_w: i32,
    /// Minimum size in logical pixels at the monitor's scale factor.
    pub min_h: i32,
    /// Last placement width asked in logical pixels (from body rect).
    place_ask_w: i32,
    place_ask_h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Hidden,
    Placed { monitor: MonitorId, rect: Rect },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drag {
    pub window: WindowId,
    pub app_id: String,
    over_pill: bool,
    over_panel: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    docked: HashMap<String, Docked>,
    by_window: HashMap<WindowId, String>,
    drag: Option<Drag>,
    /// Title-bar drag of an already docked window; placement is paused until drop.
    dock_drag: Option<WindowId>,
    body_rect: Option<(MonitorId, Rect)>,
    last: HashMap<WindowId, Shown>,
    pub pointer_on_app: bool,
    /// Foreground is the docked window or another window of the same process.
    pub foreground_inside: bool,
    pub pending: Option<String>,
    /// After [`Action::DrawerOpenApp`], dock the first new window of this app id before the deadline.
    waiting_launch: Option<(String, crate::data::Ms)>,
    /// App page added for an in-flight dock; removed again on [`Event::DrawerRefused`].
    pending_new_pages: HashSet<WindowId>,
    /// Windows that must be placed again even when the rect did not change.
    force_place: Vec<WindowId>,
    /// App id carried in settings Arrange drag onto page strip.
    app_page_drag: Option<String>,
    /// The carried app is over the page strip or the preview.
    app_page_near: bool,
    /// Name and icon kept while the only window is docked (hidden from enumeration).
    display: HashMap<String, (String, Option<Pic>)>,
    pending_at: Option<crate::data::Ms>,
    /// In-app fullscreen on a docked window: skip place/hide until it ends.
    fullscreen: HashSet<WindowId>,
}

impl State {
    pub fn skip_windows(&self) -> HashSet<WindowId> {
        self.docked.values().map(|d| d.window).collect()
    }

    pub(crate) fn drag_keep(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.over_pill || d.over_panel)
    }

    /// External drag onto the pill (not an already docked window).
    pub fn external_drag(&self) -> Option<&Drag> {
        self.drag
            .as_ref()
            .filter(|d| !self.by_window.contains_key(&d.window))
    }

    /// Docked windows with their app ids. They are missing from the app list.
    pub fn docked_ids(&self) -> impl Iterator<Item = (WindowId, &String)> {
        self.by_window.iter().map(|(w, id)| (*w, id))
    }

    pub fn docked_for(&self, app_id: &str) -> Option<&Docked> {
        self.docked.get(app_id)
    }

    pub(crate) fn docked_app_ids(&self) -> impl Iterator<Item = &String> {
        self.docked.keys()
    }

    pub fn placed_body(&self) -> Option<(MonitorId, Rect)> {
        self.body_rect
    }

    fn clear_window(&mut self, window: WindowId) {
        self.pending_new_pages.remove(&window);
        self.by_window.remove(&window);
        self.last.remove(&window);
    }

    fn reset_focus_flags(&mut self) {
        self.pointer_on_app = false;
        self.foreground_inside = false;
    }
}

impl App {
    pub fn drawer_skip_windows(&self) -> HashSet<WindowId> {
        self.drawer.skip_windows()
    }

    pub(crate) fn drawer_docked_app_ids(&self) -> impl Iterator<Item = &String> {
        self.drawer.docked_app_ids()
    }

    /// Open windows of the app on the current app page, excluding hidden docked ones.
    pub fn drawer_open_windows(&self) -> Vec<AppWindow> {
        let Some(app_id) = self.extra_page().and_then(|p| p.app()) else {
            return Vec::new();
        };
        let skip = self.drawer.skip_windows();
        self.state
            .raw_apps
            .iter()
            .find(|a| a.id == app_id)
            .map(|a| a.windows.iter().filter(|w| !skip.contains(&w.id)).cloned().collect())
            .unwrap_or_default()
    }

    pub fn drawer_active_app(&self) -> Option<&str> {
        if self.away || self.pill_hidden() || !self.panel_open() {
            return None;
        }
        if !matches!(self.open, Some(Open { place: Place::Panel(Page::Home), .. })) {
            return None;
        }
        let app_id = self.extra_page()?.app()?;
        self.drawer.docked.contains_key(app_id).then_some(app_id)
    }

    fn drawer_app_name(&self, app_id: &str) -> String {
        self.drawer
            .display
            .get(app_id)
            .map(|(n, _)| n.clone())
            .or_else(|| {
                self.apps
                    .iter()
                    .find(|a| a.id == app_id)
                    .map(|a| a.name.clone())
            })
            .unwrap_or_else(|| app_id.to_string())
    }

    fn drawer_remember_display(&mut self, app_id: &str) {
        if let Some(e) = self.apps.iter().find(|a| a.id == app_id) {
            self.drawer
                .display
                .insert(app_id.to_string(), (e.name.clone(), e.icon.clone()));
        } else if let Some(p) = self.config.pill.pages.iter().find(|p| p.app() == Some(app_id)) {
            self.drawer.display.insert(app_id.to_string(), (p.name.clone(), None));
        }
    }

    fn drawer_clear_pending(&mut self) {
        self.drawer.pending = None;
        self.drawer.pending_at = None;
    }

    pub(crate) fn drawer_ensure_page(&mut self, app_id: &str, fx: &mut Vec<Effect>) -> Result<usize, DrawerRefuse> {
        if app_id.is_empty() {
            return Err(DrawerRefuse::MaxPages);
        }
        let page_id = format!("app:{app_id}");
        if let Some(i) = self.config.pill.pages.iter().position(|p| p.id == page_id) {
            return Ok(i + 1);
        }
        if self.config.pill.pages.len() + 1 >= MAX_PAGES {
            self.drawer.pending = Some(crate::t!(
                "Đã đủ số trang, hãy xoá bớt một trang",
                "No page left. Delete one first"
            ).to_string());
            self.drawer.pending_at = Some(self.now.saturating_add(5_000));
            return Err(DrawerRefuse::MaxPages);
        }
        self.config.pill.pages.push(PillPage {
            id: page_id,
            name: self.drawer_app_name(app_id),
            ..Default::default()
        });
        self.save_pages(None, fx);
        Ok(self.config.pill.pages.len())
    }

    pub(crate) fn drawer_add_app_page(&mut self, app_id: &str, fx: &mut Vec<Effect>) {
        if self.drawer_ensure_page(app_id, fx).is_ok() {
            let page = self.config.pill.pages.iter().position(|p| p.app() == Some(app_id)).map_or(0, |i| i + 1);
            self.select_page(page);
        }
    }

    pub(crate) fn drawer_release_page(&mut self, app_id: &str, fx: &mut Vec<Effect>) {
        if self.drawer.waiting_launch.as_ref().is_some_and(|(id, _)| id == app_id) {
            self.drawer.waiting_launch = None;
        }
        if let Some(d) = self.drawer.docked.remove(app_id) {
            self.drawer.clear_window(d.window);
            fx.push(Effect::DrawerRelease { window: d.window, at_cursor: false });
            self.rebuild_apps();
        }
    }

    fn drawer_release_window(&mut self, window: WindowId, at_cursor: bool, fx: &mut Vec<Effect>) {
        if let Some(app_id) = self.drawer.by_window.remove(&window) {
            self.drawer.docked.remove(&app_id);
        }
        self.drawer.clear_window(window);
        self.drawer.dock_drag = self.drawer.dock_drag.filter(|&w| w != window);
        self.drawer.reset_focus_flags();
        fx.push(Effect::DrawerRelease { window, at_cursor });
        self.rebuild_apps();
    }

    pub(crate) fn drawer_release_all(&mut self, fx: &mut Vec<Effect>) {
        if self.drawer.docked.is_empty() && self.drawer.by_window.is_empty() {
            return;
        }
        self.drawer.docked.clear();
        self.drawer.by_window.clear();
        self.drawer.pending_new_pages.clear();
        self.drawer.last.clear();
        self.drawer.dock_drag = None;
        fx.push(Effect::DrawerReleaseAll);
        self.rebuild_apps();
    }

    pub(crate) fn drawer_sync(&mut self, fx: &mut Vec<Effect>, force_place: &[WindowId]) {
        if self.drawer.docked.is_empty() { return; }
        let active = self.drawer_active_app().map(str::to_string);
        let body = self.drawer.body_rect;
        let dock_drag = self.drawer.dock_drag;
        let force: HashSet<_> = force_place.iter().copied().collect();
        let windows: Vec<(String, WindowId)> =
            self.drawer.docked.iter().map(|(id, d)| (id.clone(), d.window)).collect();
        for (app_id, window) in windows {
            if dock_drag == Some(window) || self.drawer.fullscreen.contains(&window) {
                continue;
            }
            let prev = self.drawer.last.get(&window).copied();
            if active.as_deref() == Some(app_id.as_str()) {
                let Some((mon, rect)) = body else { continue };
                let shown = Shown::Placed { monitor: mon, rect };
                if force.contains(&window) || prev != Some(shown) {
                    let scale = self
                        .monitors
                        .get(mon)
                        .map(|m| m.scale)
                        .filter(|s| *s > 0.0 && s.is_finite())
                        .unwrap_or(1.0);
                    if let Some(d) = self.drawer.docked.get_mut(&app_id) {
                        d.place_ask_w = (rect.w as f32 / scale).round() as i32;
                        d.place_ask_h = (rect.h as f32 / scale).round() as i32;
                    }
                    self.drawer.last.insert(window, shown);
                    fx.push(Effect::DrawerPlace { window, monitor: mon, rect });
                }
            } else if prev != Some(Shown::Hidden) {
                self.drawer.last.insert(window, Shown::Hidden);
                self.drawer.reset_focus_flags();
                fx.push(Effect::DrawerHide(window));
            }
        }
    }

    pub(crate) fn drawer_on_set_open(&mut self, before: &Option<Open>) {
        let home_panel = |o: &Open| matches!(o.place, Place::Panel(Page::Home));
        let any_panel = |o: &Open| matches!(o.place, Place::Panel(_));
        if before.as_ref().is_some_and(home_panel) && !self.open.as_ref().is_some_and(home_panel) {
            self.drawer.body_rect = None;
        }
        if before.as_ref().is_some_and(any_panel) && !self.open.as_ref().is_some_and(any_panel) {
            self.drawer.reset_focus_flags();
        }
    }

    pub(crate) fn drawer_on_select_page(&mut self) {
        self.drawer.body_rect = None;
    }

    pub(crate) fn drawer_config_pages(&mut self, before: &[PillPage], fx: &mut Vec<Effect>) {
        for p in before {
            if let Some(app_id) = p.app() {
                let still = self.config.pill.pages.iter().any(|x| x.app() == Some(app_id));
                if !still {
                    self.drawer_release_page(app_id, fx);
                }
            }
        }
    }

    fn drawer_remove_app_page(&mut self, app_id: &str, fx: &mut Vec<Effect>) {
        let page_id = format!("app:{app_id}");
        if let Some(i) = self.config.pill.pages.iter().position(|p| p.id == page_id) {
            self.config.pill.pages.remove(i);
            if self.page_index() == i + 1 {
                self.select_page(i);
            } else if self.page_index() > i + 1 {
                self.select_page(self.page_index() - 1);
            }
            self.save_pages(Some(i), fx);
        }
    }

    fn drawer_dock_window(&mut self, app_id: String, window: WindowId, fx: &mut Vec<Effect>) {
        self.drawer_remember_display(&app_id);
        if let Some(old) = self.drawer.docked.remove(&app_id) {
            self.drawer.clear_window(old.window);
            fx.push(Effect::DrawerRelease { window: old.window, at_cursor: false });
        }
        self.drawer.docked.insert(
            app_id.clone(),
            Docked {
                window,
                min_w: 0,
                min_h: 0,
                place_ask_w: 0,
                place_ask_h: 0,
            },
        );
        self.drawer.by_window.insert(window, app_id);
        self.drawer.last.remove(&window);
        fx.push(Effect::DrawerDock(window));
        self.rebuild_apps();
    }

    pub(crate) fn drawer_after_apps(&mut self, fx: &mut Vec<Effect>) {
        let Some((app_id, deadline)) = self.drawer.waiting_launch.clone() else {
            return;
        };
        if self.now > deadline {
            self.drawer.waiting_launch = None;
            return;
        }
        if self.drawer.docked.contains_key(&app_id) {
            self.drawer.waiting_launch = None;
            return;
        }
        let skip = self.drawer.skip_windows();
        let Some(win) = self
            .state
            .raw_apps
            .iter()
            .find(|a| a.id == app_id)
            .and_then(|a| a.windows.iter().find(|w| !skip.contains(&w.id)).map(|w| w.id))
        else {
            return;
        };
        self.drawer.waiting_launch = None;
        self.drawer_dock_window(app_id, win, fx);
    }

    pub(crate) fn drawer_on_event(&mut self, ev: Event, fx: &mut Vec<Effect>) {
        match ev {
            Event::DrawerMoveBegin { .. } | Event::DrawerMoveEnd => {}
            Event::DrawerDockedFullscreen { window, on } => {
                if on {
                    self.drawer.fullscreen.insert(window);
                } else {
                    self.drawer.fullscreen.remove(&window);
                    self.drawer.force_place.push(window);
                }
            }
            Event::DrawerMoveStart { window, app_id } => {
                if self.drawer.by_window.contains_key(&window) {
                    self.drawer.dock_drag = Some(window);
                }
                self.drawer.drag = Some(Drag {
                    window,
                    app_id,
                    over_pill: false,
                    over_panel: false,
                });
            }
            Event::DrawerOverPill(mon) => {
                if let Some(d) = &mut self.drawer.drag {
                    d.over_pill = true;
                }
                let home = Some(Open {
                    monitor: mon,
                    place: Place::Panel(Page::Home),
                    held: false,
                });
                if !self.panel_open()
                    || !matches!(self.open, Some(Open { place: Place::Panel(Page::Home), .. }))
                    || self.open.as_ref().is_some_and(|o| o.monitor != mon)
                {
                    self.set_open(home, fx);
                }
                self.keep_panel(true);
            }
            Event::DrawerOverPanel(over) => {
                if let Some(d) = &mut self.drawer.drag {
                    d.over_panel = over;
                }
                if over {
                    self.keep_panel(true);
                }
            }
            Event::DrawerLeftPill => {
                if let Some(d) = &mut self.drawer.drag {
                    d.over_pill = false;
                }
                if !self.drawer.drag_keep() {
                    self.keep_panel(false);
                }
            }
            Event::DrawerForeground { inside } => {
                let was_inside = self.drawer.foreground_inside;
                if inside {
                    self.drawer.foreground_inside = true;
                    if let Some(open) = &mut self.open {
                        open.held = true;
                    }
                    self.state.hover_close = None;
                } else {
                    let shown = self.drawer_active_app().is_some()
                        && self.drawer.docked.values().any(|d| self.drawer.last.get(&d.window) != Some(&Shown::Hidden));
                    if was_inside && shown {
                        self.drawer.reset_focus_flags();
                        self.set_open(None, fx);
                    } else {
                        self.drawer.foreground_inside = false;
                    }
                }
            }
            Event::DrawerDropped { window, in_panel } => {
                let docked_app = self.drawer.by_window.get(&window).cloned();
                if docked_app.is_some() {
                    self.drawer.dock_drag = None;
                    self.drawer.drag = None;
                    self.keep_panel(false);
                    if in_panel {
                        self.drawer.force_place.push(window);
                    } else {
                        self.drawer_release_window(window, true, fx);
                    }
                    return;
                }
                let Some(drag) = self.drawer.drag.take() else { return };
                self.drawer.dock_drag = None;
                if drag.window != window {
                    return;
                }
                if !in_panel {
                    self.set_open(None, fx);
                    return;
                }
                let had_page = self.config.pill.pages.iter().any(|p| p.app() == Some(drag.app_id.as_str()));
                match self.drawer_ensure_page(&drag.app_id, fx) {
                    Ok(page) => {
                        self.select_page(page);
                        self.drawer_clear_pending();
                        if !had_page {
                            self.drawer.pending_new_pages.insert(window);
                        }
                        self.drawer_dock_window(drag.app_id, window, fx);
                        self.drawer.drag = None;
                    }
                    Err(DrawerRefuse::MaxPages) => {}
                    Err(_) => {}
                }
            }
            Event::DrawerPlaced { window, min_w, min_h } => {
                self.drawer.pending_new_pages.remove(&window);
                if let Some(app_id) = self.drawer.by_window.get(&window).cloned()
                    && let Some(d) = self.drawer.docked.get_mut(&app_id)
                {
                    // Larger than asked is the app's own minimum. Two pixels allow for rounding between scales.
                    if min_w > d.place_ask_w + 2 {
                        d.min_w = min_w;
                    }
                    if min_h > d.place_ask_h + 2 {
                        d.min_h = min_h;
                    }
                }
            }
            Event::DrawerRefused { window, reason } => {
                // Placement may already have unminimized or moved the window.
                fx.push(Effect::DrawerRelease { window, at_cursor: false });
                if let Some(app_id) = self.drawer.by_window.remove(&window) {
                    self.drawer.docked.remove(&app_id);
                    if self.drawer.pending_new_pages.contains(&window) {
                        self.drawer_remove_app_page(&app_id, fx);
                    }
                }
                self.drawer.clear_window(window);
                self.drawer.dock_drag = None;
                self.drawer.drag = None;
                self.drawer.pending = Some(drawer_refuse_text(reason));
                self.drawer.pending_at = Some(self.now.saturating_add(5_000));
                self.rebuild_apps();
            }
            Event::DrawerClosed(window) => {
                if self.drawer.drag.as_ref().is_some_and(|d| d.window == window) {
                    self.drawer.drag = None;
                    self.drawer.dock_drag = None;
                }
                if let Some(app_id) = self.drawer.by_window.remove(&window) {
                    self.drawer.docked.remove(&app_id);
                }
                self.drawer.clear_window(window);
                self.drawer.dock_drag = self.drawer.dock_drag.filter(|&w| w != window);
                self.drawer.reset_focus_flags();
                self.rebuild_apps();
            }
            _ => unreachable!("drawer_on_event only for drawer events"),
        }
    }

    pub(crate) fn drawer_on_action(&mut self, mon: MonitorId, action: Action, fx: &mut Vec<Effect>) {
        if !matches!(action, Action::DrawerAppHover(_) | Action::DrawerBody(_, _)) {
            self.drawer_clear_pending();
        }
        match action {
            Action::DrawerBody(m, rect) => {
                if matches!(self.open, Some(Open { place: Place::Panel(Page::Home), .. })) {
                    self.drawer.body_rect = Some((m, rect));
                }
            }
            Action::DrawerAppHover(on) => {
                self.drawer.pointer_on_app = on;
                if on {
                    self.state.hover_close = None;
                } else if self.tile_sorting.is_none()
                    && self.state.pill_hovered.is_none()
                    && !self.drawer.drag_keep()
                    && matches!(
                        self.open,
                        Some(Open {
                            monitor: m,
                            place: Place::Panel(_),
                            held: false,
                        }) if m == mon
                    )
                {
                    self.state.hover_close = Some(self.now.saturating_add(500));
                }
            }
            Action::DrawerReturn => {
                if let Some(app_id) = self.drawer_active_app() {
                    let app_id = app_id.to_string();
                    self.drawer_release_page(&app_id, fx);
                }
            }
            Action::DrawerPickWindow(window) => {
                let Some(app_id) = self.extra_page().and_then(|p| p.app()).map(str::to_string) else {
                    return;
                };
                self.drawer_dock_window(app_id, window, fx);
            }
            Action::DrawerOpenApp => {
                let Some(app_id) = self.extra_page().and_then(|p| p.app()).map(str::to_string) else {
                    return;
                };
                self.drawer.waiting_launch = Some((app_id.clone(), self.now.saturating_add(LAUNCH_DOCK_MS)));
                fx.push(Effect::Launch(app_id));
            }
            Action::DrawerRestack => {
                if let Some(app_id) = self.drawer_active_app()
                    && let Some(d) = self.drawer.docked.get(app_id)
                {
                    self.drawer.force_place.push(d.window);
                }
            }
            _ => {}
        }
        let _ = mon;
    }

    pub(crate) fn drawer_blocks_focus_dismiss(&self) -> bool {
        self.drawer.foreground_inside
    }

    pub(crate) fn sort_app_page(&mut self, carried: u64, step: crate::msg::Sorted, fx: &mut Vec<Effect>) {
        use crate::msg::Sorted;
        use crate::settings::code;
        if step == Sorted::Start {
            self.drawer.app_page_near = false;
            self.drawer.app_page_drag = self
                .apps
                .iter()
                .find(|a| code(&a.id) == carried)
                .map(|a| a.id.clone());
            return;
        }
        let Some(app_id) = self.drawer.app_page_drag.clone() else { return };
        match step {
            // Another app in the list is not a place to drop on.
            Sorted::Near(slot, _) => self.drawer.app_page_near = !self.apps.iter().any(|a| code(&a.id) == slot),
            Sorted::Away => self.drawer.app_page_near = false,
            Sorted::Drop | Sorted::Cancel => {
                let near = std::mem::take(&mut self.drawer.app_page_near);
                self.drawer.app_page_drag = None;
                if near && step == Sorted::Drop {
                    self.drawer_add_app_page(&app_id, fx);
                }
            }
            Sorted::Start | Sorted::Over(_) => {}
        }
    }

    pub(crate) fn drawer_end_of_turn(&mut self, fx: &mut Vec<Effect>) {
        if self.drawer.drag_keep() {
            self.keep_panel(true);
        }
        if self.drawer.pending.is_some()
            && self.drawer.pending_at.is_some_and(|at| self.now >= at)
        {
            self.drawer_clear_pending();
        }
        let force = std::mem::take(&mut self.drawer.force_place);
        self.drawer_sync(fx, &force);
    }

    pub(crate) fn drawer_entry_for(&self, app_id: &str) -> Option<(String, Option<Pic>)> {
        self.drawer.display.get(app_id).cloned()
    }
}

fn drawer_refuse_text(reason: DrawerRefuse) -> String {
    match reason {
        DrawerRefuse::Unsupported => crate::t!("Không thể cất cửa sổ này", "This window cannot be kept in the pill").into(),
        DrawerRefuse::Recovery => crate::t!(
            "Không lưu được vị trí cửa sổ. Hãy kiểm tra quyền ghi.",
            "Could not save the window position. Check write access."
        ).to_string(),
        DrawerRefuse::Administrator => crate::t!(
            "Ứng dụng chạy quyền quản trị, Pilune không đưa vào pill được",
            "This app runs as administrator, Pilune cannot move it"
        )
        .to_string(),
        DrawerRefuse::NotResizable => crate::t!(
            "Cửa sổ này không đổi cỡ được",
            "This window cannot be resized"
        )
        .to_string(),
        DrawerRefuse::Gone => crate::t!("Cửa sổ đã đóng", "The window has closed").to_string(),
        DrawerRefuse::MaxPages => crate::t!(
            "Đã đủ số trang, hãy xoá bớt một trang",
            "No page left. Delete one first"
        )
        .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Edit};
    use crate::data::{AppEntry, AppWindow, Saved};
    use crate::msg::{Msg, Page};
    use crate::settings::{code, Do};

    const WIN: WindowId = 42;
    const WIN2: WindowId = 43;
    const APP: &str = "browser.exe";

    fn app() -> App {
        let mut app = App::new(Config::default(), Saved::default());
        app.config.pill.pages.clear();
        app.state.raw_apps = vec![AppEntry {
            id: APP.into(),
            name: "Browser".into(),
            icon: None,
            windows: vec![AppWindow {
                id: WIN,
                title: "Tab".into(),
                monitor: 0,
                minimized: false,
                active: true,
                attention: false,
                used: 1,
            }],
        }];
        app.rebuild_apps();
        app
    }

    fn open_home(app: &mut App) {
        let _ = app.on(0, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
    }

    fn body(app: &mut App) -> Vec<Effect> {
        app.on(
            1,
            Msg::Do(0, Action::DrawerBody(0, Rect { x: 10, y: 20, w: 438, h: 400 })),
        )
    }

    fn drop_on_pill(app: &mut App) -> Vec<Effect> {
        app.on(2, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        app.on(3, Msg::Event(Event::DrawerOverPill(0)));
        app.on(4, Msg::Event(Event::DrawerDropped { window: WIN, in_panel: true }))
    }

    fn has_dock(fx: &[Effect], win: WindowId) -> bool {
        fx.iter().any(|e| matches!(e, Effect::DrawerDock(w) if *w == win))
    }

    fn has_place(fx: &[Effect]) -> bool {
        fx.iter().any(|e| matches!(e, Effect::DrawerPlace { window, .. } if *window == WIN))
    }

    fn has_hide(fx: &[Effect]) -> bool {
        fx.iter().any(|e| matches!(e, Effect::DrawerHide(w) if *w == WIN))
    }

    fn has_release(fx: &[Effect], win: WindowId) -> bool {
        fx.iter().any(|e| matches!(e, Effect::DrawerRelease { window: w, .. } if *w == win))
    }

    #[test]
    fn drop_adds_app_page_and_docks() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        let fx = drop_on_pill(&mut app);
        assert!(has_dock(&fx, WIN));
        assert_eq!(app.config.pill.pages.len(), 1);
        assert_eq!(app.config.pill.pages[0].id, format!("app:{APP}"));
        assert!(app.drawer.docked.contains_key(APP));
        if let Some(d) = app.drawer.docked.get_mut(APP) {
            d.place_ask_w = 438;
        }
        let fx2 = app.on(5, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 516, min_h: 460 }));
        assert_eq!(app.drawer.docked[APP].min_w, 516);
        assert!(!fx2.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })), "placed must not re-place");
    }

    #[test]
    fn same_app_reuses_its_page() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.state.raw_apps[0].windows.push(AppWindow {
            id: WIN2,
            title: "Other".into(),
            monitor: 0,
            minimized: false,
            active: false,
            attention: false,
            used: 2,
        });
        app.rebuild_apps();
        let pages = app.config.pill.pages.len();
        let _ = app.on(10, Msg::Event(Event::DrawerMoveStart { window: WIN2, app_id: APP.into() }));
        let _ = app.on(11, Msg::Event(Event::DrawerOverPill(0)));
        let fx = app.on(12, Msg::Event(Event::DrawerDropped { window: WIN2, in_panel: true }));
        assert_eq!(app.config.pill.pages.len(), pages);
        assert!(has_dock(&fx, WIN2));
        assert!(has_release(&fx, WIN));
        assert_eq!(app.drawer.docked[APP].window, WIN2);
    }

    #[test]
    fn max_pages_refuses_drop() {
        let mut app = app();
        app.config.pill.pages = (0..MAX_PAGES - 1)
            .map(|i| PillPage {
                id: format!("app:other{i}"),
                ..Default::default()
            })
            .collect();
        open_home(&mut app);
        let fx = drop_on_pill(&mut app);
        assert!(app.drawer.pending.is_some());
        assert!(!app.drawer.docked.contains_key(APP));
        assert!(!has_dock(&fx, WIN));
    }

    #[test]
    fn page_switch_and_panel_close_hide() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        body(&mut app);
        let fx = app.on(20, Msg::Do(0, Action::Settings(Do::PillPage(0))));
        assert!(has_hide(&fx), "switching away from app page hides");
        open_home(&mut app);
        app.select_page(1);
        body(&mut app);
        let fx = app.on(30, Msg::Do(0, Action::Dismiss));
        assert!(has_hide(&fx), "closing panel hides");
    }

    #[test]
    fn reopen_places() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        let _ = app.on(20, Msg::Do(0, Action::Dismiss));
        open_home(&mut app);
        app.select_page(1);
        let fx = body(&mut app);
        assert!(has_place(&fx));
    }

    #[test]
    fn drag_out_releases() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        app.on(11, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        let fx = app.on(12, Msg::Event(Event::DrawerDropped { window: WIN, in_panel: false }));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::DrawerRelease { window: w, at_cursor: true } if *w == WIN
        )));
        assert!(!app.drawer.docked.contains_key(APP));
    }

    #[test]
    fn deleting_a_page_cancels_a_pending_launch() {
        let mut app = app();
        let apps = std::mem::take(&mut app.state.raw_apps);
        app.drawer_add_app_page(APP, &mut Vec::new());
        open_home(&mut app);
        app.select_page(1);
        assert!(app.on(5, Msg::Do(0, Action::DrawerOpenApp)).contains(&Effect::Launch(APP.into())));
        app.on(6, Msg::Do(0, Action::Settings(Do::DeletePage(false))));
        assert!(app.config.pill.pages.is_empty());
        let fx = app.on(7, Msg::Event(Event::Apps(apps)));
        assert!(!has_dock(&fx, WIN));
    }

    #[test]
    fn a_late_refusal_cannot_delete_another_windows_page() {
        let mut app = app();
        open_home(&mut app);
        drop_on_pill(&mut app);
        app.on(5, Msg::Event(Event::DrawerMoveStart { window: WIN2, app_id: "editor.exe".into() }));
        app.on(6, Msg::Event(Event::DrawerDropped { window: WIN2, in_panel: true }));
        app.on(7, Msg::Event(Event::DrawerRefused { window: WIN, reason: DrawerRefuse::Administrator }));
        assert!(app.config.pill.pages.iter().any(|p| p.app() == Some("editor.exe")));
        assert!(!app.config.pill.pages.iter().any(|p| p.app() == Some(APP)));
    }

    #[test]
    fn delete_page_releases() {
        let mut app = app();
        open_home(&mut app);
        drop_on_pill(&mut app);
        app.select_page(1);
        let fx = app.on(
            50,
            Msg::Do(0, Action::Settings(Do::DeletePage(false))),
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::DrawerRelease { window: w, .. } if *w == WIN
        )));
        assert!(!app.config.pill.pages.iter().any(|p| p.app() == Some(APP)));
    }

    #[test]
    fn window_closed_keeps_page() {
        let mut app = app();
        open_home(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerClosed(WIN)));
        assert!(app.config.pill.pages.iter().any(|p| p.id == format!("app:{APP}")));
        assert!(!app.drawer.docked.contains_key(APP));
    }

    #[test]
    fn pill_leave_on_docked_app_keeps_panel() {
        let mut app = app();
        app.config.pill.open_by = crate::config::OpenBy::Hover;
        app.on(0, Msg::Do(0, Action::PillEnter));
        app.on(1_000, Msg::Event(Event::Wake));
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Do(0, Action::DrawerAppHover(true)));
        app.on(11, Msg::Do(0, Action::PillLeave));
        app.on(6_000, Msg::Event(Event::Wake));
        assert!(app.panel_open());
    }

    #[test]
    fn foreground_inside_holds_and_blocks_dismiss() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerForeground { inside: true }));
        assert!(app.open.as_ref().unwrap().held);
        let fx = app.on(20, Msg::Do(0, Action::DismissFocusLost));
        assert!(fx.is_empty());
        assert!(app.panel_open());
        let fx2 = app.on(21, Msg::Do(0, Action::Dismiss));
        assert!(app.open.is_none());
        let _ = fx2;
    }

    #[test]
    fn foreground_outside_closes_panel() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        app.on(11, Msg::Event(Event::DrawerForeground { inside: true }));
        let fx = app.on(20, Msg::Event(Event::DrawerForeground { inside: false }));
        assert!(app.open.is_none());
        assert!(fx.iter().any(|e| matches!(e, Effect::DrawerHide(w) if *w == WIN)));
        assert!(!app.drawer.foreground_inside);
    }

    #[test]
    fn refused_removes_new_page() {
        let mut app = app();
        open_home(&mut app);
        drop_on_pill(&mut app);
        assert_eq!(app.config.pill.pages.len(), 1);
        let failed = app.on(20, Msg::Event(Event::DrawerRefused {
            window: WIN,
            reason: DrawerRefuse::Administrator,
        }));
        assert!(failed.iter().any(|e| matches!(e, Effect::DrawerRelease { window: WIN, .. })));
        assert!(app.config.pill.pages.is_empty());
    }

    #[test]
    fn empty_page_lists_windows_and_docks_pick() {
        let mut app = app();
        app.drawer_add_app_page(APP, &mut Vec::new());
        app.select_page(1);
        assert_eq!(app.drawer_open_windows().len(), 1);
        open_home(&mut app);
        app.select_page(1);
        body(&mut app);
        let fx = app.on(5, Msg::Do(0, Action::DrawerPickWindow(WIN)));
        assert!(has_dock(&fx, WIN));
    }

    #[test]
    fn tiles_cannot_drop_on_app_page() {
        use crate::msg::Sorted;
        let mut app = app();
        app.config.pill.pages.clear();
        app.config.pill.tiles = ["agent", "todos"].map(String::from).into();
        app.config.pill.pages.push(PillPage {
            id: format!("app:{APP}"),
            tiles: vec![],
            ..Default::default()
        });
        app.select_page(0);
        app.on(
            0,
            Msg::Do(
                0,
                Action::Settings(Do::TileSort { id: code("todos"), step: Sorted::Start }),
            ),
        );
        let fx = app.on(
            1,
            Msg::Do(
                0,
                Action::Settings(Do::TileSort {
                    id: code("todos"),
                    step: Sorted::Near(crate::tiles::page_slot(1), false),
                }),
            ),
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::EditConfig(_))));
        assert_eq!(app.config.pill.tiles, ["agent", "todos"].map(String::from).to_vec());
        let _ = app.on(
            20,
            Msg::Do(
                0,
                Action::Settings(Do::TileSort {
                    id: code("todos"),
                    step: Sorted::Near(code("agent"), false),
                }),
            ),
        );
        assert_eq!(app.config.pill.tiles, ["todos", "agent"].map(String::from).to_vec());
        let fx = app.on(
            21,
            Msg::Do(
                0,
                Action::Settings(Do::TileSort {
                    id: code("todos"),
                    step: Sorted::Drop,
                }),
            ),
        );
        assert!(fx.iter().any(|e| matches!(e, Effect::EditConfig(_))));
    }

    #[test]
    fn config_round_trip_of_app_page_keeps_comments() {
        let src = "[pill]\n# drawer page\n[[pill.pages]]\nid = \"app:test.exe\"\nname = \"Test\"\n";
        let cfg = crate::config::parse(src).unwrap();
        assert!(
            cfg.pill.pages.iter().any(|p| p.app() == Some("test.exe")),
            "expected an app page in {:?}",
            cfg.pill.pages.iter().map(|p| &p.id).collect::<Vec<_>>()
        );
        let pill = cfg.pill.clone();
        let out = crate::config::edit(
            src,
            &Edit::PillPages {
                first: pill.tiles,
                pages: pill.pages,
                removed: None,
            },
        )
        .unwrap();
        assert!(out.contains("# drawer page"));
        assert!(out.contains("app:test.exe"));
    }

    #[test]
    fn c1_only_home_panel_places_and_clears_body_on_panel_change() {
        let mut app = app();
        open_home(&mut app);
        app.drawer_add_app_page(APP, &mut Vec::new());
        app.select_page(1);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        let _ = app.on(15, Msg::Do(0, Action::Open(Place::Panel(Page::Clips))));
        assert!(app.drawer.body_rect.is_none());
        let fx = body(&mut app);
        assert!(!fx.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })), "Clips panel must not place");
        let _ = app.on(20, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
        app.select_page(1);
        let fx2 = body(&mut app);
        assert!(fx2.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })));
    }

    #[test]
    fn c2_body_rect_kept_when_reselecting_same_page() {
        let mut app = app();
        open_home(&mut app);
        app.drawer_add_app_page(APP, &mut Vec::new());
        app.select_page(1);
        body(&mut app);
        app.select_page(1);
        assert!(app.drawer.body_rect.is_some());
    }

    #[test]
    fn c3_drag_over_pill_from_clips_opens_home_panel() {
        let mut app = app();
        app.on(0, Msg::Do(0, Action::Open(Place::Panel(Page::Clips))));
        let _ = app.on(1, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        app.on(2, Msg::Event(Event::DrawerOverPill(0)));
        assert!(matches!(app.open, Some(Open { place: Place::Panel(Page::Home), .. })));
    }

    #[test]
    fn c4_left_pill_keeps_drag_until_drop() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        app.on(11, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        app.on(12, Msg::Event(Event::DrawerOverPill(0)));
        app.on(13, Msg::Event(Event::DrawerLeftPill));
        assert!(app.drawer.drag.is_some());
        assert_eq!(app.drawer.dock_drag, Some(WIN));
        app.on(14, Msg::Event(Event::DrawerOverPill(0)));
        app.on(15, Msg::Event(Event::DrawerDropped { window: WIN, in_panel: true }));
        assert!(app.drawer.docked.contains_key(APP));
    }

    #[test]
    fn c5_foreground_outside_without_prior_inside_keeps_panel() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 1, min_h: 1 }));
        app.on(20, Msg::Event(Event::DrawerForeground { inside: false }));
        assert!(app.panel_open());
    }

    #[test]
    fn c6_escape_dismiss_not_blocked_by_foreground_focus() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.on(10, Msg::Event(Event::DrawerForeground { inside: true }));
        app.on(20, Msg::Do(0, Action::Dismiss));
        assert!(app.open.is_none());
    }

    #[test]
    fn c7_drop_outside_closes_panel() {
        let mut app = app();
        open_home(&mut app);
        app.on(0, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        app.on(1, Msg::Event(Event::DrawerOverPill(0)));
        assert!(app.panel_open());
        app.on(2, Msg::Event(Event::DrawerDropped { window: WIN, in_panel: false }));
        assert!(!app.panel_open());
    }

    #[test]
    fn app_hover_leave_schedules_panel_close() {
        let mut app = app();
        app.config.pill.open_by = crate::config::OpenBy::Hover;
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.state.hover_close = None;
        if let Some(o) = &mut app.open {
            o.held = false;
        }
        app.on(10, Msg::Do(0, Action::DrawerAppHover(true)));
        assert!(app.state.hover_close.is_none());
        app.on(11, Msg::Do(0, Action::DrawerAppHover(false)));
        assert!(app.state.hover_close.is_some());
        app.on(600, Msg::Event(Event::Wake));
        assert!(!app.panel_open());
    }

    #[test]
    fn over_pill_on_other_monitor_moves_panel() {
        let mut app = app();
        app.monitors = vec![
            crate::data::MonitorInfo { rect: crate::data::Rect { x: 0, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 },
            crate::data::MonitorInfo { rect: crate::data::Rect { x: 1920, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 },
        ];
        open_home(&mut app);
        assert_eq!(app.open.as_ref().unwrap().monitor, 0);
        app.on(1, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        app.on(2, Msg::Event(Event::DrawerOverPill(1)));
        assert_eq!(app.open.as_ref().unwrap().monitor, 1);
    }

    #[test]
    fn placed_size_above_the_asked_one_is_the_minimum() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        if let Some(d) = app.drawer.docked.get_mut(APP) {
            d.place_ask_w = 438;
        }
        app.on(5, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 516, min_h: 460 }));
        assert_eq!(app.drawer.docked[APP].min_w, 516);
        body(&mut app);
        if let Some(d) = app.drawer.docked.get_mut(APP) {
            d.place_ask_w = 516;
        }
        app.on(6, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 516, min_h: 460 }));
        assert_eq!(app.drawer.docked[APP].min_w, 516);
        if let Some(d) = app.drawer.docked.get_mut(APP) {
            d.place_ask_w = 516;
        }
        app.on(7, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 516, min_h: 460 }));
        assert_eq!(app.drawer.docked[APP].min_w, 516);
    }

    #[test]
    fn leaving_the_pill_closes_unless_the_pointer_is_on_the_app() {
        for on_app in [false, true] {
            let mut app = app();
            open_home(&mut app);
            app.open.as_mut().unwrap().held = false;
            body(&mut app);
            drop_on_pill(&mut app);
            app.on(10, Msg::Do(0, Action::PillEnter));
            app.on(11, Msg::Do(0, Action::PillLeave));
            if on_app {
                app.on(12, Msg::Do(0, Action::DrawerAppHover(true)));
            }
            app.on(2_000, Msg::Event(Event::Wake));
            assert_eq!(app.panel_open(), on_app);
            if on_app {
                // Back from the app onto the pill.
                app.on(2_010, Msg::Do(0, Action::PillEnter));
                app.on(2_020, Msg::Do(0, Action::DrawerAppHover(false)));
                app.on(4_000, Msg::Event(Event::Wake));
                assert!(app.panel_open());
            }
        }
    }

    #[test]
    fn dragging_an_app_in_settings_adds_the_page_only_on_drop() {
        use crate::msg::Sorted;
        for (last, pages) in [(Sorted::Drop, 1), (Sorted::Cancel, 0)] {
            let mut app = app();
            for step in [Sorted::Start, Sorted::Near(crate::tiles::page_slot(0), false)] {
                app.on(1, Msg::Do(0, Action::AppPageSort(code(APP), step)));
                assert!(app.config.pill.pages.is_empty());
            }
            app.on(2, Msg::Do(0, Action::AppPageSort(code(APP), last)));
            assert_eq!(app.config.pill.pages.len(), pages);
        }
    }

    #[test]
    fn docked_fullscreen_skips_place_until_exit() {
        let mut app = app();
        open_home(&mut app);
        body(&mut app);
        drop_on_pill(&mut app);
        app.state.hover_close = None;
        app.on(9, Msg::Do(0, Action::PillEnter));
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 438, min_h: 400 }));
        body(&mut app);
        let fx = app.on(11, Msg::Event(Event::DrawerDockedFullscreen { window: WIN, on: true }));
        assert!(!fx.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })));
        assert!(app.panel_open());
        app.on(12, Msg::Event(Event::DrawerDockedFullscreen { window: WIN, on: false }));
        let fx2 = app.on(13, Msg::Do(0, Action::DrawerRestack));
        assert!(fx2.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })));
    }

    #[test]
    fn wiring_apps_drag_drop_use_and_release() {
        let mut app = app();
        app.on(0, Msg::Event(Event::Apps(vec![app.state.raw_apps[0].clone()])));
        open_home(&mut app);
        drop_on_pill(&mut app);
        if let Some(d) = app.drawer.docked.get_mut(APP) {
            d.place_ask_w = 438;
        }
        app.on(10, Msg::Event(Event::DrawerPlaced { window: WIN, min_w: 516, min_h: 460 }));
        assert_eq!(app.drawer.docked[APP].min_w, 516);
        body(&mut app);
        app.on(11, Msg::Event(Event::DrawerForeground { inside: true }));
        app.on(12, Msg::Do(0, Action::DrawerAppHover(true)));
        app.on(13, Msg::Do(0, Action::PillLeave));
        app.on(12, Msg::Do(0, Action::DrawerAppHover(true)));
        app.on(600, Msg::Event(Event::Wake));
        assert!(app.panel_open());
        app.on(20, Msg::Event(Event::DrawerForeground { inside: false }));
        assert!(app.open.is_none());
        open_home(&mut app);
        app.select_page(1);
        let fx = body(&mut app);
        assert!(fx.iter().any(|e| matches!(e, Effect::DrawerPlace { .. })));
        app.on(30, Msg::Event(Event::DrawerMoveStart { window: WIN, app_id: APP.into() }));
        let fx = app.on(31, Msg::Event(Event::DrawerDropped { window: WIN, in_panel: false }));
        assert!(has_release(&fx, WIN));
    }

    #[test]
    fn parse_drops_duplicate_and_empty_app_pages() {
        let src = r#"
[[pill.pages]]
id = "app:"
name = "Empty"
[[pill.pages]]
id = "app:a.exe"
name = "A"
[[pill.pages]]
id = "app:a.exe"
name = "Dup"
"#;
        let pages = crate::config::parse(src).unwrap().pill.pages;
        let app_pages: Vec<_> = pages.iter().filter_map(|p| p.app()).collect();
        assert_eq!(app_pages, ["a.exe"]);
    }
}