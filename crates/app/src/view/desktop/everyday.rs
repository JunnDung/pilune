//! Size-specific layouts shared by the desktop and the gallery.
use super::*;

fn caption(s: &str) -> N {
    ellipsis(s, 14., 500).color(MUTED)
}

fn ring(value: f32, side: f32, color: Color, label: &str) -> N {
    let width = (side * 0.0625).min(12.);
    let arc = Shape::Ring {
        radius: (side - width) / 2. - 1.,
        width,
        value: value.clamp(0., 1.),
        color,
        track: WHITE.alpha(0.16),
    };
    let font = side * (1.25 / label.chars().count().max(1) as f32).min(0.28);
    let inner = row([text(label, font, 600)]).size(side, side).center();
    stack([shape(arc, Len::Px(side), Len::Px(side)), inner]).size(side, side)
}

pub(super) fn body(cx: &Cx, id: WidgetId, size: Size, variant: u8) -> N {
    let app = cx.app;
    let [w, h] = size.dimensions().map(|v| v as f32);
    let small = size == Size::Small;
    let large = size == Size::Large;
    let accent = cx.theme().accent_light;
    let center = |n| col([n]).size(w, h).pad(14., 10., 14., 10.).center();
    let empty = |label: &str| {
        center(
            col([
                super::super::widget::badge(cx, id, 28.),
                wrapped(label, 14., 2).color(MUTED),
            ])
            .gap(12.)
            .align(Align::Center),
        )
    };
    let pair = |a: N, b: N| {
        if size == Size::Medium {
            center(row([a, b.grow()]).gap(20.).align(Align::Center))
        } else {
            center(
                col([a, b])
                    .gap(if large { 20. } else { 6. })
                    .align(Align::Center),
            )
        }
    };
    let gauge = |s: &str, v| {
        if variant == 1 {
            ring(
                v,
                if large {
                    224.
                } else if small {
                    104.
                } else {
                    130.
                },
                accent,
                s,
            )
        } else {
            let width = if large {
                306.
            } else if small {
                134.
            } else {
                180.
            };
            let font = (width / (s.chars().count().max(1) as f32 * 0.63)).min(if large {
                96.
            } else {
                62.
            });
            col([
                text(s, font, 600),
                shape(
                    Shape::Bar {
                        value: v,
                        color: accent,
                        track: WHITE.alpha(0.15),
                    },
                    Len::Px(width),
                    Len::Px(5.),
                ),
            ])
            .gap(8.)
            .align(Align::Center)
        }
    };
    let name = app.cluster_name(id);
    match id {
        "battery" => {
            let Some(b) = &app.battery else {
                return empty(t!("Không có pin", "No battery"));
            };
            pair(
                gauge(&format!("{}%", b.percent), b.percent as f32 / 100.),
                caption(if b.charging {
                    t!("Đang sạc", "Charging")
                } else {
                    name
                }),
            )
        }
        "timer" | "focus" => {
            let focus = id == "focus";
            let timer = app
                .saved
                .timer
                .as_ref()
                .filter(|t| (t.kind == TimerKind::Focus) == focus);
            let time = timer.map_or_else(
                || if focus { "25:00" } else { "05:00" }.into(),
                |t| panel::fmt_mmss(t.ends_at.saturating_sub(app.unix()).clamp(0, i64::from(t.total)) as u32),
            );
            let left = timer.map_or(1., |t| {
                (t.ends_at.saturating_sub(app.unix()) as f32 / t.total.max(1) as f32).clamp(0., 1.)
            });
            pair(gauge(&time, left), caption(name))
        }
        "device_batteries" | "world_clock" | "progress" if id != "progress" || variant == 0 => {
            let mut items = vec![];
            let side = if small {
                110.
            } else if large {
                118.
            } else {
                84.
            };
            let item =
                |n, label: &str| col([n, caption(label)]).gap(7.).align(Align::Center).grow();
            if id == "world_clock" {
                for city in &app.config.world_clock.places {
                    let Some(((hour, minute), _)) = time::city_now(app, city) else {
                        continue;
                    };
                    let face = if variant == 1 {
                        super::super::widget::clock(cx, hour, minute, true).shrink(side / 150.)
                    } else {
                        text(
                            format!("{hour:02}:{minute:02}"),
                            if large || small { 40. } else { 32. },
                            600,
                        )
                    };
                    items.push(item(face, time::zones::display_name(city)));
                }
                if items.is_empty() {
                    return empty(t!("Thêm thành phố", "Add city"));
                }
            } else if id == "progress" {
                if let Some(Block::Lines(lines)) = app.face(id).unwrap_or_default().card.first() {
                    for line in lines {
                        if let widget::Track::Under(v) = line.track {
                            items.push(item(
                                ring(v, side, accent, &format!("{}%", (v * 100.) as u32)),
                                &line.title,
                            ));
                        }
                    }
                }
            } else {
                for d in machine::device_batteries(app) {
                    let Some(v) = d.percent else { continue };
                    let label = format!("{v}%");
                    let n = if variant == 1 {
                        ring(v as f32 / 100., side, accent, &label)
                    } else {
                        col([
                            icon(machine::device_icon(d.kind), 24.).color(accent),
                            text(label, if small || large { 42. } else { 30. }, 600),
                        ])
                        .gap(6.)
                        .align(Align::Center)
                    };
                    items.push(item(n, &d.name));
                }
                if items.is_empty() {
                    return empty(t!("Không có thiết bị", "No devices"));
                }
            }
            items.truncate(if small {
                1
            } else if large {
                4
            } else if id == "world_clock" {
                2
            } else {
                3
            });
            if large && items.len() > 2 {
                let last = items.split_off(2);
                center(col([row(items).gap(10.), row(last).gap(10.)]).gap(12.))
            } else {
                center(row(items).gap(8.))
            }
        }
        "progress" => {
            let c = app.clock;
            if c.month == 0 {
                return empty(name);
            }
            let first = time::day_number(c.year, 1, 1);
            let elapsed = time::day_number(c.year, c.month, c.day) - first;
            let count = time::day_number(c.year + 1, 1, 1) - first;
            let cols = if small { 21 } else { 31 };
            let pitch: f32 = if small {
                5.5
            } else if large {
                10.
            } else {
                8.
            };
            let dots = (0..count)
                .step_by(cols)
                .map(|start| {
                    row((start..(start + cols as i64).min(count))
                        .map(|i| {
                            let color = if i < elapsed {
                                accent
                            } else if i == elapsed {
                                WHITE
                            } else {
                                WHITE.alpha(0.19)
                            };
                            Node::new(Kind::Space)
                                .size(pitch - 2., pitch - 2.)
                                .radius(pitch / 2.)
                                .bg(color)
                        })
                        .collect::<Vec<_>>())
                    .gap(2.)
                })
                .collect::<Vec<_>>();
            let title = row([
                text(c.year.to_string(), 17., 600),
                caption(&format!("{}%", elapsed * 100 / count)),
            ])
            .gap(14.);
            center(
                col([title, col(dots).gap(2.)])
                    .gap(10.)
                    .align(Align::Center),
            )
        }
        "countdown" => {
            let face = app.face(id).unwrap_or_default();
            if variant == 1
                && let Some(Block::Lines(lines)) =
                    face.card.iter().find(|b| matches!(b, Block::Lines(_)))
            {
                let list = lines
                    .iter()
                    .take(if large {
                        5
                    } else if small {
                        2
                    } else {
                        3
                    })
                    .map(|line| {
                        let value = ellipsis(&line.value, 15., 600).color(accent);
                        if small {
                            col([ellipsis(&line.title, 14., 600), value])
                        } else {
                            row([
                                col([ellipsis(&line.title, 15., 600), caption(&line.sub)]).grow(),
                                value,
                            ])
                            .gap(8.)
                        }
                    })
                    .collect::<Vec<_>>();
                return center(
                    col(list)
                        .gap(if large { 16. } else { 6. })
                        .w(Len::Px(w - 36.)),
                );
            }
            let Some(Block::Hero(hero)) = face.card.first() else {
                return empty(name);
            };
            let font = (if small { 130. } else { 180. }
                / (hero.value.chars().count().max(1) as f32 * 0.65))
                .min(if large { 92. } else { 50. });
            pair(
                col([
                    ellipsis(&hero.value, font, 600).color(accent),
                    caption(&hero.unit),
                ])
                .align(Align::Center),
                wrapped(&hero.note, 15., 2),
            )
        }
        "calendar" if variant == 1 => {
            let face = app.face(id).unwrap_or_default();
            let Some(Block::Month(m)) = face.card.first() else {
                return empty(name);
            };
            let height = if large { 38. } else { 16. };
            let cell = |s: &str, color, today| {
                let n = row([text(s, if large { 15. } else { 11. }, 500).color(color)])
                    .size(if large { 34. } else { 18. }, height)
                    .center();
                row([if today {
                    n.bg(accent).radius(height / 2.)
                } else {
                    n
                }])
                .grow()
                .center()
            };
            let mut rows = vec![
                row([ellipsis(&m.title, if small { 12. } else { 17. }, 600).grow()])
                    .h(Len::Px(28.)),
            ];
            rows.push(row(app
                .config
                .calendar
                .week_start
                .names()
                .map(|s| cell(s, MUTED, false))));
            rows.extend(m.days.chunks(7).map(|week| {
                row(week
                    .iter()
                    .map(|d| {
                        cell(
                            &d.day.to_string(),
                            if d.today {
                                BLACK
                            } else if d.dim {
                                WHITE.alpha(0.38)
                            } else {
                                WHITE
                            },
                            d.today,
                        )
                    })
                    .collect::<Vec<_>>())
            }));
            center(col(rows).w(Len::Px(w - 28.)))
        }
        "calendar" => {
            let c = app.clock;
            if c.month == 0 {
                return empty(name);
            }
            let day = col([
                text(c.day.to_string(), if large { 92. } else { 58. }, 600).color(accent),
                caption(&app.bar_date()),
            ])
            .align(Align::Center);
            if small && variant == 0 {
                return center(day);
            }
            let events = days::merged_events(app);
            let dn = time::day_number(c.year, c.month, c.day);
            let mut next = vec![];
            let limit = if large {
                if variant == 0 { 3 } else { 6 }
            } else {
                2
            };
            for offset in 0..if variant == 0 { 1 } else { 7 } {
                for e in days::events_on_day(&events, dn + offset) {
                    if offset == 0 && !e.all_day && e.start_hm < (c.hour, c.minute) {
                        continue;
                    }
                    let (_, m, d) = time::date_of(dn + offset);
                    let date = if offset == 0 {
                        t!("Hôm nay", "Today").into()
                    } else {
                        pilune_core::fmt::month_day(m, d)
                    };
                    let at = if e.all_day {
                        date
                    } else {
                        format!("{date}  {:02}:{:02}", e.start_hm.0, e.start_hm.1)
                    };
                    next.push(col([
                        ellipsis(at, 13., 600).color(accent),
                        ellipsis(&e.title, 15., 600),
                    ]));
                    if next.len() == limit {
                        break;
                    }
                }
                if next.len() == limit {
                    break;
                }
            }
            if next.is_empty() {
                next.push(caption(t!("Không có sự kiện", "No events")))
            }
            let agenda = col(next).gap(10.);
            if variant == 0 {
                pair(day, agenda.align(Align::Center))
            } else {
                center(col([caption(name), agenda]).gap(10.).w(Len::Px(w - 36.)))
            }
        }
        "weather" => {
            let Some(data) = online::home_weather(app) else {
                return empty(name);
            };
            let city = row([
                icon(data.icon, 21.).color(accent),
                caption(&data.city).grow(),
            ])
            .gap(6.);
            let now = col([
                text(&data.temp, if large { 80. } else { 46. }, 600),
                caption(data.condition),
            ])
            .align(Align::Center);
            let forecast = |at: &str, glyph, temp: &str| {
                if small {
                    row([
                        ellipsis(at, 13., 500).grow(),
                        icon(glyph, 18.).color(accent),
                        text(temp, 13., 600),
                    ])
                    .gap(5.)
                } else {
                    col([
                        caption(at),
                        icon(glyph, if large { 32. } else { 24. }).color(accent),
                        text(temp, 15., 600),
                    ])
                    .gap(6.)
                    .align(Align::Center)
                    .grow()
                }
            };
            let details = match variant {
                3 => {
                    let sun = app.face("sun").unwrap_or_default();
                    let [
                        Block::Hero(widget::Hero {
                            mark: widget::Mark::Arc(v),
                            ..
                        }),
                        Block::Tiles(times),
                        ..,
                    ] = sun.card.as_slice()
                    else {
                        return empty(name);
                    };
                    let times = row(times
                        .iter()
                        .take(2)
                        .map(|t| {
                            col([text(&t.value, 15., 600), caption(&t.label)]).align(Align::Center)
                        })
                        .collect::<Vec<_>>())
                    .gap(if small { 24. } else { 60. });
                    col([
                        super::super::widget::arc(cx, *v).shrink(if large { 2.2 } else { 1. }),
                        times,
                    ])
                    .gap(5.)
                    .align(Align::Center)
                }
                0 if small => now.clone(),
                _ => {
                    let mut cells = vec![];
                    if variant == 2 {
                        use online::weather::{day_title, local_day, wmo_icon};
                        if let Some(rep) = &app.widgets.online.weather
                            && let Some(fc) = &rep.forecast
                        {
                            let today = local_day(app.unix(), rep.utc_offset);
                            for d in fc
                                .daily
                                .iter()
                                .filter(|d| local_day(d.time, rep.utc_offset) > today)
                                .take(if small { 3 } else { 4 })
                            {
                                cells.push(forecast(
                                    day_title(d.time, today, rep.utc_offset),
                                    wmo_icon(d.code, true),
                                    &format!("{:.0}°/{:.0}°", d.temp_min, d.temp_max),
                                ));
                            }
                        }
                    } else {
                        for (at, glyph, temp) in data
                            .next_hours
                            .iter()
                            .take(if small || variant == 0 { 3 } else { 4 })
                        {
                            cells.push(forecast(at, glyph, temp));
                        }
                    }
                    if cells.is_empty() {
                        caption(t!("Mở để xem", "Open to view"))
                    } else if small {
                        col(cells).gap(10.)
                    } else {
                        row(cells).gap(4.)
                    }
                }
            };
            let body = if large && variant != 3 {
                col([now, details]).gap(30.).align(Align::Center)
            } else if variant == 0 && !small {
                row([now.w(Len::Px(116.)), details.grow()]).gap(10.)
            } else {
                details
            };
            center(
                col([city, body])
                    .w(Len::Px(w - 36.))
                    .gap(if large { 24. } else { 11. })
                    .align(Align::Center),
            )
        }
        _ => empty(name),
    }
}
