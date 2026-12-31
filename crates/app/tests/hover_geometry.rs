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
                // Exercise compact and full-size targets at fractional DPI.
                app.config.bar.height = if width < 58 { 34 } else { 42 };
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

#[test]
fn bottom_dock_tip_anchors_to_the_visible_slot_at_rest_and_at_medium_zoom() {
    use pilune_core::config::Magnify;
    use pilune_core::dock::Dock;
    use pilune_core::sample;
    use pilune_ui::Laid;
    use pilune_ui::node::{Key, Kind, Node};

    fn bitmap_top(node: &Node<Action>, laid: &Laid, icon_key: Key) -> Option<(f32, f32)> {
        let (Kind::Row(children) | Kind::Col(children) | Kind::Stack(children)) = &node.kind else {
            return None;
        };
        let mut children = children.iter().zip(&laid.kids);
        if node.key == Some(icon_key) {
            let (_, bitmap) = children.find(|(child, _)| matches!(child.kind, Kind::Pic(_)))?;
            let (zoom, pivot) = node.zoom.map_or((1.0, laid.rect.y), |zoom| {
                (zoom.by, laid.rect.y + zoom.y)
            });
            return Some((pivot + (bitmap.rect.y - pivot) * zoom, zoom));
        }
        children.find_map(|(child, slot)| bitmap_top(child, slot, icon_key))
    }

    const APP_ID: &str = "vscode";
    const SCALE: f32 = 1.25;
    let ink = Ink::new().expect("offscreen WIC painter");
    let mut app = sample::app(&|name| pilune_ui::sample_pic(&ink, name));
    app.config.bar.position = Edge::Bottom;
    app.config.bar.height = 42;
    app.config.bar.icon_size = 26;
    app.config.bar.icon_spacing = 14;
    app.config.bar.left = vec!["apps".into()];
    app.config.bar.right = vec!["status".into()];
    app.config.pill.edge = PillEdge::Top;
    app.config.dock.magnify = Magnify::Medium;
    app.config.dock.labels = false;
    app.config.apps.pinned = Some(vec![APP_ID.into()]);
    app.monitors[0].scale = SCALE;
    app.dock = None;
    app.apps.iter_mut().find(|entry| entry.id == APP_ID)
        .expect("sample pinned app").windows.clear();

    let mut pointer = None;
    for magnified in [false, true] {
        app.dock = pointer.map(|x| Dock { monitor: 0, x: Some(x) });
        let cx = Cx::new(&app, 0, &ink);
        let bounds = RectF { x: 0.0, y: 0.0, w: cx.screen_w(), h: cx.screen_h() };
        let (frames, clusters) = frames::bar(&cx, bounds.w);
        let (_, island) = clusters.iter().find(|(cluster, _)| *cluster == Cluster::Apps)
            .expect("visible dock island");
        let dock = frames.iter().find(|frame| frame.id == Key::of("dock")).expect("dock frame");
        let laid = layout(&ink, &dock.content, dock.rect.w, dock.rect.h);
        let tree = hit::build(&dock.content, &laid, (dock.rect.x, dock.rect.y), &Default::default());
        let target = tree.targets.iter().find(|target| {
            matches!(target.gesture(Gesture::Click), Some(Action::AppClick(id)) if id == APP_ID)
        }).expect("pinned app hit target");
        assert!(target.tip, "a pinned app without open windows shows its name");
        assert_eq!(target.rect.y, dock.rect.y, "the full dock hit area must remain available");
        assert!(target.rect.y + 16.0 < island.y, "fixture needs unused expansion space");
        let (x, y) = center(target.rect);
        assert_eq!(hit::at(&tree, x, y).map(|target| target.id), Some(target.id));

        let (top, zoom) = bitmap_top(&dock.content, &laid, Key::at("app", APP_ID))
            .expect("app bitmap in the dock");
        let icon_top = dock.rect.y + top;
        assert_eq!(zoom > 1.0, magnified, "fixture must exercise both icon states");
        assert_eq!(icon_top < island.y, magnified, "the magnified bitmap must protrude above the island");
        let expected_anchor = island.y.min(icon_top);
        let anchor = target.feedback_rect();
        assert!((anchor.y - expected_anchor).abs() <= 0.25, "wrong visible anchor at zoom {zoom}: {anchor:?}");
        assert!(contains(target.rect, anchor), "tooltip anchor is outside the dock hit box");
        assert!(anchor.y > target.rect.y + 16.0, "anchor still includes the unused dock expansion");

        let (tip, _) = tip_layout_at_edge(target.label.as_deref().unwrap(), anchor, bounds, Edge::Bottom);
        let tip_bottom_px = ((tip.y + tip.h) * SCALE).round();
        let icon_anchor_px = (expected_anchor * SCALE).round();
        assert!((icon_anchor_px - tip_bottom_px - 8.0 * SCALE).abs() <= 1.0);
        pointer = Some(x.round() as i32);
    }
}

#[test]
fn render_status_feedback() {
    use pilune_core::{look::Brightness, msg::Msg, settings::Do};
    use pilune_ui::{node::{row, space, stack}, paint, save_png};
    let Some(dir) = std::env::var_os("PILUNE_HOVER_OUT") else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ink = Ink::new().unwrap();
    for (mode, material) in [
        (Brightness::Dark, Material::Solid),
        (Brightness::Light, Material::Solid),
        (Brightness::Dark, Material::LiquidGlass),
    ] {
        let mut app = status_app(Edge::Top, 1.5, 1080, "deep-tide");
        app.on(100, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
        app.on(110, Msg::Do(0, Action::Settings(Do::SetMaterial(material))));
        app.keyboard = Some("EN2".into());
        let f = status_frame(&app, &ink);
        let mut body = f.content;
        body.fill = Some(f.fill);
        body.radius = f.radius[0];
        let laid = layout(&ink, &body, f.rect.w, f.rect.h);
        let tree = hit::build(&body, &laid, (0., 0.), &Default::default());
        let t = status_part(&tree, "battery");
        let r = t.hover_rect();
        let light = space().size(r.w, r.h).bg(t.hover.unwrap()).radius(t.radius);
        let scene = stack([body, row([light]).pad(r.x, r.y, 0., 0.)]).size(f.rect.w, f.rect.h);
        let laid = layout(&ink, &scene, f.rect.w, f.rect.h);
        save_png(&paint(&ink, &scene, &laid, 2.), &dir.join(format!("{mode:?}-{material:?}.png"))).unwrap();
    }
}

#[test]
fn release_hint_pill_pads_text_and_centers_dismiss_button() {
    use pilune_core::{config::Shape, lang, settings::Do};
    use pilune_ui::{Laid, node::{Kind, Node}, paint, save_png};

    fn find_content_rect(node: &Node<Action>, laid: &Laid, want_icon: bool) -> Option<RectF> {
        match &node.kind {
            Kind::Text(..) if !want_icon => Some(laid.rect),
            Kind::Icon(..) if want_icon => Some(laid.rect),
            Kind::Row(kids) | Kind::Col(kids) | Kind::Stack(kids) => {
                kids.iter().zip(&laid.kids).find_map(|(k, l)| find_content_rect(k, l, want_icon))
            }
            _ => None,
        }
    }

    let ink = Ink::new().expect("offscreen WIC painter");
    for english in [true, false] {
        lang::set_english(english);
        for (shape, height) in [(Shape::Floating, 34), (Shape::Floating, 42), (Shape::Floating, 50), (Shape::Notch, 38)] {
            let mut app = status_app(Edge::Top, 1.75, 1029, "deep-tide");
            app.config.bar.height = height;
            app.config.pill.shape = shape;
            app.config.pill.edge = PillEdge::Top;
            app.release_hint = true;

            let cx = Cx::new(&app, 0, &ink);
            let body = pilune::view::pill::pill(&cx);
            let laid = layout(&ink, &body, cx.screen_w(), f32::from(height));
            let tree = hit::build(&body, &laid, (0.0, 0.0), &Default::default());

            let open = tree.targets.iter().find(|t| {
                matches!(t.gesture(Gesture::Click), Some(Action::Settings(Do::ReleaseNotes(true))))
            }).expect("release notes button");
            let close = tree.targets.iter().find(|t| {
                matches!(t.gesture(Gesture::Click), Some(Action::Settings(Do::ReleaseNotes(false))))
            }).expect("dismiss button");

            assert!(contains(laid.rect, open.hover_rect()), "{shape:?} h={height}: open hover outside pill");
            assert!(contains(laid.rect, close.hover_rect()), "{shape:?} h={height}: close hover outside pill");
            assert!(hit::rect_intersect(open.hover_rect(), close.hover_rect()).is_none(), "release pill buttons overlap");

            let label_rect = find_content_rect(&body, &laid, false).expect("label text");
            let icon_rect = find_content_rect(&body, &laid, true).expect("dismiss icon");

            let left_margin = label_rect.x - laid.rect.x;
            let right_margin = (laid.rect.x + laid.rect.w) - (icon_rect.x + icon_rect.w);
            assert!(left_margin >= 14.0, "{shape:?} h={height}: left margin too small ({left_margin})");
            assert!(right_margin >= 11.0, "{shape:?} h={height}: right margin too small ({right_margin})");
            assert!((left_margin - right_margin).abs() <= 6.0, "unbalanced horizontal margins: left={left_margin}, right={right_margin}");

            let pill_mid_y = laid.rect.y + laid.rect.h * 0.5;
            let label_mid_y = label_rect.y + label_rect.h * 0.5;
            let icon_mid_y = icon_rect.y + icon_rect.h * 0.5;
            assert!((label_mid_y - pill_mid_y).abs() <= 1.0, "label not centered vertically: {label_mid_y} vs {pill_mid_y}");
            assert!((icon_mid_y - pill_mid_y).abs() <= 1.0, "dismiss icon not centered vertically: {icon_mid_y} vs {pill_mid_y}");

            if let Some(dir) = std::env::var_os("PILUNE_HOVER_OUT") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let lang_tag = if english { "en" } else { "vi" };
                save_png(
                    &paint(&ink, &body, &laid, 2.0),
                    &dir.join(format!("release-{lang_tag}-{shape:?}-{height}.png")),
                ).unwrap();
            }
        }
    }
    lang::set_english(false);
}
