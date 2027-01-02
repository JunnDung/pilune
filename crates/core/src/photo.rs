//! One decoded local picture shared by the desktop and the pill.
use crate::{
    app::App,
    data::{Ms, Pic},
    msg::Effect,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub folder: bool,
    pub minutes: u16,
}

pub const INTERVALS: [u16; 4] = [5, 30, 60, 1440];

#[derive(Debug, Default)]
pub struct State {
    pub image: Option<Pic>,
    turn: u64,
    size: (u32, u32),
    next: Option<Ms>,
    index: usize,
}

impl State {
    pub(crate) fn clear(&mut self) {
        *self = Self { turn: self.turn.wrapping_add(1), ..Self::default() };
    }
    pub(crate) fn deadline(&self) -> Option<Ms> {
        self.next
    }
    pub(crate) fn loaded(&mut self, turn: u64, image: Option<Pic>) {
        if self.turn == turn {
            self.image = image;
        }
    }
}

impl App {
    pub(crate) fn sync_photo(&mut self, fx: &mut Vec<Effect>) {
        let Some(source) = &self.saved.photo else { return };
        if self.away || !self.tile_visible("photo") {
            if self.photo.size != (0, 0) {
                self.photo.size = (0, 0);
                self.photo.image = None;
                self.photo.turn = self.photo.turn.wrapping_add(1);
            }
            return;
        }
        let mut size = (0, 0);
        if self.desktop_visible("photo") {
            let w = &self.saved.desktop["photo"];
            let scale = self.monitors.get(self.desktop_monitor(w)).map_or(1., |m| m.scale) * self.desktop_zoom();
            let [x, y] = w.size.dimensions().map(|n| (n as f32 * scale).ceil() as u32);
            size = (x, y);
        }
        if self.panel_home() && self.tile_page("photo") == Some(self.page_index()) {
            let scale = self.monitors.get(self.open.as_ref().map_or(0, |o| o.monitor)).map_or(1., |m| m.scale);
            size = (size.0.max((206. * scale).ceil() as u32), size.1.max((69. * scale).ceil() as u32));
        }
        let due = self.photo.next.is_some_and(|at| at <= self.now);
        if !due && self.photo.size == size {
            return;
        }
        if due {
            self.photo.index = self.photo.index.wrapping_add(1);
        }
        if source.folder && (due || self.photo.next.is_none()) {
            let minutes = if INTERVALS.contains(&source.minutes) { source.minutes } else { 30 };
            self.photo.next = Some(self.now.saturating_add(u64::from(minutes) * 60_000));
        }
        self.photo.size = size;
        self.photo.turn = self.photo.turn.wrapping_add(1);
        fx.push(Effect::LoadPhoto(self.photo.turn, source.clone(), self.photo.index, size));
    }
}

#[test]
fn photos_stop_when_covered_and_ignore_old_replies() {
    use crate::desktop::Widget;
    let mut app = App::new(Default::default(), Default::default());
    app.saved.photo = Some(Source { path: "sample".into(), folder: true, minutes: 5 });
    let mut fx = vec![];
    app.sync_photo(&mut fx);
    assert!(fx.is_empty());
    app.saved.desktop.insert("photo".into(), Widget::default());
    app.desktop_front = true;
    app.sync_photo(&mut fx);
    assert!(matches!(fx.as_slice(), [Effect::LoadPhoto(_, _, 0, (344, 164))]));
    let old = app.photo.turn;
    app.now += 299_999;
    app.sync_photo(&mut fx);
    assert_eq!(fx.len(), 1);
    app.now += 1;
    app.sync_photo(&mut fx);
    assert!(matches!(fx.last(), Some(Effect::LoadPhoto(_, _, 1, _))));
    let pic = Pic(std::sync::Arc::new(crate::data::Bitmap { w: 1, h: 1, px: vec![0; 4] }));
    app.photo.loaded(old, Some(pic.clone()));
    assert!(app.photo.image.is_none());
    app.photo.loaded(app.photo.turn, Some(pic));
    assert!(app.photo.image.is_some());
    app.away = true;
    app.sync_photo(&mut fx);
    assert!(app.photo.image.is_none());
    app.now += 600_000;
    app.sync_photo(&mut fx);
    assert_eq!(fx.len(), 2);
}

#[test]
fn photo_in_the_pill_opens_desktop_settings_and_never_schedules_a_single_file() {
    use crate::{
        desktop::Do,
        settings::{self, Tab},
    };
    let mut app = App::new(Default::default(), Default::default());
    app.config.pill.tiles.push("photo".into());
    app.saved.photo = Some(Source { path: "sample".into(), folder: false, minutes: 5 });
    app.saved.desktop.insert("photo".into(), Default::default());
    let mut fx = vec![];
    app.desktop_front = true;
    app.sync_photo(&mut fx);
    assert!(app.photo.deadline().is_none());
    app.desktop_do(0, Do::Bar("photo"), &mut fx);
    assert!(app.saved.desktop.contains_key("photo"));
    app.saved.desktop.clear();
    app.settings_do(0, settings::Do::Open(Tab::Bar), &mut fx);
    app.desktop_do(0, Do::Settings("photo"), &mut fx);
    assert_eq!(app.settings.as_ref().unwrap().tab, Tab::Desktop);
    app.desktop_do(0, Do::ClearPhoto, &mut fx);
    assert!(app.saved.photo.is_none() && app.photo.image.is_none());
}
