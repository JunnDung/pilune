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
    pub loading: bool,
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
            self.loading = false;
        }
    }
}

impl App {
    /// A click on the widget: pick the first picture, then open its settings.
    pub fn photo_click(&self) -> crate::desktop::Do {
        use crate::desktop::Do;
        if self.saved.photo.is_some() { Do::Settings("photo") } else { Do::PickPhoto(false) }
    }

    pub(crate) fn sync_photo(&mut self, fx: &mut Vec<Effect>) {
        let Some(source) = &self.saved.photo else { return };
        let (desktop, tile) = (self.saved.desktop.get("photo"), self.tile_page("photo").is_some());
        if desktop.is_none() && !tile {
            if self.photo.size != (0, 0) {
                self.photo.clear();
            }
            return;
        }
        if self.away || !self.tile_visible("photo") {
            return;
        }
        // One size for both places, so opening the panel or covering the desktop reads nothing again.
        let scale = self.monitors.iter().map(|m| m.scale).fold(1., f32::max);
        let [w, h] = desktop.map_or([0, 0], |w| w.size.dimensions()).map(|n| n as f32 * self.desktop_zoom());
        let [w, h] = if tile { [w.max(206.), h.max(69.)] } else { [w, h] }.map(|n| (n * scale).ceil() as u32);
        let size = (w, h);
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
        self.photo.loading = true;
        self.photo.turn = self.photo.turn.wrapping_add(1);
        fx.push(Effect::LoadPhoto(self.photo.turn, source.clone(), self.photo.index, size));
    }
}

#[test]
fn photos_wait_while_covered_and_ignore_old_replies() {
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
    app.away = false;
    app.sync_photo(&mut fx);
    assert!(app.photo.image.is_some() && fx.len() == 2);
    app.away = true;
    app.now += 600_000;
    app.sync_photo(&mut fx);
    assert_eq!(fx.len(), 2);
    app.away = false;
    app.sync_photo(&mut fx);
    assert!(matches!(fx.last(), Some(Effect::LoadPhoto(_, _, 2, _))));
    app.saved.desktop.clear();
    app.sync_photo(&mut fx);
    assert!(app.photo.image.is_none() && app.photo.deadline().is_none());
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
