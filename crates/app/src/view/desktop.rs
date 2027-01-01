//! Compact desktop faces and the shared desktop action list.
use super::{Cx, ellipsis, panel};
use pilune_core::color::{MUTED, WHITE};
use pilune_core::data::{MediaKey, TimerKind};
use pilune_core::widget::{self, Bit, Block, Tone, WidgetId, days, machine, online, time};
use pilune_core::{
    desktop::{Do, Size},
    msg::{Action, Menu, Place},
    t,
};
use pilune_ui::node::{
    Align, Gesture, Key, Kind, Len, Motion, Node, Shape, TextStyle, col, icon, pic, row, shape, stack, text,
};

type N = Node<Action>;

pub(super) fn actions(id: WidgetId) -> [(&'static str, Do); 7] {
    [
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

fn wrapped(s: &str, size: f32, lines: u32) -> N {
    Node::new(Kind::Text(s.into(), TextStyle { lines, ..TextStyle::new(size, 600) }))
}

fn meter(cx: &Cx, value: f32) -> N {
    let (color, track) = (cx.theme().accent_light, WHITE.alpha(0.12));
    shape(Shape::Ring { radius: 40., width: 7., value, color, track }, Len::Px(90.), Len::Px(90.))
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

pub(crate) fn face(cx: &Cx, id: WidgetId, size: Size) -> N {
    let app = cx.app;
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
    let summary = |content| headed(header(), content);
    let empty = || summary(caption(t!("Mở để xem", "Open to view")));
    let body = match id {
        "clock" => {
            let time = col([fact(&app.bar_time(), &app.bar_date()).align(Align::Center)]).center();
            if large {
                inset(
                    col([super::widget::clock(cx, app.clock.hour, app.clock.minute), time])
                        .gap(20.)
                        .align(Align::Center),
                )
            } else {
                inset(time)
            }
        }
        "music" => match &app.media {
            None => empty(),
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
                    |p| pic(p, side, side).radius(if small { 22. } else { 15. }),
                );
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
                    if large {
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
                    );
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
    col([body])
        .size(w, h)
        .radius(22.)
        .button(name, Action::Open(open))
        .on(Gesture::Right, Action::Open(Place::Menu(Menu::Desktop(id))))
}
