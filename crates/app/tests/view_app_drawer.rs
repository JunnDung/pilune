//! Offline view tests for the app drawer page and drop target.
use pilune::frames;
use pilune::view::{self, Cx};
use pilune_core::{
    app::App,
    config::{Edge, PillPage, Shape},
    lang,
    msg::{Action, Msg, Page, Place},
    sample,
    settings::Do,
};
use std::rc::Rc;
use pilune_ui::{Ink, hit, layout, node::Node, save_png};

const WIN: pilune_core::data::WindowId = 42;

fn drawer_app(ink: &Rc<Ink>) -> App {
    let mut app = sample::coding(&|name| pilune_ui::sample_pic(ink, name));
    const APP: &str = "chrome.exe";
    app.config.pill.pages.clear();
    app.config.pill.pages.push(PillPage {
        id: format!("app:{APP}"),
        name: "Chrome".into(),
        ..Default::default()
    });
    app.on(0, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
    app.on(1, Msg::Do(0, Action::Settings(Do::PillPage(1))));
    app.on(
        2,
        Msg::Event(pilune_core::msg::Event::DrawerMoveStart {
            window: WIN,
            app_id: APP.into(),
        }),
    );
    app.on(3, Msg::Event(pilune_core::msg::Event::DrawerOverPanel(true)));
    app.on(
        4,
        Msg::Event(pilune_core::msg::Event::DrawerDropped {
            window: WIN,
            in_panel: true,
        }),
    );
    app.on(
        5,
        Msg::Event(pilune_core::msg::Event::DrawerPlaced {
            window: WIN,
            min_w: 720,
            min_h: 480,
        }),
    );
    app.on(
        6,
        Msg::Do(
            0,
            Action::DrawerBody(
                0,
                pilune_core::data::Rect {
                    x: 0,
                    y: 0,
                    w: 720,
                    h: 480,
                },
            ),
        ),
    );
    app
}

fn frame(app: &mut App, ink: &Rc<Ink>, page: usize) -> pilune_ui::Frame<Action> {
    app.pill_page = page;
    frames::pill(&Cx::new(app, 0, ink), 1920.).remove(0)
}

fn check(ink: &Rc<Ink>, name: &str, n: &Node<Action>) {
    let l = layout(ink, n, 1400., 1800.);
    if let Some(path) = std::env::var_os("PILUNE_OUT") {
        let dir = std::path::Path::new(&path);
        std::fs::create_dir_all(dir).unwrap();
        save_png(&pilune_ui::paint(ink, n, &l, 1.), &dir.join(format!("{name}.png"))).unwrap();
    }
    let tree = hit::build(n, &l, (0., 0.), &Default::default());
    let mut checked = 0;
    for t in &tree.targets {
        let Some(label) = &t.label else { continue };
        if !t.is_clickable() {
            continue;
        }
        let (x, y) = (t.rect.x + t.rect.w * 0.5, t.rect.y + t.rect.h * 0.5);
        assert!(hit::rect_contains(l.rect, x, y), "{name} {label}");
        checked += 1;
    }
    assert!(checked > 0, "{name} has no click targets");
}

#[test]
fn app_page_width_and_drop_area() {
    let ink = Ink::new().unwrap();
    for en in [false, true] {
        lang::set_english(en);
        let mut app = drawer_app(&ink);
        let f_home = frame(&mut app, &ink, 0);
        let laid_home = layout(&ink, &f_home.content, 1400., 1800.);
        assert!((laid_home.rect.w - 438.0).abs() < 1.0);
        check(&ink, if en { "en-drop" } else { "vi-drop" }, &f_home.content);

        let mut app2 = drawer_app(&ink);
        let f_app = frame(&mut app2, &ink, 1);
        let cx = Cx::new(&app2, 0, &ink);
        assert!(view::panel_width(&cx) > 438.5);
        check(&ink, if en { "en-app" } else { "vi-app" }, &f_app.content);
    }
    lang::set_english(false);
}

#[test]
fn empty_app_page_and_settings_strip() {
    let ink = Ink::new().unwrap();
    let mut app = sample::coding(&|name| pilune_ui::sample_pic(&ink, name));
    app.config.pill.pages.clear();
    app.config.pill.pages.push(PillPage {
        id: "app:notepad.exe".into(),
        name: "Notepad".into(),
        ..Default::default()
    });
    app.on(0, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
    app.on(1, Msg::Do(0, Action::Settings(Do::PillPage(1))));
    check(&ink, "empty-app-page", &frame(&mut app, &ink, 1).content);

    app.on(10, Msg::Do(0, Action::Settings(Do::Open(pilune_core::settings::Tab::Pill))));
    app.on(11, Msg::Do(0, Action::Settings(Do::AppPages)));
    let s = app.settings.as_ref().expect("settings open");
    assert!(s.app_pick);
    let n = pilune::view::settings::settings(&Cx::new(&app, 0, &ink), s);
    check(&ink, "settings-app-strip", &n);
}

#[test]
fn shapes_and_edges() {
    let ink = Ink::new().unwrap();
    for shape in [Shape::Floating, Shape::Notch] {
        for edge in [Edge::Top, Edge::Bottom] {
            let mut app = drawer_app(&ink);
            app.config.pill.shape = shape;
            app.config.bar.position = edge;
            let tag = format!("{shape:?}-{edge:?}");
            check(&ink, &tag, &frame(&mut app, &ink, 1).content);
        }
    }
}
#[test]
fn drawer_gallery() {
    use pilune_core::look::{Brightness::{Dark, Light}, Material::{Solid, LiquidGlass}};
    let ink = Ink::new().unwrap();
    let render = |name: &str, mut frame: pilune_ui::Frame<Action>| {
        if frame.content.fill.is_none() {
            frame.content.fill = Some(frame.fill);
        }
        check(&ink, name, &frame.content);
    };
    for (language, english) in [("vi", false), ("en", true)] {
        lang::set_english(english);
        for (theme, mode, material) in [("dark", Dark, Solid), ("light", Light, Solid), ("glass", Dark, LiquidGlass)] {
            let mut app = drawer_app(&ink);
            app.on(10, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
            app.on(11, Msg::Do(0, Action::Settings(Do::SetMaterial(material))));
            let tag = format!("{language}-{theme}");
            render(&format!("{tag}-page"), frame(&mut app, &ink, 1));
            app.on(12, Msg::Do(0, Action::DrawerReturn));
            render(&format!("{tag}-empty"), frame(&mut app, &ink, 1));
            let mut apps = sample::app(&|name| pilune_ui::sample_pic(&ink, name)).apps;
            apps[0].id = "chrome.exe".into();
            apps[0].name = "Chrome".into();
            apps[0].icon = None;
            apps[0].windows[0].title = "Pilune — Chrome".into();
            app.on(13, Msg::Event(pilune_core::msg::Event::Apps(apps)));
            render(&format!("{tag}-choose"), frame(&mut app, &ink, 1));
            app.on(13, Msg::Do(0, Action::Settings(Do::Open(pilune_core::settings::Tab::Pill))));
            app.on(14, Msg::Do(0, Action::Settings(Do::AppPages)));
            let cx = Cx::new(&app, 0, &ink);
            render(&format!("{tag}-settings"), frames::settings(&cx, app.settings.as_ref().unwrap()));
            app.on(15, Msg::Do(0, Action::Settings(Do::AppPages)));
            assert!(!app.settings.as_ref().unwrap().app_pick);
        }
    }
    lang::set_english(false);
}
