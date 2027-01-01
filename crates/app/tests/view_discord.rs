//! Discord on the bar, its card and setup. Every test goes through the view functions the app uses.
//! With PILUNE_OUT set, the pictures are saved to look at.
use pilune::view::settings::settings;
use pilune::frames;
use pilune::view::{self, Cluster, Cx};
use pilune_core::app::{App, Open};
use pilune_core::config::{Edge, Shape};
use pilune_core::discord::{Ask, Fault, Link, Person, Room, Voice};
use pilune_core::look::{Brightness, luminance};
use pilune_core::msg::{Action, Card, Msg, Page, Place, Sys};
use pilune_core::settings::discord::{Do as Discord, Wizard};
use pilune_core::settings::{Do, Settings, Tab};
use pilune_core::widget::intern;
use pilune_core::{lang, sample};
use pilune_ui::node::{Gesture, Kind, Node};
use pilune_ui::{Ink, Laid, RectF, layout, paint, sample_pic, save_png};

const ID: &str = "123456789012345678";
const NAMES: [&str; 9] = ["Minh", "Lan Anh", "Một cái tên rất là dài không vừa một dòng", "bob", "Quỳnh", "dev", "x", "Hà", "Tú"];

fn app(ink: &Ink, people: usize) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.config.discord.enabled = true;
    app.config.bar.left.push("discord".into());
    app.discord.link = Link::Ready { id: "100".into(), account: "Minh".into() };
    let person = |i: usize| Person {
        id: (100 + i).to_string(),
        name: NAMES[i].into(),
        pic: (i == 1).then(|| sample_pic(ink, "cover")),
        speaking: false,
        muted: i == 2,
        deafened: i == 3,
        volume: 100,
        muted_by_me: i == 3,
    };
    app.discord.room = (people > 0).then(|| Room { id: "c".into(), channel: "Phòng chung".into(), people: (0..people).map(person).collect() });
    app.discord.voice = Voice { mute: false, deaf: false, input: 80, output: 150 };
    app
}

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn look(name: &str, ink: &Ink, n: &Node<Action>) -> Laid {
    let laid = layout(ink, n, 1200.0, 3000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        save_png(&paint(ink, n, &laid, 2.0), &dir.join(format!("discord-{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |n, l| {
        assert!(l.rect.x >= -0.5 && l.rect.x + l.rect.w <= laid.rect.w + 0.5, "{name}: {:?} sticks out, {:?}", n.label, l.rect);
        if !n.on.is_empty() && n.label.is_some() {
            assert!(l.rect.w >= 26.0 && l.rect.h >= 26.0, "{name}: {:?} is too small, {:?}", n.label, l.rect);
        }
    });
    laid
}

fn actions(n: &Node<Action>, l: &Laid) -> Vec<(Gesture, Action)> {
    let mut out = vec![];
    walk(n, l, &mut |n, _| out.extend(n.on.iter().cloned()));
    out
}

fn texts(n: &Node<Action>, l: &Laid) -> Vec<String> {
    let mut out = vec![];
    walk(n, l, &mut |n, _| {
        if let Kind::Text(s, _) = &n.kind {
            out.push(s.clone());
        }
    });
    out
}

fn item() -> Cluster {
    Cluster::Widget(intern("discord"))
}

fn card() -> Card {
    Card::Widget(intern("discord"))
}

/// The item as the bar places it; `None` when it takes no space.
fn on_bar(app: &App, ink: &Ink) -> Option<RectF> {
    let cx = Cx::new(app, 0, ink);
    frames::bar(&cx, cx.screen_w()).1.into_iter().find(|p| p.0 == item()).map(|p| p.1)
}

#[test]
fn avatars_on_the_bar_in_both_shapes() {
    let ink = Ink::new().unwrap();
    for shape in [Shape::Floating, Shape::Notch] {
        let width = |people: usize| {
            let mut app = app(&ink, people);
            app.config.pill.shape = shape;
            let n = view::cluster(&Cx::new(&app, 0, &ink), item());
            let l = look(&format!("cluster-{shape:?}-{people}"), &ink, &n);
            for (g, a) in [
                (Gesture::Enter, Action::VoiceEnter),
                (Gesture::Leave, Action::VoiceLeave),
                (Gesture::Click, Action::Toggle(Place::Card(card()))),
            ] {
                assert_eq!(n.on.iter().filter(|(on, _)| *on == g).collect::<Vec<_>>(), [&(g, a)]);
            }
            // Island padding on both sides, so the last avatar is not cut by the round end.
            let pad = if shape == Shape::Notch { 7.0 } else { 11.0 };
            let mut right: f32 = 0.0;
            walk(&n, &l, &mut |n, l| {
                if matches!(n.kind, Kind::Shape(_)) {
                    right = right.max(l.rect.x + l.rect.w);
                }
            });
            assert!(right > 0.0 && right <= l.rect.w - pad + 0.5, "{shape:?} {people}: {right} of {}", l.rect.w);
            l.rect.w
        };
        assert!(width(1) < width(4) && width(4) < width(5));
        assert_eq!(width(5), width(9), "+N keeps the width");
    }
}

#[test]
fn the_item_takes_space_only_in_a_voice_channel() {
    let ink = Ink::new().unwrap();
    for edge in [Edge::Top, Edge::Left] {
        let mut app = app(&ink, 3);
        app.config.bar.left = vec!["discord".into()];
        app.config.bar.position = edge;
        assert!(on_bar(&app, &ink).is_some_and(|r| r.w > 20.0 && r.h > 20.0), "{edge:?}");
        app.config.discord.enabled = false;
        assert_eq!(on_bar(&app, &ink), None);
        app.config.discord.enabled = true;
        app.discord.room = None;
        assert_eq!(on_bar(&app, &ink), None);
    }
}

#[test]
fn side_bar_stacks_avatars_within_width() {
    let ink = Ink::new().unwrap();
    for people in [1, 9] {
        let mut app = app(&ink, people);
        app.config.bar.position = Edge::Left;
        let cx = Cx::new(&app, 0, &ink);
        assert!(cx.edge.vertical());
        let l = look(&format!("cluster-side-{people}"), &ink, &view::cluster(&cx, item()));
        assert!(l.rect.w <= f32::from(app.side_width()) + 0.5, "{}", l.rect.w);
    }
}

/// The card's own window reports the pointer, or it would close on the way to its buttons.
#[test]
fn the_card_reports_the_pointer_and_reads_well_in_both_themes() {
    let ink = Ink::new().unwrap();
    for (mode, light) in [(Brightness::Dark, false), (Brightness::Light, true)] {
        let mut app = app(&ink, 3);
        app.on(0, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
        let cx = Cx::new(&app, 0, &ink);
        let anchor = RectF { x: 300.0, y: 10.0, w: 90.0, h: 34.0 };
        let f = frames::pop(&cx, &Place::Card(card()), 1920.0, anchor).unwrap();
        assert_eq!((f.enter, f.leave), (Some(Action::VoiceEnter), Some(Action::VoiceLeave)));
        let l = look(&format!("card-light-{light}"), &ink, &f.content.fill(f.fill));
        assert!(l.rect.w > 300.0);
        let f = frames::pop(&cx, &Place::Card(card()), 1920.0, anchor).unwrap();
        let mut inks = vec![];
        walk(&f.content, &layout(&ink, &f.content, 1200.0, 3000.0), &mut |n, _| {
            if let (Kind::Text(s, _), Some(c)) = (&n.kind, n.color)
                && ["Phòng chung", "Lan Anh", "80%"].contains(&s.as_str())
            {
                inks.push(luminance(c));
            }
        });
        assert_eq!(inks.len(), 3);
        assert!(inks.iter().all(|l| if light { *l < 0.2 } else { *l > 0.3 }), "light={light}: {inks:?}");
    }
}

#[test]
fn a_pill_tile_names_the_channel() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 3);
    app.config.pill.tiles = vec!["discord".into()];
    app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: true });
    let n = view::panel(&Cx::new(&app, 0, &ink), Page::Home);
    let l = layout(&ink, &n, 1200.0, 3000.0);
    assert!(texts(&n, &l).iter().any(|s| s == "Phòng chung"));
}

#[test]
fn speaking_moves_nothing() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 4);
    let rects = |app: &App, name: &str| {
        let mut all = vec![];
        for (part, n) in [
            ("cluster", view::cluster(&Cx::new(app, 0, &ink), item())),
            ("card", view::card(&Cx::new(app, 0, &ink), &card())),
        ] {
            let l = look(&format!("{part}-{name}"), &ink, &n);
            walk(&n, &l, &mut |_, l| all.push((l.rect.x, l.rect.y, l.rect.w, l.rect.h)));
        }
        all
    };
    let quiet = rects(&app, "quiet");
    app.discord.room.as_mut().unwrap().people[1].speaking = true;
    assert_eq!(rects(&app, "speaking"), quiet);
}

#[test]
fn read_only_card_has_no_voice_actions() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 4);
    app.discord.read_only = true;
    let n = view::card(&Cx::new(&app, 0, &ink), &card());
    let l = look("card-read-only", &ink, &n);
    assert!(!actions(&n, &l).iter().any(|(_, a)| matches!(a, Action::Voice(_))));
    walk(&n, &l, &mut |n, _| assert!(n.drag.is_none()));
}

#[test]
fn the_card_controls_the_right_thing() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 4);
    let n = view::card(&Cx::new(&app, 0, &ink), &card());
    let l = look("card", &ink, &n);
    let asks: Vec<_> = actions(&n, &l).into_iter().filter_map(|(_, a)| if let Action::Voice(a) = a { Some(a) } else { None }).collect();
    let hear = |id: &str, mute| Ask::Person { id: id.into(), volume: None, mute: Some(mute) };
    assert_eq!(asks, [Ask::Leave, Ask::Mute(true), Ask::Deafen(true), hear("101", true), hear("102", true), hear("103", false)]);
    let mut slides = vec![];
    walk(&n, &l, &mut |n, _| {
        if let Some(d) = &n.drag {
            slides.push((d.make)(d.slot, 0.25));
        }
    });
    let loud = |id: &str| Action::Voice(Ask::Person { id: id.into(), volume: Some(50), mute: None });
    assert_eq!(slides, [Action::Voice(Ask::Input(25)), Action::Voice(Ask::Output(50)), loud("101"), loud("102"), loud("103")]);
    app.discord.voice = Voice { mute: true, deaf: true, ..app.discord.voice.clone() };
    let n = view::card(&Cx::new(&app, 0, &ink), &card());
    let all = actions(&n, &look("card-muted", &ink, &n));
    for ask in [Ask::Mute(false), Ask::Deafen(false)] {
        assert!(all.iter().any(|(_, a)| *a == Action::Voice(ask.clone())));
    }
}

#[test]
fn an_empty_room_says_so_and_a_full_one_fits() {
    let ink = Ink::new().unwrap();
    let empty = app(&ink, 0);
    let n = view::card(&Cx::new(&empty, 0, &ink), &card());
    let l = look("card-empty", &ink, &n);
    assert!(texts(&n, &l).iter().any(|s| s == "Bạn chưa vào phòng thoại nào"));
    assert!(!actions(&n, &l).iter().any(|(_, a)| matches!(a, Action::Voice(_))));
    let full = app(&ink, 9);
    let n = view::card(&Cx::new(&full, 0, &ink), &card());
    look("card-9", &ink, &n);
}

fn guide(wizard: Wizard) -> Settings {
    Settings { tab: Tab::Pill, discord: Wizard { open: true, ..wizard }, ..Settings::default() }
}

fn shown(ink: &Ink, app: &App, s: &Settings, name: &str) -> (Vec<Action>, Vec<String>) {
    let n = settings(&Cx::new(app, 0, ink), s);
    let l = look(name, ink, &n);
    (actions(&n, &l).into_iter().map(|(_, a)| a).collect(), texts(&n, &l))
}

#[test]
fn the_guide_opens_the_right_pages_and_connects_only_with_an_id() {
    let ink = Ink::new().unwrap();
    let app = app(&ink, 0);
    let connect = Action::Settings(Do::Discord(Discord::Connect));
    let site = Action::Url("https://discord.com/developers/applications?new_application=true".into());
    let oauth = Action::Url(format!("https://discord.com/developers/applications/{ID}/oauth2"));
    let (acts, _) = shown(&ink, &app, &guide(Wizard::default()), "guide");
    assert!(acts.contains(&site) && acts.contains(&Action::Copy("http://127.0.0.1".into())));
    let (acts, texts) = shown(&ink, &app, &guide(Wizard { client_id: "12ab".into(), ..Wizard::default() }), "guide-wrong");
    assert!(!acts.contains(&connect) && !acts.iter().any(|a| matches!(a, Action::Url(u) if u.contains("oauth2") || u.is_empty())));
    assert!(texts.iter().any(|s| s.contains("17 đến 20")));
    let (acts, _) = shown(&ink, &app, &guide(Wizard { client_id: ID.into(), ..Wizard::default() }), "guide-id");
    assert!(acts.contains(&connect) && acts.contains(&oauth));
    let waiting = guide(Wizard { client_id: ID.into(), pending: Some(1), ..Wizard::default() });
    let (acts, texts) = shown(&ink, &app, &waiting, "guide-waiting");
    assert!(!acts.contains(&connect) && acts.contains(&Action::Settings(Do::Discord(Discord::CancelAttempt))));
    assert!(texts.iter().any(|s| s.contains("Authorize")));
    assert!(acts.contains(&Action::Sys(Sys::Discord)));
    let named = guide(Wizard { client_id: ID.into(), pending: Some(1), account: "Minh".into(), ..Wizard::default() });
    let (_, texts) = shown(&ink, &app, &named, "guide-waiting-named");
    assert!(texts.iter().any(|s| s.contains("Authorize") && s.contains("Minh")));
    let refused = Wizard { client_id: ID.into(), error: Some(Fault::NoAccess), account: "Minh".into(), ..Wizard::default() };
    let (acts, texts) = shown(&ink, &app, &guide(refused), "guide-wrong-account");
    assert!(texts.iter().any(|s| s.contains("Minh") && s.contains("App Testers")));
    assert!(acts.contains(&Action::Url(format!("https://discord.com/developers/applications/{ID}/information"))));
}

#[test]
fn every_fault_and_state_has_its_text_in_both_languages() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 0);
    for english in [false, true] {
        lang::set_english(english);
        for fault in [Fault::NotRunning, Fault::Refused, Fault::AppSetup, Fault::NoAccess, Fault::NoAnswer, Fault::Closed, Fault::TooMany, Fault::Code(1001), Fault::Offline, Fault::Storage, Fault::Subscribe, Fault::Leave, Fault::Other] {
            let s = guide(Wizard { client_id: ID.into(), error: Some(fault), ..Wizard::default() });
            let (_, texts) = shown(&ink, &app, &s, &format!("guide-{fault:?}-{english}"));
            assert!(texts.iter().any(|t| *t == fault.text()), "{fault:?}");
        }
        let page = Settings { tab: Tab::Pill, ..Settings::default() };
        let mut seen = vec![];
        for (name, link) in [
            ("ready", Link::Ready { id: "1".into(), account: "Minh".into() }),
            ("waiting", Link::WaitingForDiscord),
            ("connecting", Link::Connecting),
            ("sign-in", Link::NeedsSignIn),
            ("failed", Link::Failed(Fault::AppSetup)),
        ] {
            app.discord.link = link;
            seen.push(shown(&ink, &app, &page, &format!("row-{name}-{english}")).1);
        }
        seen.dedup();
        assert_eq!(seen.len(), 5, "each state looks different");
    }
    lang::set_english(false);
}

#[test]
fn the_privacy_page_lists_discord_only_while_it_is_on() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 0);
    let page = Settings { tab: Tab::Privacy, ..Settings::default() };
    let listed = |app: &App| shown(&ink, app, &page, "privacy").1.iter().any(|s| s.contains("cdn.discordapp.com"));
    assert!(listed(&app));
    app.config.discord.enabled = false;
    assert!(!listed(&app));
}

#[test]
fn floating_leaves_the_bar_and_grows_with_the_people() {
    let ink = Ink::new().unwrap();
    for (shape, edge) in [(Shape::Floating, Edge::Top), (Shape::Notch, Edge::Bottom), (Shape::Floating, Edge::Left)] {
        let mut app = app(&ink, 3);
        (app.config.pill.shape, app.config.bar.position) = (shape, edge);
        app.config.bar.left = vec!["discord".into()];
        assert!(on_bar(&app, &ink).is_some());
        app.config.discord.floating = Some([300, 200]);
        assert_eq!(on_bar(&app, &ink), None);
        let f = frames::voice_float(&Cx::new(&app, 0, &ink));
        assert!(f.rect.w < f.rect.h && (f.rect.x, f.rect.y) == (0.0, 0.0), "{:?}", f.rect);
        assert!(f.content.sort.is_none() && f.content.on.contains(&(Gesture::Enter, Action::VoiceEnter)));
        assert!(!frames::is_clear(&f.fill));
        look(&format!("float-{shape:?}-{edge:?}"), &ink, &f.content.fill(f.fill).radius(f.radius[0]));
    }
}

#[test]
fn the_bubble_shows_everyone_and_who_is_talking() {
    let ink = Ink::new().unwrap();
    let bubble = |app: &App| frames::voice_float(&Cx::new(app, 0, &ink));
    let one = bubble(&app(&ink, 1)).rect;
    assert_eq!(one.w, one.h, "alone it is round");
    let mut last = one.h;
    for n in [2, 5, 9] {
        let mut app = app(&ink, n);
        app.discord.room.as_mut().unwrap().people[0].speaking = true;
        let f = bubble(&app);
        assert!(f.rect.w == one.w && f.rect.h > last, "{:?}", f.rect);
        last = f.rect.h;
        look(&format!("bubble-{n}"), &ink, &f.content.fill(f.fill).radius(f.radius[0]));
    }
    // More than the screen has room for.
    let mut app = app(&ink, 9);
    let people = &mut app.discord.room.as_mut().unwrap().people;
    for i in 0..60 {
        let mut p = people[0].clone();
        p.id = (500 + i).to_string();
        people.push(p);
    }
    let cx = Cx::new(&app, 0, &ink);
    let f = frames::voice_float(&cx);
    assert!(f.rect.h <= cx.screen_h() * 0.7 && f.rect.h > last, "{:?}", f.rect);
}

#[test]
fn the_card_opens_beside_the_floating_item() {
    let ink = Ink::new().unwrap();
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        let mut app = app(&ink, 3);
        app.config.bar.position = edge;
        app.config.discord.floating = Some([300, 200]);
        let cx = Cx::new(&app, 0, &ink);
        let (w, h) = (cx.screen_w(), cx.screen_h());
        let pop = |x: f32, y: f32| frames::pop(&cx, &Place::Card(card()), w, RectF { x, y, w: 90.0, h: 34.0 }).unwrap().rect;
        let r = pop(10.0, h * 0.5);
        assert_eq!((r.x, r.y + r.h * 0.5), (108.0, h * 0.5 + 17.0), "{edge:?}: right beside it, same middle");
        let r = pop(w - 100.0, h * 0.5);
        assert_eq!(r.x + r.w, w - 108.0, "{edge:?}: on the inner side at the right edge");
        for y in [0.0, h - 34.0] {
            let r = pop(10.0, y);
            assert!(r.y >= 14.0 && r.y + r.h <= h - 14.0, "{edge:?}: {r:?}");
        }
    }
}

#[test]
fn only_the_floating_card_offers_the_way_back() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink, 3);
    for floating in [None, Some([1, 1])] {
        app.config.discord.floating = floating;
        let n = view::card(&Cx::new(&app, 0, &ink), &card());
        let l = look(&format!("card-float-{}", floating.is_some()), &ink, &n);
        assert_eq!(actions(&n, &l).contains(&(Gesture::Click, Action::VoiceDock)), floating.is_some());
    }
}
