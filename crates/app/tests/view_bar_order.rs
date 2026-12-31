use pilune::{
    frames,
    view::{self, Cx},
};
use pilune_core::msg::{Action, Msg};
use pilune_core::sample;
use pilune_core::settings::{Do, Tab};
use pilune_ui::{Ink, layout, sample_pic};

#[test]
fn every_page_fills_a_window_of_any_size() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    use pilune_core::config::UiSize::{ExtraLarge, Large, Medium, Small};
    for dpi in [1.0, 1.25, 1.5, 2.0] {
        for ui in [Small, Medium, Large, ExtraLarge] {
            let scale = dpi * ui.factor();
            for px in [
                (480, 320),
                (800, 540),
                (1908, 1134),
                (950, 1134),
                (1130, 560),
                (3800, 2000),
            ] {
                let (size, scale) = view::settings::fit_window(px, scale);
                assert!(
                    (size.0 * scale - px.0 as f32).abs() < 0.1
                        && (size.1 * scale - px.1 as f32).abs() < 0.1
                );
                assert!(size.0 >= 899.9 && size.1 >= 399.9, "{size:?}");
                for tab in Tab::ALL_WITH_HELLO {
                    for arrange in [false, true] {
                        app.on(1, Msg::Do(0, Action::Settings(Do::Open(tab))));
                        app.on(2, Msg::Do(0, Action::Settings(Do::Arrange(arrange))));
                        app.settings.as_mut().unwrap().window = Some(size);
                        let f = frames::settings(
                            &Cx::new(&app, 0, &ink),
                            app.settings.as_ref().unwrap(),
                        );
                        let l = layout(&ink, &f.content, f.rect.w, f.rect.h);
                        assert_eq!((f.rect.w, f.rect.h), size, "{tab:?}");
                        assert!(
                            (l.rect.w - size.0).abs() < 0.1 && (l.rect.h - size.1).abs() < 0.1,
                            "{tab:?}: {:?}",
                            l.rect
                        );
                        let page = l.kids[1].rect;
                        assert!((page.x + page.w - size.0).abs() < 0.1, "{tab:?}: {page:?}");
                    }
                }
            }
        }
    }
}
#[test]
fn pictures() {
    let Some(dir) = std::env::var_os("PILUNE_OUT") else {
        return;
    };
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    use pilune_core::look::{
        Brightness::{Dark, Light},
        Material::{LiquidGlass, Solid},
    };
    for (tag, mode, mat, px) in [
        ("dark", Dark, Solid, (480, 320)),
        ("light", Light, Solid, (1908, 1134)),
        ("glass", Dark, LiquidGlass, (900, 400)),
    ] {
        app.on(0, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
        app.on(0, Msg::Do(0, Action::Settings(Do::SetMaterial(mat))));
        let (size, _) = view::settings::fit_window(px, 1.25);
        for (tab, arrange) in [
            (Tab::Tiles, true),
            (Tab::Widgets, true),
            (Tab::Bar, true),
            (Tab::Bar, false),
            (Tab::Pill, true),
            (Tab::Look, false),
            (Tab::Walls, false),
            (Tab::Sort, false),
            (Tab::Hello, false),
        ] {
            app.on(1, Msg::Do(0, Action::Settings(Do::Open(tab))));
            app.on(2, Msg::Do(0, Action::Settings(Do::Arrange(arrange))));
            app.settings.as_mut().unwrap().window = Some(size);
            let f = frames::settings(&Cx::new(&app, 0, &ink), app.settings.as_ref().unwrap());
            let n = f.content.clone().fill(f.fill.clone());
            let l = layout(&ink, &n, f.rect.w, f.rect.h);
            let name = format!("{tag}-{tab:?}-{arrange}.png");
            pilune_ui::save_png(
                &pilune_ui::paint(&ink, &n, &l, 1.0),
                &std::path::Path::new(&dir).join(name),
            )
            .unwrap();
        }
    }
}
