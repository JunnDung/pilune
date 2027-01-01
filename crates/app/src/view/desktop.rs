//! Compact desktop faces and the shared desktop action list.
use super::{Cx, ellipsis, panel};
use pilune_core::color::{MUTED, WHITE};
use pilune_core::data::{MediaKey, TimerKind};
use pilune_core::widget::{self, Bit, Block, Tone, WidgetId, days, machine, online, time};
use pilune_core::{
    color::{BLACK, Color, mix_color},
    desktop::{Backing, Do, Ink, Size, Style},
    look::{blend_over, contrast_ratio, luminance},
    msg::{Action, Menu, Place},
    t,
};
use pilune_ui::node::{
    Align, Fill, Gesture, Lens, Key, Kind, Len, Motion, Node, Shape, TextStyle, col, icon, pic, row, shape, stack, text,
};

type N = Node<Action>;

pub(super) fn actions(id: WidgetId) -> [(&'static str, Do); 8] {
    [
        (t!("Tuỳ chỉnh giao diện", "Customize look"), Do::Edit(Some(id))),
        (t!("Nhỏ", "Small"), Do::Resize(id, Size::Small)),
        (t!("Vừa", "Medium"), Do::Resize(id, Size::Medium)),
        (t!("Lớn", "Large"), Do::Resize(id, Size::Large)),
        (t!("Chuyển lên thanh", "Move to bar"), Do::Bar(id)),
        (t!("Chuyển vào pill", "Move to pill"), Do::Pill(id)),
        (t!("Bỏ khỏi màn hình nền", "Remove from desktop"), Do::Remove(id)),
        (t!("Cài đặt tiện ích", "Widget settings"), Do::Settings(id)),
    ]
}

// A desktop window never takes keyboard focus. Open its regular editor for text entry.
fn editor_links(n: &mut N, open: &Place) {
    if n.on.iter().any(|(_, a)| *a == Action::Back) {
        *n = super::icon_button("f-arrow-maximize", 14., t!("Mở để xem", "Open to view"), Action::Open(open.clone()));
        return;
    }
    match &mut n.kind {
        Kind::Input { hint, .. } => {
            let label = hint.clone();
            *n = n.clone().inert().button(label, Action::Open(open.clone()));
        }
        Kind::Row(kids) | Kind::Col(kids) | Kind::Stack(kids) => {
            for child in kids {
                editor_links(child, open);
            }
        }
        _ => {}
    }
}

/// Darkest, usual and lightest shade of the wallpaper in a part of the screen, given in fractions of it.
fn ground(cx: &Cx, at: [f32; 4]) -> Option<[Color; 3]> {
    use std::{cell::RefCell, sync::{Arc, Weak}};
    use pilune_core::data::Bitmap;
    // Gallery cards share the same crop. Keep only its colors, never the wallpaper.
    type Sample = (Weak<Bitmap>, [f32; 4], [Color; 3]);
    thread_local! { static LAST: RefCell<Option<Sample>> = const { RefCell::new(None) }; }
    let pic = &cx.theme().thumb.as_ref()?.0;
    LAST.with_borrow_mut(|last| {
        if let Some((source, crop, colors)) = last
            && source.as_ptr() == Arc::as_ptr(pic) && *crop == at
        {
            return Some(*colors);
        }
        let colors = sample_ground(pic, at)?;
        *last = Some((Arc::downgrade(pic), at, colors));
        Some(colors)
    })
}

fn sample_ground(pic: &pilune_core::data::Bitmap, [x, y, w, h]: [f32; 4]) -> Option<[Color; 3]> {
    let (pw, ph) = (pic.w as usize, pic.h as usize);
    if pw == 0 || ph == 0 || pic.px.len() < pw * ph * 4 {
        return None;
    }
    let at = |v: f32, n: usize| ((v.clamp(0., 1.) * n as f32) as usize).min(n - 1);
    let mut seen = [(0., BLACK); 48];
    for (i, sample) in seen.iter_mut().enumerate() {
        let (px, py) = (at(x + w * ((i % 8) as f32 + 0.5) / 8., pw), at(y + h * ((i / 8) as f32 + 0.5) / 6., ph));
        let p = &pic.px[(py * pw + px) * 4..];
        let color = Color::rgb(u32::from(p[2]) << 16 | u32::from(p[1]) << 8 | u32::from(p[0]));
        *sample = (luminance(color), color);
    }
    seen.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The blur evens out small spots, so the very ends do not count.
    Some([seen[4].1, seen[24].1, seen[43].1])
}

#[test]
fn wallpaper_samples_keep_the_same_luminance_order() {
    use pilune_core::data::{Bitmap, Pic};
    let mut app = pilune_core::sample::app(&|_| Pic(std::sync::Arc::new(Bitmap { w: 1, h: 1, px: vec![0; 4] })));
    let pic = Pic(std::sync::Arc::new(Bitmap {
        w: 8, h: 6, px: (0..48).flat_map(|i| [i * 3, 255 - i * 5, i * 2, 255]).collect(),
    }));
    let mut colors: Vec<_> = pic.0.px.as_chunks::<4>().0.iter()
        .map(|p| Color::rgb(u32::from_be_bytes([0, p[2], p[1], p[0]]))).collect();
    colors.sort_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    app.themes[0].thumb = Some(pic);
    let ink = pilune_ui::paint::Ink::new().unwrap();
    let full = [0., 0., 1., 1.];
    let cx = Cx::new(&app, 0, &ink);
    for _ in 0..2 {
        assert_eq!(ground(&cx, full), Some([colors[4], colors[24], colors[43]]));
    }
    assert_eq!(ground(&cx, [0.; 4]), Some([Color::rgb(0x00ff00); 3]));
    app.themes[0].thumb = Some(Pic(std::sync::Arc::new(Bitmap { w: 1, h: 1, px: vec![0; 4] })));
    assert_eq!(ground(&Cx::new(&app, 0, &ink), [0.; 4]), Some([BLACK; 3]));
}

/// The colors behind a widget that come from what it shows: top and bottom, for white text.
fn scene(cx: &Cx, id: WidgetId) -> Option<(Color, Color)> {
    if id == "music" {
        cx.app.media.as_ref()?;
        return cx.app.current_cover().map(super::pill::cover_colors);
    }
    if id != "weather" {
        return None;
    }
    let now = cx.app.widgets.online.weather.as_ref()?.forecast.as_ref()?;
    let (top, low) = match (now.code, now.is_day) {
        (95.., _) => (0x2a2740, 0x4a4668),
        (51..=67 | 80..=82, true) => (0x35506b, 0x56748f),
        (71..=77 | 85 | 86, true) => (0x4a6785, 0x6b86a1),
        (2.., true) => (0x3b5f86, 0x5f82a5),
        (_, true) => (0x1b5aa6, 0x3f86c9),
        (2.., false) => (0x1a2333, 0x36435a),
        (_, false) => (0x0d1838, 0x2b3a6b),
    };
    Some((Color::rgb(top), Color::rgb(low)))
}

/// Background, whether the text is dark, and whether the text stands right on the wallpaper.
/// `at` is in fractions of the screen and `plate` in the units of the widget.
pub(crate) fn surface(cx: &Cx, id: WidgetId, style: &Style, at: [f32; 4], plate: [f32; 2]) -> (Fill, bool, bool) {
    let t = cx.theme();
    let backing = style.backing;
    let under = ground(cx, at).unwrap_or([t.deep; 3]);
    let scene = style.scene.then(|| scene(cx, id)).flatten();
    let forced = match style.ink { Ink::Auto => None, Ink::Light => Some(false), Ink::Dark => Some(true) };
    if backing == Backing::Theme && scene.is_none() {
        // Nothing of the wallpaper shows through, so the theme decides.
        return (Fill::Color(t.deep), t.surface.light, false);
    }
    let own = style.color.map(Color::rgb);
    let clear = backing == Backing::Clear;
    let strength = f32::from(style.tint) / 100.;
    let dark = forced.unwrap_or_else(|| match (scene, own) {
        (Some(_), _) if !clear => false,
        (_, Some(c)) if backing == Backing::Solid => luminance(c) > 0.30,
        (_, Some(c)) if !clear => luminance(blend_over(c.alpha(strength), under[1])) > 0.30,
        _ if backing == Backing::Solid => t.surface.light,
        _ => luminance(under[1]) > 0.30,
    });
    if clear {
        return (Fill::Color(BLACK.alpha(0.)), dark, true);
    }
    let (top, low) = scene.or(own.map(|c| (c, c))).unwrap_or_else(|| {
        if dark { (WHITE, WHITE) } else if backing == Backing::Solid { (t.top, t.deep) } else { (mix_color(t.deep, BLACK, 0.35), mix_color(t.deep, BLACK, 0.35)) }
    });
    let Some(kind) = backing.glass() else {
        return (Fill::Fade(vec![(0., top), (1., if own.is_some() { mix_color(low, BLACK, 0.16) } else { low })]), dark, false);
    };
    // Add tint until the text reads on the hardest part below.
    let ink = if dark { pilune_core::color::LIGHT_INK } else { WHITE };
    let hard = mix_color(under[1], under[if dark { 0 } else { 2 }], 0.7);
    let mut a = if scene.is_some() { strength.max(0.35) } else { strength };
    while a < 0.95 && contrast_ratio(ink, blend_over(low.alpha(a), hard)) < 4. {
        a += 0.03;
    }
    let tint = |under: Option<Color>| {
        let over = |c: Color| under.map_or(c.alpha(a), |u| blend_over(c.alpha(a), u));
        Fill::Fade(vec![(0., over(top)), (1., over(low))])
    };
    let Some(thumb) = &t.thumb else { return (tint(Some(t.deep)), dark, false) };
    let screen = [0, 1].map(|i| plate[i] / at[i + 2].max(0.001));
    let lens = Lens {
        pic: pilune_ui::paint::desktop_glass(thumb, kind, dark, style.blur),
        bounds: [-at[0] * screen[0], -at[1] * screen[1], screen[0], screen[1]],
        rim: kind == pilune_core::look::Material::LiquidGlass,
    };
    (Fill::Lens(lens, Box::new(tint(None))), dark, false)
}

/// Whether the song cover takes the whole widget, with its own shade under white words.
fn full_cover(cx: &Cx, id: WidgetId, size: Size) -> bool {
    let app = cx.app;
    id == "music" && size != Size::Small && app.media.is_some() && app.current_cover().is_some()
        && app.saved.desktop.get(id).is_some_and(|w| w.face == 1)
}

/// The face with its text color and rim, for the window on the desktop and for previews.
pub(crate) fn dressed(cx: &Cx, id: WidgetId, size: Size, at: [f32; 4]) -> (N, Fill, Style) {
    let style = cx.app.desktop_style(id);
    let [w, h] = size.dimensions().map(|v| v as f32);
    let (fill, dark, bare) = surface(cx, id, &style, at, [w, h]);
    let (dark, bare) = if full_cover(cx, id, size) { (false, false) } else { (dark, bare) };
    let mut node = face(cx, id, size, f32::from(style.corners));
    if style.border && !bare && style.backing != Backing::Liquid {
        let rim = shape(Shape::Edge { width: 1., value: 1., color: WHITE.alpha(if dark { 0.34 } else { 0.16 }) }, Len::Px(w), Len::Px(h));
        node = stack([node, rim.radius(f32::from(style.corners))]).size(w, h);
    }
    if dark {
        crate::frames::dark_ink(&mut node, true, cx.theme().accent);
    }
    if bare && !dark {
        crate::frames::outlined(&mut node);
    }
    (node, fill, style)
}

/// A still picture of a widget on a part of the wallpaper: `at` and `screen` are in the units of the widget.
/// A layer of its own, named after the `place` it is in: a clock that ticks must not repaint the whole page.
pub(super) fn preview(cx: &Cx, place: &str, id: WidgetId, size: Size, at: [f32; 2], screen: [f32; 2]) -> N {
    let [w, h] = size.dimensions().map(|v| v as f32);
    let (node, fill, style) = dressed(cx, id, size, [at[0] / screen[0], at[1] / screen[1], w / screen[0], h / screen[1]]);
    let plate = Node::new(Kind::Space).size(w, h).radius(f32::from(style.corners)).fill(fill);
    stack([plate, node]).size(w, h).inert().key(Key::at(place, id), Motion::Slide)
}

fn wrapped(s: &str, size: f32, lines: u32) -> N {
    Node::new(Kind::Text(s.into(), TextStyle { lines, ..TextStyle::new(size, 600) }))
}

fn meter(cx: &Cx, value: f32) -> N {
    let (color, track) = (cx.theme().accent_light, WHITE.alpha(0.12));
    shape(Shape::Ring { radius: 40., width: 7., value, color, track }, Len::Px(90.), Len::Px(90.))
        .key(Key::of("desktop-meter"), Motion::Value)
}

/// The main fact of a widget, a few words about it, and how full it is. Without a fact yet, only the words.
fn facts(cx: &Cx, id: WidgetId) -> (String, String, Option<f32>) {
    // These keep their numbers in the panel tile: a header with a note at its end, then the value.
    let own = ["project", "quota", "github", "dev_ports", "clipboard", "shelf", "layouts", "coding_time", "server", "agent"];
    if own.contains(&id) && panel::tile_span(cx, id).is_some() {
        let tile = panel::tile_body(cx, id, true);
        if let Kind::Col(rows) = &tile.kind
            && let [Node { kind: Kind::Row(head), .. }, Node { kind: Kind::Row(body), .. }, ..] = rows.as_slice()
        {
            let words = |kids: &[N]| -> Vec<String> {
                kids.iter().filter_map(|n| if let Kind::Text(s, _) = &n.kind { Some(s.clone()) } else { None }).collect()
            };
            let (head, mut body) = (words(head), words(body));
            if !body.is_empty() {
                let value = body.remove(0);
                return (value, head.get(1).or(body.first()).cloned().unwrap_or_default(), None);
            }
        }
    }
    let face = cx.app.face(id).unwrap_or_default();
    let ring = face.chip.iter().find_map(|b| if let Bit::Ring(v) | Bit::Meter(v) = b { Some(v.clamp(0., 1.)) } else { None });
    if let Some(Block::Hero(h)) = face.card.iter().find(|b| matches!(b, Block::Hero(h) if !h.value.is_empty())) {
        return (format!("{} {}", h.value, h.unit).trim_end().into(), h.note.clone(), ring);
    }
    if id == "quote" && let Some(Block::Note(s)) = face.card.first() {
        return (s.clone(), String::new(), None);
    }
    let (mut value, mut label) = (String::new(), vec![]);
    for bit in &face.chip {
        match bit {
            Bit::Number(s) => label.extend(Some(std::mem::replace(&mut value, s.clone())).filter(|s| !s.is_empty())),
            Bit::Text(s, tone) if value.is_empty() && *tone != Tone::Muted => value = s.clone(),
            Bit::Text(s, _) => label.push(s.clone()),
            _ => {}
        }
    }
    if value.is_empty() && label.is_empty() {
        label.push(widget::find_tile(id).map_or(t!("Mở để xem", "Open to view"), |i| i.about).into());
    }
    (value, label.join(" "), ring)
}

pub(crate) fn face(cx: &Cx, id: WidgetId, size: Size, radius: f32) -> N {
    let app = cx.app;
    let look = app.saved.desktop_look;
    let variant = app.saved.desktop.get(id).map_or(0, |w| w.face);
    let [w, h] = size.dimensions().map(|v| v as f32);
    let open = widget::place(id);
    let small = size == Size::Small;
    let large = size == Size::Large;
    let name = app.cluster_name(id);
    let accent = cx.theme().accent_light;
    let caption = |s: &str| ellipsis(s, 14., 500).color(MUTED);
    let fact_in = |s: &str, label: &str, width: f32| {
        let font = (width / (s.chars().count().max(1) as f32 * 0.61)).clamp(17., if small { 48. } else { 60. });
        let mut rows = vec![ellipsis(s, font, 600).color(WHITE)];
        if !label.is_empty() { rows.push(caption(label)); }
        col(rows).gap(2.)
    };
    let fact = |s: &str, label: &str| fact_in(s, label, w - 36.);
    let header = || row([super::widget::badge(cx, id, 17.), ellipsis(name, 14., 600).color(MUTED).grow()]).gap(8.);
    let inset = |content: N| col([content]).size(w, h).pad(18., 14., 18., 14.).justify(Align::Center);
    // The header stays at the top, so that it lines up between neighbors.
    let headed = |header: N, content: N| {
        col([header.h(Len::Px(22.)), content]).size(w, h).pad(18., 16., 18., 16.).justify(Align::Between)
    };
    let summary = |content| if look.titles { headed(header(), content) } else { inset(content) };
    let empty = || summary(caption(t!("Mở để xem", "Open to view")));
    let body = match id {
        "clock" => {
            let (hour, minute) = (app.clock.hour, app.clock.minute);
            let now = app.bar_time();
            let time = |width: f32, most: f32| {
                let font = (width / (now.chars().count() as f32 * 0.58)).min(most);
                col([super::digits("desktop-time", &now, font, 600, WHITE), caption(&app.bar_date())])
                    .gap(4.)
                    .align(Align::Center)
            };
            let hour_text = now.split(':').next().unwrap_or_default().to_string();
            let minute_text = format!("{minute:02}");
            let beside = |left: N| {
                if small { inset(left).align(Align::Center) }
                else if large { inset(col([left, time(w - 36., 64.)]).gap(20.).align(Align::Center)) }
                else { inset(row([left, row([time(w - 200., 46.)]).grow().center()]).gap(18.)).pad(14., 0., 18., 0.) }
            };
            match variant {
                1 => {
                    let dial = super::widget::clock(cx, hour, minute, true);
                    beside(if large { dial.shrink(1.2) } else { dial.shrink(0.9) })
                }
                2 => {
                    let font = if large { 150. } else { 74. };
                    let line = |key: &str, s: &str, c| {
                        let mut n = super::digits(key, s, font, 700, c);
                        // Two rows of big digits sit close together.
                        if let Kind::Row(kids) = &mut n.kind {
                            for kid in kids {
                                if let Kind::Text(_, style) = &mut kid.kind { style.line = 0.92; }
                            }
                        }
                        n
                    };
                    let pair = [line("desktop-hour", &hour_text, WHITE), line("desktop-minute", &minute_text, accent)];
                    let pair = if small || large { col(pair).align(Align::Center) } else { row(pair).gap(18.) };
                    inset(if small { pair } else { col([pair, caption(&app.bar_date())]).gap(8.).align(Align::Center) })
                }
                3 => {
                    let side = if large { 236. } else { 128. };
                    let ring = shape(
                        Shape::Ring {
                            radius: side / 2. - 5., width: 7., value: f32::from(minute) / 60., color: accent, track: WHITE.alpha(0.14),
                        },
                        Len::Px(side),
                        Len::Px(side),
                    ).key(Key::of("desktop-minutes"), Motion::Value);
                    let inner = if small || large { side * 0.21 } else { side * 0.25 };
                    let inner = col([
                        text(format!("{hour_text}:{minute_text}"), inner, 600).color(WHITE),
                    ]).size(side, side).center();
                    let ring = stack([ring, inner]).size(side, side);
                    if small {
                        inset(ring).align(Align::Center)
                    } else if large {
                        inset(col([ring, caption(&app.bar_date())]).gap(20.).align(Align::Center))
                    } else {
                        // The time is in the ring, so the other half is for the day.
                        let day = col([text(app.clock.day.to_string(), 54., 600).color(WHITE), caption(&app.bar_date())]);
                        inset(row([ring, row([day.align(Align::Center)]).grow().center()]).gap(18.)).pad(14., 0., 18., 0.)
                    }
                }
                _ if large => inset(
                    col([super::widget::clock(cx, hour, minute, style_is_glass(cx, id)), time(w - 36., 64.)])
                        .gap(20.)
                        .align(Align::Center),
                ),
                _ => inset(time(w - 36., if small { 48. } else { 68. })),
            }
        }
        "music" => match &app.media {
            None => summary(caption(t!("Chưa phát nhạc", "No music playing"))),
            Some(m) => {
                let side = if small {
                    w
                } else if large {
                    208.
                } else {
                    124.
                };
                let cover = app.current_cover().map_or_else(
                    || row([text("♪", 48., 600).color(accent)]).size(side, side).center(),
                    |p| pic(p, side, side).radius(if small { radius } else { (radius * 0.66).min(20.) }),
                );
                let full = full_cover(cx, id, size);
                if small {
                    cover
                } else {
                    let controls = row([
                        panel::media_ctl_btn("f-rewind", t!("Bài trước", "Previous"), MediaKey::Prev, m.can_prev),
                        panel::media_ctl_btn(
                            if m.playing { "f-pause" } else { "f-play" },
                            if m.playing { t!("Tạm dừng", "Pause") } else { t!("Phát", "Play") },
                            MediaKey::Toggle,
                            true,
                        ),
                        panel::media_ctl_btn("f-fast-forward", t!("Bài sau", "Next"), MediaKey::Next, m.can_next),
                    ])
                    .gap(8.);
                    let info = col([ellipsis(&m.title, 17., 600), caption(&m.artist), controls]).gap(5.);
                    if let Some(p) = app.current_cover().filter(|_| full) {
                        // The cover fills the widget. A shade keeps the words readable on any picture.
                        let shade = Node::new(Kind::Space).size(w, h).radius(radius)
                            .fill(Fill::Fade(vec![(0., BLACK.alpha(0.05)), (0.35, BLACK.alpha(0.30)), (1., BLACK.alpha(0.78))]));
                        let art = Node::new(Kind::Space).size(w, h).radius(radius).fill(Fill::Pic(p.clone()));
                        stack([art, shade, inset(info).justify(Align::End)]).size(w, h)
                    } else if large {
                        inset(col([cover, info.align(Align::Center)]).gap(12.).align(Align::Center))
                    } else {
                        inset(row([cover, info.grow()]).gap(16.))
                    }
                }
            }
        },
        "todos" if large => {
            let mut rows = vec![header()];
            rows.extend(app.saved.todos.iter().map(|t| panel::todo_row(cx, t, false)));
            rows.push(super::small_button(t!("Thêm việc", "Add task"), Action::Open(open.clone())));
            col(rows).size(w, h).gap(6.).pad(16., 18., 16., 18.).scroll().key(Key::of("desktop-todos"), Motion::Slide)
        }
        "todos" => {
            let pending = || app.saved.todos.iter().filter(|t| !t.done);
            let circle = || {
                shape(
                    Shape::Ring { radius: 8., width: 2., value: 0., color: accent, track: accent },
                    Len::Px(18.),
                    Len::Px(18.),
                )
            };
            let mut rows = vec![header()];
            if small && let Some(todo) = pending().next() {
                rows.push(text(pending().count().to_string(), 42., 600));
                rows.push(
                    row([
                        circle(),
                        Node::new(Kind::Text(todo.text.clone(), TextStyle { lines: 2, ..TextStyle::new(14., 500) }))
                            .grow(),
                    ])
                    .gap(6.)
                    .h(Len::Px(40.))
                    .button(&todo.text, Action::TodoToggle(todo.id)),
                );
            } else {
                rows.extend(pending().take(3).map(|todo| {
                    row([circle(), ellipsis(&todo.text, 15., 500).grow()])
                        .gap(9.)
                        .h(Len::Px(31.))
                        .button(&todo.text, Action::TodoToggle(todo.id))
                }));
            }
            if rows.len() == 1 {
                rows.push(caption(t!("Thêm việc", "Add task")));
            }
            let list = rows.split_off(1);
            headed(rows.remove(0), col(list).gap(4.))
        }
        _ if large => {
            let mut card = match &open {
                Place::Card(c) => super::card(cx, c),
                Place::Panel(page) => panel::page_content(cx, *page, h * panel::PANEL_W / w),
                _ => panel::tile_body(cx, id, true),
            };
            editor_links(&mut card, &open);
            card.fill = None;
            // Preserve the card's fixed columns, hit targets and scroll keys at desktop width.
            if let Len::Px(width) = card.w
                && width > w
            {
                card = card.shrink(w / width);
            }
            col([card.w(Len::Px(w))]).size(w, h).scroll().key(Key::at("desktop-card", id), Motion::Slide)
        }
        "calendar" => {
            let c = app.clock;
            let today = fact(&c.day.to_string(), &app.bar_date());
            if small || c.month == 0 {
                summary(today)
            } else {
                let events = days::merged_events(app);
                let dn = time::day_number(c.year, c.month, c.day);
                let list = days::events_on_day(&events, dn);
                let mut next: Vec<_> = list
                    .iter()
                    .filter(|e| e.all_day || e.start_hm >= (c.hour, c.minute))
                    .take(2)
                    .map(|e| {
                        col([
                            caption(&if e.all_day {
                                t!("Cả ngày", "All day").into()
                            } else {
                                format!("{:02}:{:02}", e.start_hm.0, e.start_hm.1)
                            }),
                            ellipsis(&e.title, 15., 600),
                        ])
                    })
                    .collect();
                if next.is_empty() {
                    next.push(caption(t!("Không có sự kiện", "No events")));
                }
                inset(row([today.w(Len::Px(116.)), col(next).gap(10.).grow()]).gap(12.))
            }
        }
        "weather" => online::home_weather(app).map_or_else(empty, |data| {
            let city = row([icon(data.icon, 22.), caption(&data.city).grow()]).gap(6.);
            let now = fact(&data.temp, data.condition);
            if small {
                headed(city, now)
            } else {
                let hours = data
                    .next_hours
                    .iter()
                    .take(3)
                    .map(|(at, glyph, temp)| {
                        col([caption(at), icon(glyph, 26.), text(temp, 15., 600)]).gap(8.).align(Align::Center).grow()
                    })
                    .collect::<Vec<_>>();
                headed(city, row([now.w(Len::Px(132.)), row(hours).gap(6.).grow()]).gap(10.))
            }
        }),
        "machine" => {
            let s = app.sample;
            let meters = [("CPU", Some(s.cpu)), ("RAM", Some(s.ram.percent().min(100))), ("GPU", s.gpu)];
            if variant == 1 {
                let bars = meters.into_iter().filter_map(|(label, v)| {
                    let v = v?;
                    let bar = shape(
                        Shape::Bar { value: f32::from(v) / 100., color: accent, track: WHITE.alpha(0.14) },
                        Len::Px(w - 36.),
                        Len::Px(7.),
                    );
                    Some(col([
                        row([caption(label).grow(), text(format!("{v}%"), 15., 600)]).w(Len::Px(w - 36.)),
                        bar.key(Key::at("desktop-bar", label), Motion::Value),
                    ]).gap(5.))
                });
                return root(inset(col(bars.collect::<Vec<_>>()).gap(13.)), w, h, radius, name, open, id);
            }
            let rings = meters
                .into_iter()
                .filter_map(|(label, v)| {
                    let v = v?;
                    let side = if small { 94. } else { 76. };
                    let ring = shape(
                        Shape::Ring {
                            radius: side / 2. - 4.,
                            width: 6.,
                            value: v as f32 / 100.,
                            color: accent,
                            track: WHITE.alpha(0.12),
                        },
                        Len::Px(side),
                        Len::Px(side),
                    )
                    .key(Key::at("desktop-ring", label), Motion::Value);
                    let value = row([text(format!("{v}%"), 18., 600)]).size(side, side).center();
                    Some(
                        col([stack([ring, value]).size(side, side), caption(label)])
                            .gap(8.)
                            .align(Align::Center)
                            .grow(),
                    )
                })
                .take(if small { 1 } else { 3 })
                .collect::<Vec<_>>();
            inset(row(rings).gap(8.))
        }
        "battery" => summary(app.battery.as_ref().map_or_else(
            || caption(t!("Không có pin", "No battery")),
            |b| {
                let value = fact(&format!("{}%", b.percent), if b.charging { t!("Đang sạc", "Charging") } else { "" });
                if small {
                    value
                } else {
                    row([value.grow(), meter(cx, f32::from(b.percent) / 100.)]).gap(12.).align(Align::End)
                }
            },
        )),
        "device_batteries" => {
            let mut rows: Vec<_> = machine::device_batteries(app)
                .iter()
                .filter_map(|d| {
                    let v = d.percent?;
                    Some(if small {
                        fact(&format!("{v}%"), &d.name)
                    } else {
                        row([
                            icon(machine::device_icon(d.kind), 20.),
                            ellipsis(&d.name, 15., 500).grow(),
                            text(format!("{v}%"), 17., 600),
                        ])
                        .gap(8.)
                    })
                })
                .take(if small { 1 } else { 3 })
                .collect();
            if rows.is_empty() {
                rows.push(caption(t!("Không có thiết bị", "No devices")));
            }
            if small { inset(col(rows).gap(8.)) } else { summary(col(rows).gap(8.)) }
        }
        "timer" | "focus" => {
            let focus = id == "focus";
            let timer = app.saved.timer.as_ref().filter(|t| (t.kind == TimerKind::Focus) == focus);
            let time = timer.map_or_else(
                || if focus { "25:00" } else { "00:00" }.into(),
                |t| pilune_core::fmt::until(app.unix(), t.ends_at),
            );
            let value = fact(&time, if timer.is_none() { t!("Bắt đầu", "Start") } else { "" });
            if !small && timer.is_none() {
                let kind = if focus { TimerKind::Focus } else { TimerKind::Timer };
                let presets = if focus { [15, 25, 50] } else { [5, 10, 25] };
                let buttons = presets
                    .map(|m| super::small_button(format!("{m} {}", t!("phút", "min")), Action::StartTimer(kind, m)));
                summary(row([value.grow(), col(buttons).gap(4.)]).gap(8.))
            } else {
                summary(value)
            }
        }
        "notifications" if !small && !app.notices.is_empty() => {
            let latest = &app.notices[0];
            summary(
                row([
                    text(app.unread().to_string(), 50., 600).color(accent),
                    col([ellipsis(&latest.title, 16., 600), caption(&latest.body)]).gap(4.).grow(),
                ])
                .gap(18.),
            )
        }
        "notifications" => summary(fact(
            &app.unread().to_string(),
            app.notices.first().map_or(t!("Không có thông báo", "No notifications"), |n| &n.title),
        )),
        "notes" => {
            let notes = &app.saved.widgets.tools.notes;
            if notes.is_empty() {
                empty()
            } else {
                let rows = notes
                    .iter()
                    .enumerate()
                    .take(if small { 1 } else { 3 })
                    .map(|(i, s)| {
                        let style = TextStyle { lines: if small { 4 } else { 1 }, ..TextStyle::new(15., 500) };
                        Node::new(Kind::Text(s.clone(), style))
                            .button(s, Action::Widget(widget::Do::Tools(widget::tools::Do::NoteCopy(i))))
                    })
                    .collect::<Vec<_>>();
                summary(col(rows).gap(8.))
            }
        }
        "world_clock" => {
            let rows = app
                .config
                .world_clock
                .places
                .iter()
                .filter_map(|city| {
                    let ((h, m), _) = time::city_now(app, city)?;
                    Some(
                        col([ellipsis(format!("{h:02}:{m:02}"), 36., 600), caption(time::zones::display_name(city))])
                            .gap(6.)
                            .grow(),
                    )
                })
                .take(if small { 1 } else { 2 })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                summary(caption(t!("Thêm thành phố", "Add city")))
            } else {
                inset(row(rows).gap(10.))
            }
        }
        _ => {
            let (value, label, ring) = facts(cx, id);
            let ring = ring.filter(|_| !small);
            let content = if value.is_empty() {
                col([wrapped(&label, 15., 3).color(MUTED)])
            } else if value.chars().count() > if small { 11 } else { 20 } {
                let text = wrapped(&value, if small { 18. } else { 21. }, if label.is_empty() { 4 } else { 2 });
                col(if label.is_empty() { vec![text] } else { vec![text, caption(&label)] }).gap(4.)
            } else {
                fact_in(&value, &label, w - 36. - ring.map_or(0., |_| 102.))
            };
            match ring {
                Some(v) => summary(row([content.grow(), meter(cx, v)]).gap(12.).align(Align::End)),
                None => summary(content),
            }
        }
    };
    root(body, w, h, radius, name, open, id)
}

/// The dial follows the glass: a white disc suits only a plain background.
fn style_is_glass(cx: &Cx, id: WidgetId) -> bool {
    !matches!(cx.app.desktop_style(id).backing, Backing::Theme | Backing::Solid)
}

fn root(body: N, w: f32, h: f32, radius: f32, name: &str, open: Place, id: WidgetId) -> N {
    col([body])
        .size(w, h)
        .radius(radius)
        .button(name, Action::Open(open))
        .on(Gesture::Right, Action::Open(Place::Menu(Menu::Desktop(id))))
}
