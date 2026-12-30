use pilune::frames;
use pilune::view::{Cluster, Cx};
use pilune_core::app::App;
use pilune_core::config::{Config, Edge, PillEdge};
use pilune_core::data::{Battery, MonitorInfo, Net, Rect, Saved, TrayIcon, Volume};
use pilune_core::look::Material;
use pilune_core::msg::{Action, Menu, Place};
use pilune_ui::hit::{self, HitTree, Target};
use pilune_ui::node::Gesture;
use pilune_ui::win::tip_layout_at_edge;
use pilune_ui::{Frame, Ink, RectF, layout};

const STATUS_PARTS: [&str; 5] = ["input", "wifi", "sound", "battery_percent", "battery"];

fn status_app(edge: Edge, scale: f32, height: i32, theme: &str) -> App {
    let mut config = Config::default();
    config.bar.position = edge;
    config.bar.height = 42;
    config.bar.width = 52;
    config.bar.gap = 8;
    config.bar.right.push("status".into());
    config.pill.edge = if edge == Edge::Top { PillEdge::Bottom } else { PillEdge::Top };
    config.clock.two_lines = true;
    config.appearance.theme = theme.into();
    config.appearance.material = Material::Solid;

    let mut app = App::new(config, Saved::default());
    app.monitors = vec![MonitorInfo { rect: Rect { x: 0, y: 0, w: 1366, h: height }, scale, hz: 60 }];
    app.net = Net::Wifi(4);
    app.volume = Volume { level: 50, muted: false };
    app.battery = Some(Battery { percent: 84, charging: false });
    app.keyboard = Some("FA".into());
    app
}

fn status_frame(app: &App, ink: &Ink) -> Frame<Action> {
    let cx = Cx::new(app, 0, ink);
    let (frames, clusters) = frames::bar(&cx, cx.screen_w());
    let (_, rect) = clusters.iter().find(|(kind, _)| *kind == Cluster::Status).expect("status cluster");
    frames.into_iter().find(|frame| frame.rect == *rect).expect("status frame")
}

fn status_part<'a>(tree: &'a HitTree<Action>, id: &str) -> &'a Target<Action> {
    tree.targets
        .iter()
        .find(|target| {
            matches!(target.gesture(Gesture::Right),
                Some(Action::Open(Place::Menu(Menu::StatusIcon(part)))) if *part == id)
        })
        .unwrap_or_else(|| panic!("no status hit target for {id}"))
}

fn center(rect: RectF) -> (f32, f32) {
    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

fn contains(outer: RectF, inner: RectF) -> bool {
    const TOLERANCE: f32 = 0.1;
    inner.x >= outer.x - TOLERANCE
        && inner.y >= outer.y - TOLERANCE
        && inner.x + inner.w <= outer.x + outer.w + TOLERANCE
        && inner.y + inner.h <= outer.y + outer.h + TOLERANCE
}

fn physical_bounds(rect: RectF, scale: f32) -> RectF {
    // The renderer snaps both edges to physical pixels.
    RectF {
        x: (rect.x * scale).round(),
        y: (rect.y * scale).round(),
        w: ((rect.x + rect.w) * scale).round() - (rect.x * scale).round(),
        h: ((rect.y + rect.h) * scale).round() - (rect.y * scale).round(),
    }
}

#[test]
fn adjacent_status_indicators_keep_separate_hover_plates_and_actions() {
    let ink = Ink::new().expect("offscreen WIC painter");
    for theme in ["deep-tide", "wallpaper"] {
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            for (scale, percent, width) in [(1.0, 9, 52), (1.2, 80, 58), (1.25, 84, 60), (1.5, 100, 52), (2.0, 84, 60)] {
                let mut app = status_app(edge, scale, 900, theme);
                app.battery.as_mut().unwrap().percent = percent;
                app.config.bar.width = width;
                let frame = status_frame(&app, &ink);
                let laid = layout(&ink, &frame.content, frame.rect.w, frame.rect.h);
                let tree = hit::build(&frame.content, &laid, (frame.rect.x, frame.rect.y), &Default::default());
                let mut plates = Vec::new();
                for id in STATUS_PARTS {
                    let target = status_part(&tree, id);
                    let (x, y) = center(target.rect);
                    let clicked = hit::at(&tree, x, y).expect("pointer is on the status indicator");
                    assert_eq!(clicked.id, target.id, "{theme}, {edge:?}, {id}: wrong hit target");
                    let action = if id == "input" { Action::NextKeyboard } else { Action::StatusClick };
                    assert_eq!(clicked.gesture(Gesture::Click), Some(&action));
                    assert!(target.hover.is_some(), "{theme}, {edge:?}, {id}: missing hover paint");

                    let hover = target.hover_rect();
                    assert!(hover.w > 0.0 && hover.h > 0.0);
                    assert!(contains(frame.rect, hover), "{theme}, {edge:?}, {id}: hover outside status frame");
                    assert!(hit::rect_contains(hover, x, y), "{theme}, {edge:?}, {id}: off-center hover");
                    plates.push((id, physical_bounds(hover, scale)));
                }
                for (i, (id, first)) in plates.iter().enumerate() {
                    for (neighbor, second) in &plates[i + 1..] {
                        assert!(
                            hit::rect_intersect(*first, *second).is_none(),
                            "{theme}, {edge:?}, {scale}×, {percent}%: {id} and {neighbor} hover plates overlap: {first:?}, {second:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn scrolling_vertical_status_clips_hover_and_routes_the_visible_indicator() {
    let ink = Ink::new().expect("offscreen WIC painter");
    for edge in [Edge::Left, Edge::Right] {
        let mut app = status_app(edge, 1.25, 400, "deep-tide");
        app.tray_pinned = (1..=12).map(|id| TrayIcon {
            id,
            key: id.to_string(),
            app: "Sample tray".into(),
            tip: format!("Sample tray icon {id}"),
            icon: None,
            can_kill: false,
        }).collect();
        let frame = status_frame(&app, &ink);
        let laid = layout(&ink, &frame.content, frame.rect.w, frame.rect.h);
        let offset = (frame.rect.x, frame.rect.y);
        let before = hit::build(&frame.content, &laid, offset, &Default::default());
        let hidden = status_part(&before, "battery");
        let clip = hidden.clip.expect("scrolled child gets viewport clip");
        let (x, y) = center(hidden.rect);
        assert!(!hit::rect_contains(clip, x, y), "{edge:?}: fixture must start with the battery offscreen");
        assert!(hit::at(&before, x, y).is_none_or(|target| target.id != hidden.id));

        let scroller = before.targets.iter().find(|target| target.scroll_max > 0.0).expect("status scrollbar");
        let after = hit::build(
            &frame.content,
            &laid,
            offset,
            &[(scroller.scroll_key.expect("status scroll key"), scroller.scroll_max)].into(),
        );
        let visible = status_part(&after, "battery");
        let clip = visible.clip.expect("viewport clip after scrolling");
        let drawn = hit::rect_intersect(visible.hover_rect(), clip).expect("battery hover is visible");
        assert!(contains(frame.rect, drawn), "{edge:?}: clipped hover escaped the status frame");
        let (x, y) = center(drawn);
        assert_eq!(hit::at(&after, x, y).map(|target| target.id), Some(visible.id));
        assert_eq!(visible.gesture(Gesture::Click), Some(&Action::StatusClick));
    }
}

#[test]
fn tooltips_open_inward_with_margins_and_wrap_long_labels() {
    let _ink = Ink::new().expect("offscreen WIC painter");
    let bounds = RectF { x: -180.0, y: 75.0, w: 400.0, h: 270.0 };
    let margin = RectF { x: bounds.x + 6.0, y: bounds.y + 6.0, w: bounds.w - 12.0, h: bounds.h - 12.0 };
    let long = "Switch the Windows keyboard to the next configured input language with Win and Space. ".repeat(5);
    for (edge, x, y) in [
        (Edge::Top, bounds.x + 2.0, bounds.y + 2.0),
        (Edge::Bottom, bounds.x + bounds.w - 30.0, bounds.y + bounds.h - 30.0),
        (Edge::Left, bounds.x + 2.0, bounds.y + bounds.h - 30.0),
        (Edge::Right, bounds.x + bounds.w - 30.0, bounds.y + 2.0),
    ] {
        let anchor = RectF { x, y, w: 28.0, h: 28.0 };
        for (label, lines) in [("Volume", 1), ("Keyboard\nWindows input language", 3), (long.as_str(), 3)] {
            let (tip, style) = tip_layout_at_edge(label, anchor, bounds, edge);
            assert_eq!(style.lines, lines, "{edge:?}: unexpected tooltip wrapping");
            assert!(tip.w > 0.0 && tip.h > 0.0);
            assert!(contains(margin, tip), "{edge:?}: {tip:?} exceeds bounds with margins {margin:?}");
            let inward = match edge {
                Edge::Top => tip.y >= anchor.y + anchor.h,
                Edge::Bottom => tip.y + tip.h <= anchor.y,
                Edge::Left => tip.x >= anchor.x + anchor.w,
                Edge::Right => tip.x + tip.w <= anchor.x,
            };
            assert!(inward, "{edge:?}: tooltip {tip:?} overlaps or opens outside anchor {anchor:?}");
        }
    }
}
