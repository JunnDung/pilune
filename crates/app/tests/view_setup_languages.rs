//! The setup window in every language. The active language is global, so this test has its own program.
#[path = "../../setup/src/view.rs"]
mod setup_view;

use pilune_core::lang;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, save_png};
use setup_view::{Action, Model, Phase};

fn check(name: &str, n: &Node<Action>, l: &Laid, labels: &mut Vec<String>) {
    let (r, (w, h)) = (l.rect, setup_view::SIZE);
    assert!(r.x >= -0.5 && r.y >= -0.5 && r.x + r.w <= w + 0.5 && r.y + r.h <= h + 0.5, "{name}: {:?} {r:?}", n.label);
    labels.extend(n.label.as_ref().map(|s| s.to_string()));
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(n, l)| check(name, n, l, labels));
    }
}

#[test]
fn setup_fits_and_offers_every_language() {
    let ink = Ink::new().unwrap();
    let logo = setup_view::logo();
    for (code, native) in lang::all() {
        lang::set(code);
        assert_eq!(lang::code(), code);
        for (state, phase, old, languages) in [
            ("ready", Phase::Ready, None, false),
            ("update", Phase::Ready, Some("0.2.0".to_owned()), false),
            ("languages", Phase::Ready, None, true),
            ("working", Phase::Installing(1), None, true),
            ("done", Phase::Done(None), None, true),
            ("picking", Phase::Picking, None, true),
            ("error", Phase::Error("pilune.exe".into()), None, false),
        ] {
            let name = format!("installer-{code}-{state}");
            let model = Model {
                phase,
                old,
                autostart: true,
                install_dir: r"C:\Users\ban\AppData\Local\Programs\Pilune".into(),
                version: "0.2.1".into(),
                languages,
            };
            let node = setup_view::view(&model, &logo);
            let laid = layout(&ink, &node, setup_view::SIZE.0, setup_view::SIZE.1);
            let mut labels = Vec::new();
            check(&name, &node, &laid, &mut labels);
            match state {
                "languages" => assert!(lang::all().all(|l| labels.iter().any(|s| s == l.1)), "{name}: {labels:?}"),
                "ready" | "update" | "error" => assert!(labels.iter().any(|s| s.ends_with(native)), "{name}: {labels:?}"),
                _ => assert!(!labels.iter().any(|s| s.ends_with(native)), "{name}: {labels:?}"),
            }
            if let Some(dir) = std::env::var_os("PILUNE_OUT") {
                save_png(&paint(&ink, &node, &laid, 1.0), &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
            }
        }
    }
}
