use super::*;

#[test]
fn light_panel_gallery() {
    use pilune_core::color::LIGHT_INK;
    use pilune_core::config::AltTabStyle::*;
    use pilune_core::look::{Brightness, blend_over, contrast_ratio};
    use pilune_core::settings::Settings;
    use pilune_ui::node::{Control, Gesture, Shape};

    // Keep the original layout while painting only the layers behind the ink.
    // In a stack, an icon's background is often a sibling rather than its parent.
    fn erase<A>(n: &mut Node<A>) {
        match &mut n.kind {
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for child in k {
                    erase(child);
                }
            }
            Kind::Text(..)
            | Kind::Input { .. }
            | Kind::Icon(..)
            | Kind::Shape(Shape::Ring { .. } | Shape::Bar { .. } | Shape::Line { .. }) => {
                n.kind = Kind::Space
            }
            _ => {}
        }
    }
    fn audit<A: Clone>(ink: &Ink, f: &Frame<A>, name: &str, errors: &mut Vec<String>) {
        let mut node = f.content.clone();
        if node.fill.is_none() {
            node.fill = Some(f.fill.clone());
        }
        let laid = layout(ink, &node, f.rect.w, f.rect.h);
        erase(&mut node);
        let paper = paint(ink, &node, &laid, 1.);
        check(&f.content, &laid, &paper, LIGHT_INK, name, errors, 1.);
    }
    fn check<A>(
        n: &Node<A>,
        l: &Laid,
        paper: &Bitmap,
        ink: Color,
        name: &str,
        errors: &mut Vec<String>,
        opacity: f32,
    ) {
        let opacity = opacity * n.opacity;
        if n.opacity <= 0. {
            return;
        }
        let x = (l.rect.x + l.rect.w * 0.5) as u32;
        let y = (l.rect.y + l.rect.h * 0.5) as u32;
        let sample = |x: u32| {
            if x >= paper.w || y >= paper.h {
                return BLACK;
            }
            let i = ((y * paper.w + x) * 4) as usize;
            let p = &paper.px[i..i + 4];
            Color {
                r: p[2],
                g: p[1],
                b: p[0],
                a: 1.,
            }
        };
        let bg = sample(x);
        fn has_thumb<A>(n: &Node<A>) -> bool {
            match &n.kind {
                Kind::Shape(Shape::Edge { .. }) => {
                    n.w == n.h && n.fill == Some(Fill::Color(pilune_core::color::WHITE))
                }
                Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k.iter().any(has_thumb),
                _ => false,
            }
        }
        if (matches!(n.control, Control::Toggle(_))
            || n.drag.as_ref().is_some_and(|d| d.inset >= 10.))
            && !has_thumb(n)
        {
            errors.push(format!("{name} missing white thumb or rim"));
        }
        // Empty rails are decorative. Compare the active segment to the
        // empty segment, and the rim to the thumb and underlying track.
        if x < paper.w && y < paper.h && l.rect.w >= 28. {
            let left = sample((l.rect.x + 5.) as u32);
            let right = sample((l.rect.x + l.rect.w - 5.) as u32);
            match n.control {
                Control::Slider { min, max, value }
                    if n.drag.as_ref().is_some_and(|d| d.inset >= 10.) =>
                {
                    let fraction = f32::from(value - min) / f32::from(max - min);
                    if (0.15..=0.85).contains(&fraction) && contrast_ratio(left, right) < 3. {
                        errors.push(format!("{name} fill {left:?} against {right:?}"));
                    }
                    if fraction < 0.85 && pilune_core::look::luminance(right) < 0.42 {
                        errors.push(format!("{name} empty track too dark"));
                    }
                    if fraction > 0.15 && left == LIGHT_INK {
                        errors.push(format!("{name} missing slider accent"));
                    }
                }
                Control::Toggle(false) if pilune_core::look::luminance(right) < 0.42 => {
                    errors.push(format!("{name} off track too dark"))
                }
                _ => {}
            }
        }
        let fg = n.color.unwrap_or(ink);
        let mut test = |c: Color, min: f32, kind: &str| {
            let ratio = contrast_ratio(blend_over(c.alpha(c.a * opacity), bg), bg);
            if x < paper.w && y < paper.h && ratio < min {
                errors.push(format!("{name} {kind} {ratio:.2} {c:?} on {bg:?}"));
            }
        };
        match &n.kind {
            Kind::Text(t, _) if !t.trim().is_empty() => test(fg, 4.5, "text"),
            Kind::Input { .. } => test(fg, 4.5, "input"),
            Kind::Icon(..) => test(fg, 3., "icon"),
            Kind::Shape(Shape::Edge { color, .. })
                if n.w == n.h && n.fill == Some(Fill::Color(pilune_core::color::WHITE)) =>
            {
                test(*color, 3., "thumb rim");
                if contrast_ratio(
                    *color,
                    pilune_core::look::blend_over(LIGHT_INK.alpha(0.16), pilune_core::color::WHITE),
                ) < 3.
                {
                    errors.push(format!("{name} thumb rim against rail"));
                }
            }
            Kind::Shape(
                Shape::Ring { color, .. } | Shape::Bar { color, .. } | Shape::Line { color, .. },
            ) => test(*color, 3., "chart"),
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for (child, laid) in k.iter().zip(&l.kids) {
                    check(child, laid, paper, fg, name, errors, opacity);
                }
            }
            _ => {}
        }
        if n.on.iter().any(|(g, _)| *g == Gesture::Click)
            && n.label.as_deref().is_none_or(|s| s.trim().is_empty())
            && matches!(n.kind, Kind::Icon(..))
        {
            errors.push(format!("{name} missing icon label"));
        }
    }
    let ink = Ink::new().unwrap();
    let mut errors = Vec::new();
    for mode in [Brightness::Dark, Brightness::Light] {
        if mode == Brightness::Dark && std::env::var_os("PILUNE_OUT").is_none() {
            continue;
        }
        for mat in [Material::Solid, Material::LiquidGlass] {
            let mut app = make_rich_sample(&ink);
            app.switch = sample::switch(&|n| sample_pic(&ink, n)).switch;
            app.on(100, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
            app.on(110, Msg::Do(0, Action::Settings(Do::SetMaterial(mat))));

            let mut inspect = |name: String, f: Frame<Action>| {
                if mode == Brightness::Light {
                    audit(&ink, &f, &name, &mut errors);
                }
                if std::env::var_os("PILUNE_OUT").is_some() {
                    save_out(
                        &format!("{mode:?}-{mat:?}-{name}"),
                        &paint_frame(&ink, &f, 1.),
                    );
                }
            };
            for tab in Tab::ALL {
                inspect(
                    format!("settings-{tab:?}"),
                    frames::settings(
                        &Cx::new(&app, 0, &ink),
                        &Settings {
                            tab,
                            ..Default::default()
                        },
                    ),
                );
            }
            for page in pilune_core::taskmgr::Page::ALL {
                let mut state = pilune_core::taskmgr::TaskMgrState::new(0);
                state.page = page;
                inspect(
                    format!("tasks-{page:?}"),
                    frames::taskmgr(&Cx::new(&app, 0, &ink), &state),
                );
            }
            if let Some(s) = &mut app.switch {
                s.hover = s.windows.first().copied();
            }
            for style in [Icons, List, Previews] {
                app.config.start.alt_tab_style = style;
                inspect(
                    format!("switch-{style:?}"),
                    frames::switch(&Cx::new(&app, 0, &ink), 1920.),
                );
            }
            use ControlPage::*;
            let anchor = RectF {
                x: 900.,
                y: 0.,
                w: 100.,
                h: 40.,
            };
            for page in [
                Main, Wifi, Bluetooth, Batteries, Sound, Display, Power, Awake,
            ] {
                app.control = sample::control(&|n| sample_pic(&ink, n), page).control;
                let place = Place::Card(Card::Control(page));
                inspect(
                    format!("control-{page:?}"),
                    frames::pop(&Cx::new(&app, 0, &ink), &place, 1920., anchor).unwrap(),
                );
            }
            let saved = app.volume;
            for level in [0, 100] {
                app.volume = pilune_core::data::Volume {
                    level,
                    muted: false,
                };
                let place = Place::Card(Card::Control(Sound));
                inspect(
                    format!("volume-{level}"),
                    frames::pop(&Cx::new(&app, 0, &ink), &place, 1920., anchor).unwrap(),
                );
            }
            app.volume = saved;
            for (name, place) in [
                ("calendar", Place::Card(Card::Widget("calendar"))),
                ("menu", Place::Menu(Menu::Windows)),
                ("pill-menu", Place::Menu(Menu::Pill)),
            ] {
                inspect(
                    name.into(),
                    frames::pop(&Cx::new(&app, 0, &ink), &place, 1920., anchor).unwrap(),
                );
            }
            if let Some(m) = &mut app.media {
                use pilune_core::lyrics::{Provider, parse_lrc, track_key};
                m.playing = false;
                m.position = 3900;
                let mut song = parse_lrc("[00:00]Paper boats\n[00:03]\u{7a93}\u{8fba}\u{3067}\u{96f2}\u{304c}\u{307b}\u{3069}\u{3051}\u{308b}\n[00:07]We fold the sky into a little envelope and leave it by the river");
                song.provider = Provider::BetterLyrics;
                song.lines[1].romanization = Some("Madobe de kumo ga hodokeru".into());
                app.pill = pilune_core::app::Pill::Media(m.clone());
                app.lyrics.insert(track_key(m).unwrap(), Some(song));
                app.config.music.lyrics = true;
                app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Lyrics), held: true });
                let old = app.config.bar.position;
                app.config.bar.position = pilune_core::config::Edge::Left;
                let frame = frames::pill(&Cx::new(&app, 0, &ink), 1920.).remove(0);
                inspect("lyrics-side".into(), frame);
                app.config.bar.position = old;
                app.open = None;
                inspect("lyrics-line".into(), frames::pill(&Cx::new(&app, 0, &ink), 1920.).remove(0));
                app.media.as_mut().unwrap().position = 7900;
                inspect("lyrics-long".into(), frames::pill(&Cx::new(&app, 0, &ink), 1920.).remove(0));
                app.media.as_mut().unwrap().position = 3900;
            }
            for place in [None, Some(Place::Start), Some(Place::Chat)]
                .into_iter()
                .chain(
                    [
                        Page::Home,
                        Page::Lyrics,
                        Page::Agents,
                        Page::Quota,
                        Page::Timer,
                        Page::Focus,
                        Page::Todos,
                        Page::Notices,
                        Page::Project,
                        Page::Ports,
                        Page::Sites,
                        Page::Sweep,
                        Page::Clips,
                        Page::Code,
                        Page::Hooks,
                        Page::Shelf,
                        Page::Layouts,
                        Page::Sort,
                    ]
                    .map(|p| Some(Place::Panel(p))),
                )
            {
                let name = match &place {
                    Some(Place::Panel(p)) => format!("{p:?}"),
                    Some(p) => format!("{p:?}"),
                    None => "pill".into(),
                };
                app.open = place.map(|place| Open {
                    monitor: 0,
                    place,
                    held: true,
                });
                for (i, f) in frames::pill(&Cx::new(&app, 0, &ink), 1920.)
                    .into_iter()
                    .enumerate()
                {
                    if name == "Start" && std::env::var_os("PILUNE_OUT").is_some() {
                        let laid = layout(&ink, &f.content, f.rect.w, f.rect.h);
                        let mut count = 0;
                        walk(&f.content, &laid, &mut |n, l| {
                            if n.tip && n.on.iter().any(|(_, a)| matches!(a, Action::Sys(_))) {
                                let label = n.label.as_ref().unwrap();
                                let (r, style) = pilune_ui::win::tip_layout(label, l.rect, f.rect);
                                let light = mode == Brightness::Light;
                                let tip: Node<Action> = Node::new(Kind::Text(label.clone(), style))
                                    .pad(10., 6., 10., 6.).size(r.w, r.h).radius(10.)
                                    .bg(Color::rgb(if light { 0xf9fafc } else { 0x2b2b2e }))
                                    .color(if light { LIGHT_INK } else { pilune_core::color::WHITE });
                                let bmp = paint(&ink, &tip, &layout(&ink, &tip, r.w, r.h), 1.);
                                save_out(&format!("{mode:?}-{mat:?}-tip-{count}"), &bmp);
                                count += 1;
                            }
                        });
                    }
                    inspect(format!("{name}-{i}"), f);
                }
            }
            use pilune_core::app::Pill;
            use pilune_core::data::TimerKind;
            app.open = None;
            let mut pills = vec![
                ("date", Pill::Date),
                ("volume", Pill::Volume(app.volume)),
                ("feedback", Pill::Said("Copied".into())),
                ("drop", Pill::DropFile),
                ("time", Pill::TimeUp(TimerKind::Timer)),
                ("focus", Pill::TimeUp(TimerKind::Focus)),
                (
                    "code",
                    Pill::Code {
                        app: "Sample".into(),
                        code: "123456".into(),
                        ends: 60000,
                    },
                ),
            ];
            if let Some(media) = &app.media {
                pills.push(("media", Pill::Media(media.clone())));
            }
            if let Some(agent) = app.agents.as_ref().and_then(|v| v.first()) {
                pills.push(("waiting", Pill::AgentWaiting(agent.clone())));
                pills.push(("done", Pill::AgentDone(agent.clone())));
            }
            for (name, pill) in pills {
                app.pill = pill;
                for (i, f) in frames::pill(&Cx::new(&app, 0, &ink), 1920.)
                    .into_iter()
                    .enumerate()
                {
                    inspect(format!("pill-{name}-{i}"), f);
                }
            }
            let label = "Sound";
            let (tip, style) = pilune_ui::win::tip_layout(
                label,
                anchor,
                RectF {
                    x: 0.,
                    y: 0.,
                    w: 1920.,
                    h: 1080.,
                },
            );
            let node: Node<Action> = Node::new(Kind::Text(label.into(), style))
                .size(tip.w, tip.h)
                .pad(10., 6., 10., 6.)
                .bg(Color::rgb(if mode == Brightness::Dark {
                    0x2b2b2e
                } else {
                    0xf9fafc
                }))
                .color(if mode == Brightness::Dark {
                    pilune_core::color::WHITE
                } else {
                    LIGHT_INK
                })
                .radius(10.);
            assert!(contrast_ratio(LIGHT_INK, Color::rgb(0xf9fafc)) >= 4.5);
            if std::env::var_os("PILUNE_OUT").is_some() {
                save_out(
                    &format!("{mode:?}-{mat:?}-tooltip"),
                    &paint(&ink, &node, &layout(&ink, &node, tip.w, tip.h), 1.),
                );
            }
            let mut tabs = pilune_core::term::Tabs::default();
            let id = tabs.add(String::new());
            tabs.show(id, 0);
            let mut screen =
                pilune_platform::term::Screen::new(pilune_platform::term::Size(72, 10));
            screen.feed(b"Pilune terminal");
            let mut rows = Vec::new();
            view::term::update(&mut rows, &mut screen, "Cascadia Mono", 14., true);
            let f = view::term::frame(
                &tabs,
                &rows,
                &app.themes[0],
                RectF {
                    x: 0.,
                    y: 0.,
                    w: 720.,
                    h: 260.,
                },
                20.,
                0,
            );
            if mode == Brightness::Light {
                audit(&ink, &f, "terminal", &mut errors);
            }
            if std::env::var_os("PILUNE_OUT").is_some() {
                save_out(
                    &format!("{mode:?}-{mat:?}-terminal"),
                    &paint_frame(&ink, &f, 1.),
                );
            }
        }
    }
    errors.sort();
    errors.dedup();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
