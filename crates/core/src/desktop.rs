//! Desktop coordinates are logical pixels measured from the nearest work-area corner.
use crate::{
    app::App,
    data::MonitorId,
    msg::Effect,
    settings::{self, Side},
    widget::{self, WidgetId},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub fn dimensions(self) -> [i32; 2] {
        match self {
            Self::Small => [164, 164],
            Self::Medium => [344, 164],
            Self::Large => [344, 344],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Widget {
    pub display: String,
    pub size: Size,
    far: [bool; 2],
    inset: [i32; 2],
}

impl Widget {
    pub fn position(&self, room: [i32; 2]) -> [i32; 2] {
        [0, 1].map(|i| {
            let end = (room[i] - self.size.dimensions()[i]).max(0);
            let d = self.inset[i].clamp(0, end);
            if self.far[i] { end - d } else { d }
        })
    }

    fn anchor(&mut self, room: [i32; 2], at: [i32; 2]) {
        for i in 0..2 {
            let end = (room[i] - self.size.dimensions()[i]).max(0);
            let x = at[i].clamp(0, end);
            self.far[i] = x > end / 2;
            self.inset[i] = x.min(end - x);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do {
    ToggleDrag,
    Add(WidgetId),
    Place(WidgetId, [i32; 2], [i32; 2]),
    Drop(WidgetId, [i32; 2], [i32; 2]),
    Resize(WidgetId, Size),
    Bar(WidgetId),
    Pill(WidgetId),
    Remove(WidgetId),
    Settings(WidgetId),
}

impl App {
    pub fn desktop_id(&self, id: &str) -> Option<WidgetId> {
        if matches!(id, "apps" | "wallpaper" | "workspaces") {
            return None;
        }
        widget::find_tile(id).map(|i| i.id).or_else(|| self.widgets.plugins.iter().find(|p| p.id == id).map(|p| p.id))
    }

    pub fn desktop_monitor(&self, w: &Widget) -> MonitorId {
        self.monitor_keys.iter().position(|k| k == &w.display).unwrap_or(0)
    }

    pub fn desktop_visible(&self, id: &str) -> bool {
        self.saved.desktop.get(id).is_some_and(|w| self.desktop_uncovered(self.desktop_monitor(w)))
    }

    pub fn desktop_position(&self, mon: MonitorId, id: WidgetId, room: [i32; 2], at: [i32; 2], snap: bool) -> [i32; 2] {
        let size = self.saved.desktop.get(id).map(|w| w.size).unwrap_or_default().dimensions();
        [0, 1].map(|i| {
            let end = (room[i] - size[i]).max(0);
            let x = at[i].clamp(0, end);
            if !snap {
                return x;
            }
            let mut best = x;
            let mut delta = 9;
            let mut consider = |target: i32| {
                let d = (x - target).abs();
                if d < delta && (0..=end).contains(&target) {
                    best = target;
                    delta = d;
                }
            };
            for target in [0, 16, end, end - 16] {
                consider(target);
            }
            for (other, w) in &self.saved.desktop {
                if other == id || self.desktop_monitor(w) != mon || self.desktop_id(other).is_none() {
                    continue;
                }
                let start = w.position(room)[i];
                let stop = start + w.size.dimensions()[i];
                for target in [start, stop - size[i], stop + 16, start - size[i] - 16, stop, start - size[i]] {
                    consider(target);
                }
            }
            best
        })
    }

    fn free_widget(&self, mon: MonitorId) -> Widget {
        let [width, height] = self
            .monitors
            .get(mon)
            .map_or([1280, 720], |m| [m.rect.w, m.rect.h].map(|v| (v as f32 / m.scale.max(0.5)) as i32));
        let room = [width, height];
        let mut w = Widget { far: [true, false], inset: [16, 16], ..Widget::default() };
        for x in (16..(width - 343).max(17)).step_by(360) {
            for y in (16..(height - 163).max(17)).step_by(180) {
                w.inset = [x, y];
                let [left, top] = w.position(room);
                if !self.saved.desktop.iter().any(|(id, other)| {
                    if self.desktop_monitor(other) != mon || self.desktop_id(id).is_none() {
                        return false;
                    }
                    let [a, b] = other.position(room);
                    let [ow, oh] = other.size.dimensions();
                    a < left + 360 && a + ow + 16 > left && b < top + 180 && b + oh + 16 > top
                }) {
                    return w;
                }
            }
        }
        w
    }

    pub(crate) fn desktop_do(&mut self, mon: MonitorId, action: Do, fx: &mut Vec<Effect>) {
        use settings::Do as S;
        if self.open.is_some() {
            self.set_open(None, fx);
        }
        match action {
            Do::ToggleDrag => self.saved.drag_to_desktop ^= true,
            Do::Settings(id) => {
                if self.widgets.plugins.iter().any(|p| p.id == id) {
                    self.settings_do(mon, S::Plugin(Some(id)), fx);
                } else {
                    self.settings_do(mon, S::Open(settings::Tab::Widgets), fx);
                    self.settings_do(mon, S::Pick(Some(id)), fx);
                }
                return;
            }
            Do::Drop(id, room, at) => {
                if !self.saved.drag_to_desktop || self.config.bar.locked || self.desktop_id(id).is_none() {
                    return;
                }
                let code = settings::code(id);
                if self.sorting.as_ref().is_some_and(|s| s.bar.is_some() && s.away && s.id == id) {
                    self.settings_do(mon, S::Sort { id: code, step: crate::msg::Sorted::Cancel, bar: true }, fx);
                    self.settings_do(mon, S::Place(id, None), fx);
                } else if self.tile_sorting.as_ref().is_some_and(|s| s.away && s.id == id) {
                    self.sort_tile(code, crate::msg::Sorted::Drop, fx);
                } else {
                    return;
                }
                return self.desktop_do(mon, Do::Place(id, room, at), fx);
            }
            Do::Add(id) | Do::Place(id, ..) => {
                if self.desktop_id(id).is_none() {
                    return;
                }
                let display = self.monitor_keys.get(mon).cloned().unwrap_or_default();
                if !self.saved.desktop.contains_key(id) {
                    self.saved.desktop.insert(id.into(), self.free_widget(mon));
                }
                let Some(w) = self.saved.desktop.get_mut(id) else { return };
                w.display = display;
                if let Do::Place(_, room, at) = action {
                    w.anchor(room, at);
                }
            }
            Do::Resize(id, size) => {
                let Some(w) = self.saved.desktop.get_mut(id) else { return };
                w.size = size;
            }
            Do::Bar(id) | Do::Pill(id) | Do::Remove(id) => {
                if self.saved.desktop.remove(id).is_none() {
                    return;
                }
                if action == Do::Bar(id) && self.side_of(id).is_none() {
                    self.settings_do(mon, S::Place(id, Some(Side::Right)), fx);
                } else if action == Do::Pill(id) && self.tile_page(id).is_none() {
                    self.put_tile(id, true, fx);
                }
            }
        }
        fx.push(Effect::Save(Box::new(self.saved.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Saved;

    #[test]
    fn corners_survive_resize_and_disconnect() {
        let mut app = App::new(Default::default(), serde_json::from_str::<Saved>("{}").unwrap());
        assert!(!app.saved.drag_to_desktop && app.saved.desktop.is_empty());
        app.monitor_keys = vec!["main".into(), "second".into()];
        app.desktop_do(1, Do::Place("machine", [1000, 800], [640, 616]), &mut vec![]);
        let saved: Saved = serde_json::from_str(&serde_json::to_string(&app.saved).unwrap()).unwrap();
        let w = &saved.desktop["machine"];
        assert_eq!(w.position([1200, 900]), [840, 716]);
        assert_eq!(w.position([200, 100]), [0, 0]);
        assert_eq!(app.desktop_monitor(w), 1);
        app.monitor_keys.pop();
        assert_eq!(app.desktop_monitor(w), 0);
        assert_eq!(app.saved.desktop["machine"].display, "second");
        assert!(app.desktop_id("absent.plugin").is_none());
    }

    #[test]
    fn coverage_and_away_stop_desktop_sources() {
        use crate::{
            data::Rect,
            msg::{Event, Msg},
        };
        let mut app = App::new(Default::default(), Default::default());
        app.desktop_do(0, Do::Add("world_clock"), &mut vec![]);
        assert!(app.tile_visible("world_clock"));
        app.on(1, Msg::Event(Event::BarWindows(vec![(0, true, Rect { x: 0, y: 0, w: 1920, h: 1000 })])));
        app.on(1000, Msg::Event(Event::Wake));
        assert!(!app.tile_visible("world_clock"));
        app.on(1001, Msg::Event(Event::DesktopFront(true)));
        assert!(app.tile_visible("world_clock"));
        app.away = true;
        assert!(!app.tile_visible("world_clock"));
    }

    #[test]
    fn drag_out_requires_opt_in_and_an_active_drag() {
        use crate::{
            msg::Sorted,
            settings::{Do as S, code},
        };
        let mut app = App::new(Default::default(), Default::default());
        let mut fx = vec![];
        let drop = Do::Drop("clock", [1200, 800], [180, 120]);
        app.settings_do(0, S::Place("clock", Some(Side::Left)), &mut fx);
        for step in [Sorted::Start, Sorted::Away] {
            app.settings_do(0, S::Sort { id: code("clock"), step, bar: true }, &mut fx);
        }
        app.desktop_do(0, drop, &mut fx);
        assert!(app.saved.desktop.is_empty());
        app.saved.drag_to_desktop = true;
        app.desktop_do(0, drop, &mut fx);
        assert!(app.sorting.is_none() && app.side_of("clock").is_none());
        assert_eq!(app.saved.desktop["clock"].position([1200, 800]), [180, 120]);
        app.desktop_do(0, Do::Pill("clock"), &mut fx);
        for step in [Sorted::Start, Sorted::Away] {
            app.settings_do(0, S::TileSort { id: code("clock"), step }, &mut fx);
        }
        app.desktop_do(0, drop, &mut fx);
        assert!(app.tile_sorting.is_none() && app.tile_page("clock").is_none());
        assert!(app.saved.desktop.contains_key("clock"));
    }

    #[test]
    fn snapping_and_transfers_preserve_other_places() {
        let mut app = App::new(Default::default(), Default::default());
        let room = [1400, 900];
        let mut fx = vec![];
        app.desktop_do(0, Do::Place("clock", room, [100, 100]), &mut fx);
        app.desktop_do(0, Do::Add("clock"), &mut fx);
        assert_eq!(app.saved.desktop.len(), 1);
        assert_eq!(app.desktop_position(0, "notes", room, [457, 104], true), [460, 100]);
        assert_eq!(app.desktop_position(0, "notes", room, [457, 104], false), [457, 104]);
        app.desktop_do(0, Do::Bar("clock"), &mut fx);
        assert!(app.saved.desktop.is_empty() && app.side_of("clock").is_some());
        app.desktop_do(0, Do::Add("clock"), &mut fx);
        app.desktop_do(0, Do::Pill("clock"), &mut fx);
        assert!(app.saved.desktop.is_empty() && app.tile_page("clock").is_some() && app.side_of("clock").is_some());
    }
}
