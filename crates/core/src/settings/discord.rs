//! Discord voice setup wizard in Settings.

use super::{Ask, Effect, Settings};
use crate::config::{BarConfig, DiscordConfig, Edit, Value};
use crate::discord::Fault;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wizard {
    pub controls: bool,
    pub open: bool,
    pub client_id: String,
    pub pending: Option<u64>,
    /// Who the Discord app is signed in as, once the last try has reached it.
    pub account: String,
    pub error: Option<Fault>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    OpenGuide,
    ShowGuide,
    ClientId(String),
    Controls(bool),
    Connect,
    Disconnect,
    CancelAttempt,
    Done(u64, Result<String, Fault>),
    Toggle(bool),
}

impl Settings {
    pub(super) fn cancel_discord(&mut self, fx: &mut Vec<Effect>) {
        if let Some(id) = self.discord.pending.take() {
            fx.push(Effect::Settings(Ask::CancelDiscordSignIn(id)));
        }
    }

    pub(super) fn discord_back(&mut self, fx: &mut Vec<Effect>) {
        if self.discord.pending.is_some() {
            self.cancel_discord(fx);
            return;
        }
        self.discord.open = false;
        self.discord.error = None;
        self.turn = self.turn.wrapping_add(1);
    }

    /// The guide still waits for an id, so one that was just copied saves the pasting.
    pub fn wants_discord_id(&self) -> bool {
        self.discord.open && self.discord.pending.is_none() && self.discord.client_id.trim().is_empty()
    }

    pub fn offer_discord_id(&mut self, copied: &str) {
        let id = copied.trim();
        if self.wants_discord_id() && DiscordConfig::valid_client_id(id) {
            self.discord.client_id = id.into();
            self.discord.error = None;
            self.turn = self.turn.wrapping_add(1);
        }
    }

    pub(crate) fn put_discord_on_bar(bar: &mut BarConfig, fx: &mut Vec<Effect>) {
        if bar.has("discord") {
            return;
        }
        bar.left.push("discord".into());
        fx.push(Effect::EditConfig(Edit::Put("bar".into(), "left".into(), Value::List(bar.left.clone()))));
    }

    pub(crate) fn discord_do(&mut self, config: &DiscordConfig, bar: &mut BarConfig, what: Do, fx: &mut Vec<Effect>) {
        if matches!(what, Do::Disconnect) {
            let cid = config.client_id.clone();
            self.discord.open = false;
            self.cancel_discord(fx);
            if !cid.is_empty() {
                fx.push(Effect::Settings(Ask::DiscordForget(cid)));
            }
            fx.push(Effect::EditConfig(Edit::Put(
                "discord".into(),
                "enabled".into(),
                Value::Bool(false),
            )));
            self.turn = self.turn.wrapping_add(1);
            return;
        }
        let w = &mut self.discord;
        if let Do::Done(id, result) = what {
            if w.pending != Some(id) {
                return;
            }
            w.pending = None;
            match result {
                Ok(_) => {
                    w.error = None;
                    w.open = false;
                    let id_text = w.client_id.trim().to_string();
                    if id_text != config.client_id {
                        fx.push(Effect::EditConfig(Edit::Put(
                            "discord".into(),
                            "client_id".into(),
                            Value::Text(id_text),
                        )));
                    }
                    fx.push(Effect::EditConfig(Edit::Put(
                        "discord".into(),
                        "enabled".into(),
                        Value::Bool(true),
                    )));
                    Self::put_discord_on_bar(bar, fx);
                    // Already on with this id: nothing changes in the config, so the client has to be told.
                    fx.push(Effect::Discord(crate::discord::Ask::Retry));
                }
                Err(f) => w.error = Some(f),
            }
            self.turn = self.turn.wrapping_add(1);
            return;
        }
        match what {
            Do::OpenGuide | Do::ShowGuide => {
                w.open = true;
                w.error = None;
                if w.client_id.is_empty() && !config.client_id.is_empty() {
                    w.client_id = config.client_id.clone();
                }
            }
            Do::ClientId(text) => {
                if w.pending.is_some() { return; }
                w.client_id = text;
                w.error = None;
            }
            Do::Toggle(on) => {
                if on {
                    if config.enabled {
                        return;
                    }
                    w.error = None;
                    if w.client_id.is_empty() {
                        w.client_id = config.client_id.clone();
                    }
                    if DiscordConfig::valid_client_id(w.client_id.trim()) {
                        let id_text = w.client_id.trim().to_string();
                        if id_text != config.client_id {
                            fx.push(Effect::EditConfig(Edit::Put(
                                "discord".into(),
                                "client_id".into(),
                                Value::Text(id_text),
                            )));
                        }
                        fx.push(Effect::EditConfig(Edit::Put(
                            "discord".into(),
                            "enabled".into(),
                            Value::Bool(true),
                        )));
                        Self::put_discord_on_bar(bar, fx);
                        self.turn = self.turn.wrapping_add(1);
                        return;
                    }
                    w.open = true;
                } else {
                    w.open = false;
                    if let Some(id) = w.pending.take() {
                        fx.push(Effect::Settings(Ask::CancelDiscordSignIn(id)));
                    }
                    fx.push(Effect::EditConfig(Edit::Put(
                        "discord".into(),
                        "enabled".into(),
                        Value::Bool(false),
                    )));
                }
                self.turn = self.turn.wrapping_add(1);
            }
            Do::Disconnect => unreachable!(),
            Do::CancelAttempt => {
                if let Some(id) = w.pending.take() {
                    fx.push(Effect::Settings(Ask::CancelDiscordSignIn(id)));
                }
            }
            Do::Controls(value) => w.controls = value,
            Do::Connect => {
                if w.pending.is_some() {
                    return;
                }
                let id_text = w.client_id.trim();
                if !DiscordConfig::valid_client_id(id_text) {
                    w.error = Some(Fault::BadClientId);
                    self.turn = self.turn.wrapping_add(1);
                    return;
                }
                w.error = None;
                w.account.clear();
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let attempt = NEXT.fetch_add(1, Ordering::Relaxed);
                w.pending = Some(attempt);
                fx.push(Effect::Settings(Ask::DiscordSignIn(attempt, id_text.into(), w.controls)));
                self.turn = self.turn.wrapping_add(1);
            }
            Do::Done(..) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::config::Config;
    use crate::msg::{Action, Msg};

    fn run(app: &mut App, what: Do) -> Vec<Effect> {
        app.on(0, Msg::Do(0, Action::Settings(crate::settings::Do::Discord(what))))
    }

    fn open(app: &mut App) {
        app.on(0, Msg::Do(0, Action::Settings(crate::settings::Do::Open(crate::settings::Tab::Pill))));
    }

    #[test]
    fn disconnect_targets_the_saved_app_even_after_editing() {
        let mut app = App::new(Config::default(), Default::default());
        app.config.discord.client_id = "100000000000000001".into();
        open(&mut app);
        run(&mut app, Do::ClientId("100000000000000002".into()));
        let fx = run(&mut app, Do::Disconnect);
        assert!(fx.contains(&Effect::Settings(Ask::DiscordForget(app.config.discord.client_id.clone()))));
    }

    #[test]
    fn stale_sign_in_attempt_ignored() {
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        run(&mut app, Do::OpenGuide);
        run(&mut app, Do::ClientId("123456789012345678".into()));
        run(&mut app, Do::Connect);
        let pending = app.settings.as_ref().unwrap().discord.pending.unwrap();
        run(&mut app, Do::Done(pending + 99, Ok("acc".into())));
        assert!(app.settings.as_ref().unwrap().discord.pending.is_some());
        assert!(!app.config.discord.enabled);
    }

    #[test]
    fn a_copied_id_fills_only_an_empty_field_of_the_open_guide() {
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        let offer = |app: &mut App, text: &str| {
            let s = app.settings.as_mut().unwrap();
            let turn = s.turn;
            s.offer_discord_id(text);
            (s.discord.client_id.clone(), s.turn != turn)
        };
        assert_eq!(offer(&mut app, "123456789012345678"), (String::new(), false), "the guide is closed");
        run(&mut app, Do::OpenGuide);
        for other in ["", "http://127.0.0.1", "12345", "123456789012345678 and more"] {
            assert_eq!(offer(&mut app, other), (String::new(), false), "{other:?}");
        }
        assert_eq!(offer(&mut app, " 123456789012345678\r\n"), ("123456789012345678".into(), true));
        assert_eq!(offer(&mut app, "999999999999999999"), ("123456789012345678".into(), false));
    }

    #[test]
    fn the_account_shown_belongs_to_the_current_try() {
        use crate::discord::Update;
        use crate::msg::Event;
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        run(&mut app, Do::OpenGuide);
        run(&mut app, Do::ClientId("123456789012345678".into()));
        run(&mut app, Do::Connect);
        let wizard = |app: &App| app.settings.as_ref().unwrap().discord.clone();
        let pending = wizard(&app).pending.unwrap();
        app.on(0, Msg::Event(Event::Discord(Update::Greeted(pending + 99, "Old".into()))));
        assert_eq!(wizard(&app).account, "");
        app.on(0, Msg::Event(Event::Discord(Update::Greeted(pending, "Minh".into()))));
        run(&mut app, Do::Done(pending, Err(Fault::NoAccess)));
        assert_eq!((wizard(&app).account.as_str(), wizard(&app).error), ("Minh", Some(Fault::NoAccess)), "the error names it");
        run(&mut app, Do::Connect);
        assert_eq!(wizard(&app).account, "");
    }

    #[test]
    fn back_cancels_pending() {
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        run(&mut app, Do::OpenGuide);
        run(&mut app, Do::ClientId("123456789012345678".into()));
        let fx = run(&mut app, Do::Connect);
        let pending = app.settings.as_ref().unwrap().discord.pending.unwrap();
        assert!(fx.iter().any(|e| matches!(e, Effect::Settings(Ask::DiscordSignIn(id, _, _)) if *id == pending)));
        let fx = run(&mut app, Do::CancelAttempt);
        assert!(fx.contains(&Effect::Settings(Ask::CancelDiscordSignIn(pending))));
        assert!(app.settings.as_ref().unwrap().discord.pending.is_none());
    }

    #[test]
    fn escape_cancels_pending() {
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        run(&mut app, Do::OpenGuide);
        run(&mut app, Do::ClientId("123456789012345678".into()));
        let fx = run(&mut app, Do::Connect);
        let pending = app.settings.as_ref().unwrap().discord.pending.unwrap();
        assert!(fx.iter().any(|e| matches!(e, Effect::Settings(Ask::DiscordSignIn(id, _, _)) if *id == pending)));
        let fx = app.on(
            0,
            Msg::Do(0, Action::Settings(crate::settings::Do::Escape)),
        );
        assert!(fx.contains(&Effect::Settings(Ask::CancelDiscordSignIn(pending))));
        assert!(app.settings.as_ref().unwrap().discord.pending.is_none());
        assert!(app.settings.as_ref().unwrap().discord.open);
    }

    #[test]
    fn toggle_on_with_saved_id_enables_directly() {
        let mut cfg = Config::default();
        cfg.discord.client_id = "123456789012345678".into();
        let mut app = App::new(cfg, Default::default());
        open(&mut app);
        let fx = run(&mut app, Do::Toggle(true));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::EditConfig(Edit::Put(s, k, Value::Bool(true))) if s == "discord" && k == "enabled"
        )));
        assert!(!app.settings.as_ref().unwrap().discord.open);
    }

    #[test]
    fn turning_on_adds_discord_to_the_bar_once() {
        let mut cfg = Config::default();
        cfg.discord.client_id = "123456789012345678".into();
        cfg.bar.left = vec!["machine".into()];
        let mut app = App::new(cfg, Default::default());
        open(&mut app);
        let fx = run(&mut app, Do::Toggle(true));
        assert!(app.config.bar.left == ["machine".to_string(), "discord".to_string()]);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::EditConfig(Edit::Put(s, k, _)) if s == "bar" && k == "left"
        )));
        let left = app.config.bar.left.clone();
        run(&mut app, Do::Toggle(false));
        let fx = run(&mut app, Do::Toggle(true));
        assert_eq!(app.config.bar.left, left);
        assert!(!fx.iter().any(|e| matches!(
            e,
            Effect::EditConfig(Edit::Put(s, k, _)) if s == "bar" && k == "left"
        )));
        let mut cfg = Config::default();
        cfg.discord.client_id = "123456789012345678".into();
        cfg.bar.right = vec![String::from("discord")];
        let mut app = App::new(cfg, Default::default());
        open(&mut app);
        run(&mut app, Do::Toggle(true));
        assert_eq!(app.config.bar.right, vec![String::from("discord")]);
        assert!(!app.config.bar.left.iter().any(|id| id == "discord"));
    }

    #[test]
    fn enabled_written_only_after_success() {
        let mut app = App::new(Config::default(), Default::default());
        open(&mut app);
        run(&mut app, Do::Toggle(true));
        assert!(!app.config.discord.enabled);
        run(&mut app, Do::ClientId("123456789012345678".into()));
        run(&mut app, Do::Connect);
        let pending = app.settings.as_ref().unwrap().discord.pending.unwrap();
        let fx = run(&mut app, Do::Done(pending, Ok("name".into())));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::EditConfig(Edit::Put(s, k, Value::Bool(true))) if s == "discord" && k == "enabled"
        )));
    }
}