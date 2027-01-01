//! Discord voice room state and link status. No tokens or secrets here.

use crate::data::Pic;
use crate::{t, tf};
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub pic: Option<Pic>,
    pub speaking: bool,
    pub muted: bool,
    pub deafened: bool,
    pub volume: u16,
    pub muted_by_me: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub id: String,
    pub channel: String,
    pub people: Vec<Person>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Off,
    WaitingForDiscord,
    Connecting,
    Ready {
        id: String,
        account: String,
    },
    NeedsSignIn,
    Failed(Fault),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Storage,
    Subscribe,
    Leave,
    NotRunning,
    BadClientId,
    Refused,
    AppSetup,
    NoAccess,
    /// Nobody pressed Authorize, or Discord hangs.
    NoAnswer,
    Closed,
    TooMany,
    Offline,
    /// An error of Discord without a text of its own here.
    Code(u32),
    Other,
}

impl Fault {
    pub fn text(self) -> Cow<'static, str> {
        let text = match self {
            Self::Storage => t!("Không cập nhật được thông tin đăng nhập Discord trên máy.", "Could not update the saved Discord login."),
            Self::Subscribe => t!("Không nhận được cập nhật thoại. Đang kết nối lại.", "Voice subscription failed. Reconnecting."),
            Self::Leave => t!("Không rời được phòng. Đang đồng bộ lại.", "Could not leave the channel. Resyncing."),
            Self::NotRunning => t!(
                "Không thấy app Discord trên máy. Mở app đó rồi thử lại, bản web không dùng được.",
                "The Discord desktop app is not running. Open it and try again. Discord in a browser does not work."
            ),
            Self::BadClientId => t!(
                "Client ID không hợp lệ hoặc Discord từ chối. Chép lại ở bước 2.",
                "Invalid Client ID or Discord rejected it. Check step 2."
            ),
            Self::Refused => t!(
                "Bạn đã không đồng ý trong cửa sổ Discord.",
                "You did not approve in the Discord window."
            ),
            Self::AppSetup => t!(
                "Thiếu Public Client hoặc redirect http://127.0.0.1 trên trang OAuth2. Làm lại bước 3 và 4.",
                "Public Client or redirect http://127.0.0.1 is missing on OAuth2. Repeat steps 3 and 4."
            ),
            Self::NoAccess => t!(
                "Discord không cho tài khoản này dùng app. Hãy mở Discord bằng tài khoản đã tạo app, hoặc thêm tài khoản này ở mục App Testers rồi nhận lời mời.",
                "Discord does not let this account use the app. Open Discord with the account that created the app, or add this account under App Testers and accept the invite."
            ),
            Self::NoAnswer => t!(
                "Discord chưa trả lời. Hãy bấm Authorize trong cửa sổ Discord. Nếu không thấy, khởi động lại Discord rồi thử lại.",
                "Discord has not answered. Choose Authorize in the Discord window. If it does not show, restart Discord and try again."
            ),
            Self::Closed => t!(
                "Discord đã ngắt giữa chừng. Khởi động lại Discord rồi thử lại.",
                "Discord hung up. Restart Discord and try again."
            ),
            Self::TooMany => t!(
                "Discord báo thử quá nhiều lần. Chờ vài phút rồi thử lại.",
                "Too many tries for Discord. Wait a few minutes and try again."
            ),
            Self::Offline => t!(
                "Không kết nối được mạng để đăng nhập Discord.",
                "Could not reach the network to sign in to Discord."
            ),
            Self::Other => t!(
                "Không kết nối được Discord. Hãy thử lại sau.",
                "Could not connect to Discord. Try again later."
            ),
            Self::Code(code) => return tf!("Discord báo lỗi {code}. Hãy thử lại, nếu vẫn bị thì gửi mã này cho Pilune trên GitHub.", "Discord reports error {code}. Try again. If it stays, send this number to Pilune on GitHub.").into(),
        };
        text.into()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Voice {
    pub mute: bool,
    pub deaf: bool,
    pub input: u8,
    pub output: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Mute(bool),
    Deafen(bool),
    Input(u8),
    Output(u16),
    Person {
        id: String,
        volume: Option<u16>,
        mute: Option<bool>,
    },
    Leave,
    /// The user signed in again: a waiting client should try at once.
    Retry,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    ReadOnly(bool),
    Disconnected(Result<bool, Fault>),
    Link(Link),
    Room(Option<Room>),
    Speaking(String, bool),
    Pic(String, Pic),
    Voice(Voice),
    Failed(Fault),
    /// The sign-in has reached Discord, which is open with this account.
    Greeted(u64, String),
    SignedIn(u64, Result<String, Fault>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub read_only: bool,
    pub link: Link,
    pub room: Option<Room>,
    pub voice: Voice,
    /// When the UI changes a control locally before Discord confirms.
    pending_voice: Option<Voice>,
}

impl State {
    pub fn voice_people(&self, enabled: bool) -> &[Person] {
        if !enabled {
            return &[];
        }
        self.room
            .as_ref()
            .filter(|_| matches!(self.link, Link::Ready { .. }))
            .map_or(&[][..], |r| r.people.as_slice())
    }

    pub fn shown_voice(&self) -> Voice {
        self.pending_voice.clone().unwrap_or_else(|| self.voice.clone())
    }

    pub fn apply(&mut self, enabled: bool, update: Update) {
        if !enabled {
            return;
        }
        match update {
            Update::Link(link) => {
                self.link = link;
                if !matches!(self.link, Link::Ready { .. }) {
                    self.room = None;
                    self.pending_voice = None;
                }
            }
            Update::Room(room) => {
                let old = std::mem::replace(&mut self.room, room);
                let Some(new) = &mut self.room else { return };
                // The client sends the list without pictures and without who is speaking.
                if let Some(old) = old.filter(|o| o.id == new.id) {
                    for p in &mut new.people {
                        if let Some(was) = old.people.iter().find(|o| o.id == p.id) {
                            p.pic = p.pic.take().or_else(|| was.pic.clone());
                            p.speaking = was.speaking;
                        }
                    }
                }
                if let Link::Ready { id, .. } = &self.link
                    && let Some(i) = new.people.iter().position(|p| p.id == *id)
                {
                    new.people[..=i].rotate_right(1);
                }
            }
            Update::Speaking(id, on) => {
                if let Some(p) = self.person(&id) {
                    p.speaking = on;
                }
            }
            Update::Pic(id, pic) => {
                if let Some(p) = self.person(&id) {
                    p.pic = Some(pic);
                }
            }
            Update::Voice(v) => {
                self.voice = v;
                self.pending_voice = None;
            }
            Update::Failed(_) => self.pending_voice = None,
            Update::ReadOnly(value) => self.read_only = value,
            Update::Greeted(..) | Update::SignedIn(..) | Update::Disconnected(_) => {}
        }
    }

    fn person(&mut self, id: &str) -> Option<&mut Person> {
        self.room.as_mut()?.people.iter_mut().find(|p| p.id == id)
    }

    pub fn apply_voice_action(&mut self, ask: &Ask) -> Voice {
        let mut next = self.shown_voice();
        match ask {
            Ask::Mute(on) => next.mute = *on,
            Ask::Deafen(on) => next.deaf = *on,
            Ask::Input(v) => next.input = *v,
            Ask::Output(v) => next.output = *v,
            Ask::Person { id, volume, mute } => {
                if let Some(room) = self.room.as_mut()
                    && let Some(p) = room.people.iter_mut().find(|p| p.id == *id)
                {
                    if let Some(vol) = volume {
                        p.volume = *vol;
                    }
                    if let Some(m) = mute {
                        p.muted_by_me = *m;
                    }
                }
                return next;
            }
            Ask::Leave | Ask::Retry => return next,
        }
        self.pending_voice = Some(next.clone());
        next
    }

    pub fn on_disabled(&mut self) {
        self.room = None;
        self.link = Link::Off;
        self.pending_voice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Bitmap, Pic};
    use std::sync::Arc;

    fn pic() -> Pic {
        Pic(Arc::new(Bitmap {
            w: 1,
            h: 1,
            px: vec![0, 0, 0, 0],
        }))
    }

    fn person(id: &str, name: &str) -> Person {
        Person {
            id: id.into(),
            name: name.into(),
            pic: None,
            speaking: false,
            muted: false,
            deafened: false,
            volume: 100,
            muted_by_me: false,
        }
    }

    fn room(ids: &[(&str, &str)]) -> Room {
        Room {
            id: "c".into(),
            channel: "general".into(),
            people: ids.iter().map(|(i, n)| person(i, n)).collect(),
        }
    }

    #[test]
    fn room_replaced_and_cleared() {
        let mut s = State { link: Link::Ready {
            id: "1".into(),
            account: "me".into(),
        }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        assert_eq!(s.room.as_ref().unwrap().people.len(), 1);
        s.apply(true, Update::Room(Some(room(&[("1", "a"), ("2", "b")]))));
        assert_eq!(s.room.as_ref().unwrap().people.len(), 2);
        s.apply(true, Update::Room(None));
        assert!(s.room.is_none());
    }

    #[test]
    fn room_same_channel_keeps_pic_and_speaking() {
        let mut s = State { link: Link::Ready {
            id: "1".into(),
            account: "me".into(),
        }, ..State::default() };
        let mut r1 = room(&[("1", "a"), ("2", "b")]);
        r1.people[1].speaking = true;
        r1.people[1].pic = Some(pic());
        s.apply(true, Update::Room(Some(r1)));
        let r2 = room(&[("1", "a"), ("2", "b"), ("3", "c")]);
        s.apply(true, Update::Room(Some(r2)));
        let p2 = &s.room.as_ref().unwrap().people[1];
        assert!(p2.speaking);
        assert!(p2.pic.is_some());
    }

    #[test]
    fn speaking_unknown_id_ignored() {
        let mut s = State { link: Link::Ready {
            id: "1".into(),
            account: "me".into(),
        }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        let before = s.clone();
        s.apply(true, Update::Speaking("9".into(), true));
        assert_eq!(s, before);
    }

    #[test]
    fn turning_off_clears_room() {
        let mut s = State { link: Link::Ready {
            id: "1".into(),
            account: "me".into(),
        }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        s.on_disabled();
        assert!(s.room.is_none());
        assert_eq!(s.link, Link::Off);
    }

    #[test]
    fn self_first_without_reorder_on_speak() {
        let mut s = State { link: Link::Ready {
            id: "2".into(),
            account: "me".into(),
        }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("1", "a"), ("2", "me"), ("3", "c")]))));
        assert_eq!(s.room.as_ref().unwrap().people[0].id, "2");
        s.apply(true, Update::Speaking("3".into(), true));
        assert_eq!(s.room.as_ref().unwrap().people[2].id, "3");
        assert!(s.room.as_ref().unwrap().people[2].speaking);
        assert!(!s.room.as_ref().unwrap().people[0].speaking);
    }

    #[test]
    fn a_new_channel_with_the_same_name_starts_without_speakers() {
        let mut s = State { link: Link::Ready { id: "1".into(), account: "me".into() }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("2", "b")]))));
        s.apply(true, Update::Speaking("2".into(), true));
        s.apply(true, Update::Room(Some(Room { id: "other".into(), ..room(&[("2", "b")]) })));
        assert!(!s.room.unwrap().people[0].speaking);
    }

    #[test]
    fn the_volume_of_a_person_follows_discord() {
        let mut s = State { link: Link::Ready { id: "1".into(), account: "me".into() }, ..State::default() };
        s.apply(true, Update::Room(Some(room(&[("2", "b")]))));
        s.apply_voice_action(&Ask::Person { id: "2".into(), volume: Some(30), mute: None });
        assert_eq!(s.room.as_ref().unwrap().people[0].volume, 30);
        s.apply(true, Update::Room(Some(room(&[("2", "b")]))));
        assert_eq!(s.room.unwrap().people[0].volume, 100);
    }

    #[test]
    fn the_same_value_from_discord_still_ends_a_pending_change() {
        let mut s = State::default();
        s.apply_voice_action(&Ask::Mute(true));
        s.apply(true, Update::Voice(Voice::default()));
        assert!(!s.shown_voice().mute);
    }

    #[test]
    fn voice_people_empty_when_off_or_not_ready() {
        let mut s = State::default();
        assert!(s.voice_people(false).is_empty());
        s.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        assert!(s.voice_people(true).is_empty());
        s.link = Link::Ready {
            id: "1".into(),
            account: "x".into(),
        };
        assert_eq!(s.voice_people(true).len(), 1);
    }

    #[test]
    fn voice_action_shows_at_once_and_failed_reverts() {
        let voice = Voice { mute: false, deaf: false, input: 50, output: 100 };
        let mut s = State { voice, ..State::default() };
        let shown = s.apply_voice_action(&Ask::Mute(true));
        assert!(shown.mute);
        assert!(s.shown_voice().mute);
        s.apply(true, Update::Failed(Fault::Refused));
        assert!(!s.shown_voice().mute);
    }

    #[test]
    fn voice_update_from_discord_wins() {
        let mut s = State::default();
        s.apply_voice_action(&Ask::Input(80));
        assert_eq!(s.shown_voice().input, 80);
        s.apply(true, Update::Voice(Voice {
            mute: false,
            deaf: false,
            input: 40,
            output: 100,
        }));
        assert_eq!(s.shown_voice().input, 40);
    }

    fn voice_app() -> crate::app::App {
        let mut cfg = crate::config::Config::default();
        cfg.discord.enabled = true;
        cfg.bar.left.push("discord".into());
        let mut app = crate::app::App::new(cfg, Default::default());
        app.discord.link = Link::Ready { id: "1".into(), account: "a".into() };
        app.discord.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        app
    }

    use crate::app::App;
    use crate::msg::{Action, Card, Event, Msg, Page, Place, Sorted};

    const CARD: Place = Place::Card(Card::Widget("discord"));

    fn act(app: &mut App, now: u64, action: Action) {
        app.on(now, Msg::Do(0, action));
    }

    fn wake(app: &mut App, now: u64) -> Option<(Place, bool)> {
        app.on(now, Msg::Event(Event::Wake));
        app.open.as_ref().map(|o| (o.place.clone(), o.held))
    }

    #[test]
    fn hovering_the_item_opens_the_card_and_leaving_both_closes_it() {
        let mut app = voice_app();
        act(&mut app, 0, Action::VoiceEnter);
        assert_eq!(wake(&mut app, 100), None);
        assert_eq!(wake(&mut app, 250), Some((CARD, false)));
        // From the item down to the card, which reports the pointer the same way.
        act(&mut app, 300, Action::VoiceLeave);
        act(&mut app, 400, Action::VoiceEnter);
        assert_eq!(wake(&mut app, 5_000), Some((CARD, false)));
        // Dragging a slider past the edge of the card keeps it up.
        act(&mut app, 5_000, Action::VoiceLeave);
        act(&mut app, 5_100, Action::Voice(Ask::Input(30)));
        act(&mut app, 5_400, Action::Voice(Ask::Input(35)));
        assert!(wake(&mut app, 5_600).is_some());
        assert_eq!(wake(&mut app, 6_500), None);
    }

    #[test]
    fn passing_over_the_item_opens_nothing_even_when_the_pill_opens_on_hover() {
        for by in [crate::config::OpenBy::Hover, crate::config::OpenBy::Click] {
            let mut app = voice_app();
            app.config.pill.open_by = by;
            act(&mut app, 0, Action::VoiceEnter);
            act(&mut app, 100, Action::VoiceLeave);
            assert_eq!(wake(&mut app, 1_000), None, "{by:?}");
        }
        // Onto the pill, in either order of the two events: the pill follows its own setting.
        for order in [[Action::VoiceLeave, Action::PillEnter], [Action::PillEnter, Action::VoiceLeave]] {
            let mut app = voice_app();
            app.config.pill.open_by = crate::config::OpenBy::Hover;
            act(&mut app, 0, Action::VoiceEnter);
            for action in order {
                act(&mut app, 100, action);
            }
            assert_eq!(wake(&mut app, 1_000), Some((Place::Panel(Page::Home), false)));
        }
    }

    #[test]
    fn clicking_the_item_keeps_the_card_and_a_second_click_closes_it() {
        // From closed, and after pointing at it already opened the card.
        for hover in [false, true] {
            let mut app = voice_app();
            if hover {
                act(&mut app, 0, Action::VoiceEnter);
                assert_eq!(wake(&mut app, 250), Some((CARD, false)));
            }
            act(&mut app, 300, Action::Toggle(CARD));
            act(&mut app, 310, Action::VoiceLeave);
            assert_eq!(wake(&mut app, 5_000), Some((CARD, true)));
            act(&mut app, 5_000, Action::Toggle(CARD));
            assert_eq!(wake(&mut app, 5_010), None);
        }
    }

    #[test]
    fn dragging_the_item_does_not_open_the_card() {
        use crate::settings::{Do, code};
        let mut app = voice_app();
        act(&mut app, 0, Action::VoiceEnter);
        act(&mut app, 100, Action::Settings(Do::Sort { id: code("discord"), step: Sorted::Start, bar: true }));
        assert!(app.sorting.is_some());
        assert_eq!(wake(&mut app, 1_000), None);
        act(&mut app, 1_100, Action::Settings(Do::Sort { id: code("discord"), step: Sorted::Drop, bar: true }));
        assert_eq!(wake(&mut app, 2_000), None);
    }

    #[test]
    fn voice_card_stays_open_when_room_ends() {
        use crate::app::Open;
        use crate::config::Config;
        let mut cfg = Config::default();
        cfg.discord.enabled = true;
        let mut app = App::new(cfg, Default::default());
        app.open = Some(Open {
            monitor: 0,
            place: Place::Card(Card::Widget("discord")),
            held: false,
        });
        app.discord.link = Link::Ready {
            id: "1".into(),
            account: "a".into(),
        };
        app.discord.apply(true, Update::Room(Some(room(&[("1", "a")]))));
        app.discord.apply(true, Update::Room(None));
        assert!(app.open.is_some());
        assert!(app.voice_people().is_empty());
    }

    #[test]
    fn link_ready_carries_self_id() {
        let mut s = State::default();
        s.apply(true, Update::Link(Link::Ready {
            id: "99".into(),
            account: "acc".into(),
        }));
        assert!(matches!(s.link, Link::Ready { id, .. } if id == "99"));
    }
}
