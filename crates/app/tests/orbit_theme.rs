use pilune::frames;
use pilune::view::{Cluster, Cx};
use pilune_core::look::{Brightness, Material};
use pilune_core::msg::ControlPage;
use pilune_core::sample;
use pilune_ui::{Ink, hit, layout, sample_pic};

#[test]
fn orbit_styling_is_opt_in_and_keeps_the_network_hover_round() {
    let ink = Ink::new().unwrap();
    let mut app = sample::control(&|name| sample_pic(&ink, name), ControlPage::Main);
    app.open = None;
    app.config.bar.left = vec!["network".into()];
    app.config.bar.right.clear();
    app.config.appearance.material = Material::Solid;
    for (name, brightness, orbit) in [
        ("deep-tide", Brightness::Dark, false),
        ("orbit", Brightness::Light, false),
        (" orbit ", Brightness::Dark, true),
    ] {
        app.config.appearance.theme = name.into();
        app.config.appearance.brightness = brightness;
        app.themes[0] = app.themes[0].with(&app.look());
        let cx = Cx::new(&app, 0, &ink);
        assert_eq!(cx.orbit(), orbit);
        if orbit {
            let (bar, positions) = frames::bar(&cx, 1920.0);
            let (_, rect) = positions.iter().find(|(c, _)| *c == Cluster::Widget("network")).unwrap();
            let network = bar.iter().find(|f| f.rect == *rect).unwrap();
            let laid = layout(&ink, &network.content, rect.w, rect.h);
            let tree = hit::build(&network.content, &laid, (0., 0.), &Default::default());
            let target = hit::at(&tree, rect.w / 2., rect.h / 2.).unwrap();
            assert!(target.hover.is_some() && target.radius >= rect.h / 2. - 0.5);
        }
    }
}
