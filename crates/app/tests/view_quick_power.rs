use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::msg::{Action, Menu, Msg, Place, Sys};
use pilune_core::sample;
use pilune_ui::node::{Kind, Node, row};
use pilune_ui::{Ink, layout, paint, sample_pic, save_png};

fn actions(n: &Node<Action>, out: &mut Vec<Action>) {
    out.extend(n.on.iter().map(|(_, a)| a.clone()));
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().for_each(|c| actions(c, out));
    }
}

fn found(n: &Node<Action>) -> Vec<Action> {
    let mut out = vec![];
    actions(n, &mut out);
    out
}

#[test]
fn the_quick_menu_has_the_power_actions() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    let menu = |app: &App| view::menu(&Cx::new(app, 0, &ink), &Menu::Windows);
    let power = |app: &App| {
        let all = [
            Sys::Sleep,
            Sys::Hibernate,
            Sys::SignOut,
            Sys::Restart,
            Sys::ShutDown,
        ];
        found(&menu(app))
            .into_iter()
            .filter_map(|a| {
                if let Action::Sys(s) = a {
                    Some(s)
                } else {
                    None
                }
            })
            .filter(|s| all.contains(s))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        power(&app),
        [Sys::Sleep, Sys::SignOut, Sys::Restart, Sys::ShutDown],
        "no Hibernate when Windows has it off"
    );
    app.can_hibernate = true;
    assert_eq!(
        power(&app),
        [
            Sys::Sleep,
            Sys::Hibernate,
            Sys::SignOut,
            Sys::Restart,
            Sys::ShutDown
        ]
    );
    let calm = menu(&app);
    app.on(1, Msg::Do(0, Action::Open(Place::Menu(Menu::Windows))));
    app.on(2, Msg::Do(0, Action::Sys(Sys::ShutDown)));
    let asked = menu(&app);
    let size = |n: &Node<Action>| layout(&ink, n, 600.0, 900.0).rect.h;
    assert_eq!(size(&calm), size(&asked), "nothing moves under the pointer");
    assert_eq!(power(&app).len(), 5);
    let Some(dir) = std::env::var_os("PILUNE_OUT") else {
        return;
    };
    let n = row([calm, asked])
        .gap(24.0)
        .pad(20.0, 20.0, 20.0, 20.0)
        .bg(pilune_core::color::Color::rgb(0x35506e));
    let l = layout(&ink, &n, 900.0, 900.0);
    save_png(
        &paint(&ink, &n, &l, 1.5),
        &std::path::Path::new(&dir).join("quick-menu.png"),
    )
    .unwrap();
}
