// Language is process-wide. Keep this matrix in its own test binary.
use pilune::view::{self, Cx};
use pilune_core::color::{Color, LIGHT_INK};
use pilune_core::data::{Bitmap, Clock, MonitorInfo, Rect};
use pilune_core::look::{Brightness, Material, blend_over, contrast_ratio};
use pilune_core::msg::{Action, Event, Msg};
use pilune_core::sample;
use pilune_core::settings::mail::{Provider, Step, Wizard};
use pilune_core::settings::{Do as SettingsDo, Settings, Tab};
use pilune_core::widget::mail;
use pilune_ui::node::{Fill, Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

const NOW: i64 = 1_798_182_300;

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn blit_over(dst: &mut Bitmap, src: &Bitmap, ox: i32, oy: i32) {
    for sy in 0..src.h {
        let dy = oy + sy as i32;
        if dy < 0 || dy >= dst.h as i32 {
            continue;
        }
        for sx in 0..src.w {
            let dx = ox + sx as i32;
            if dx < 0 || dx >= dst.w as i32 {
                continue;
            }
            let si = ((sy * src.w + sx) * 4) as usize;
            let di = ((dy as u32 * dst.w + dx as u32) * 4) as usize;
            let sa = src.px[si + 3] as u32;
            let inv = 255 - sa;
            for c in 0..3 {
                let v = src.px[si + c] as u32 + (dst.px[di + c] as u32 * inv + 127) / 255;
                dst.px[di + c] = v.min(255) as u8;
            }
            dst.px[di + 3] = 255;
        }
    }
}

#[test]
fn manual_mail_form_renders_across_languages_themes_and_widths() {
    let ink = Ink::new().unwrap();
    let backdrop = sample_pic(&ink, "backdrop");
    let out_dir = std::env::var("PILUNE_OUT").ok();

    for (lang, is_en) in [("vi", false), ("en", true)] {
        pilune_core::lang::set_english(is_en);
        for (theme_name, mode, mat) in [
            ("dark", Brightness::Dark, Material::Solid),
            ("light", Brightness::Light, Material::Solid),
            ("liquid-dark", Brightness::Dark, Material::LiquidGlass),
            ("liquid-light", Brightness::Light, Material::LiquidGlass),
        ] {
            for (size_name, mon_w, mon_h) in [("wide", 1920, 1080), ("narrow", 720, 620), ("narrow-short", 720, 500)] {
                for (case_name, host, sec) in [
                    ("public-plain", "imap.example.com", mail::Security::Plain),
                    ("lan-plain", "192.168.1.20", mail::Security::Plain),
                    ("starttls", "mail.congty.vn", mail::Security::StartTls),
                ] {
                    if size_name == "narrow-short" && case_name != "public-plain" {
                        continue;
                    }
                    let mut app = sample::app(&|name| sample_pic(&ink, name));
                    app.on(
                        0,
                        Msg::Event(Event::Clock(Clock {
                            unix: NOW,
                            year: 2026,
                            month: 12,
                            day: 25,
                            weekday: 4,
                            hour: 14,
                            minute: 5,
                        })),
                    );
                    app.monitors = vec![MonitorInfo {
                        rect: Rect { x: 0, y: 0, w: mon_w, h: mon_h },
                        scale: 1.0,
                        hz: 60,
                    }];
                    app.on(100, Msg::Do(0, Action::Settings(SettingsDo::SetBrightness(mode))));
                    app.on(110, Msg::Do(0, Action::Settings(SettingsDo::SetMaterial(mat))));
                    let mut wizard = Wizard {
                        step: Step::Form(Provider::Other),
                        email: "an@congty.vn".into(),
                        host: Some(host.into()),
                        port: if sec == mail::Security::StartTls { "1143".into() } else { String::new() },
                        login: "an.nguyen".into(),
                        security: sec,
                        ..Default::default()
                    };
                    wizard.password.0 = "secret-password".into();
                    let s = Settings { tab: Tab::Mail, mail: wizard, ..Default::default() };
                    let cx = Cx::new(&app, 0, &ink);
                    let f = pilune::frames::settings(&cx, &s);
                    let win_sz = view::settings::window_size(&cx);
                    let scale = view::settings::window_scale(
                        Rect { x: 0, y: 0, w: mon_w, h: mon_h },
                        1.0,
                        win_sz,
                    );
                    let mut node = f.content.clone();
                    if node.fill.is_none() {
                        node.fill = Some(f.fill.clone());
                    }
                    let laid = layout(&ink, &node, f.rect.w, f.rect.h);

                    let mut texts = Vec::new();
                    walk(&node, &laid, &mut |n, l| {
                        assert!(
                            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
                            "{lang}-{theme_name}-{size_name}-{case_name}: {:?} overflow {:?}",
                            n.label,
                            l.rect
                        );
                        if let Kind::Text(t, _) = &n.kind {
                            texts.push(t.clone());
                        }
                        if n.scroll && l.rect.x >= 200.0 {
                            let grip = l.rect.x + l.rect.w - 6.0;
                            walk(n, l, &mut |cn, cl| {
                                if let Kind::Text(s, _) = &cn.kind {
                                    assert!(
                                        cl.rect.x + cl.rect.w <= grip,
                                        "{s:?} overlaps scrollbar at {grip}: {:?}",
                                        cl.rect
                                    );
                                }
                            });
                        }
                    });
                    let joined = texts.join(" | ");
                    if case_name == "public-plain" {
                        let expected = if is_en { "outside a private network" } else { "ngoài mạng riêng" };
                        assert!(joined.contains(expected), "missing stronger warning in {joined}");
                    } else if case_name == "lan-plain" {
                        let expected = if is_en { "Use only on a private network" } else { "Chỉ dùng trong mạng riêng" };
                        assert!(joined.contains(expected), "missing private-network warning in {joined}");
                    }

                    if mode == Brightness::Light && mat == Material::Solid && size_name == "wide" {
                        fn erase<A>(n: &mut Node<A>) {
                            match &mut n.kind {
                                Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k.iter_mut().for_each(erase),
                                Kind::Text(..) | Kind::Input { .. } | Kind::Icon(..) => n.kind = Kind::Space,
                                _ => {}
                            }
                        }
                        let mut bg_node = node.clone();
                        erase(&mut bg_node);
                        let paper = paint(&ink, &bg_node, &laid, 1.0);
                        walk(&f.content, &laid, &mut |n, l| {
                            if let Kind::Text(t, _) = &n.kind
                                && !t.trim().is_empty()
                            {
                                let x = (l.rect.x + l.rect.w * 0.5) as u32;
                                let y = (l.rect.y + l.rect.h * 0.5) as u32;
                                if x < paper.w && y < paper.h {
                                    let i = ((y * paper.w + x) * 4) as usize;
                                    let p = &paper.px[i..i + 4];
                                    let bg = Color { r: p[2], g: p[1], b: p[0], a: 1.0 };
                                    let fg = n.color.unwrap_or(LIGHT_INK);
                                    let ratio = contrast_ratio(blend_over(fg, bg), bg);
                                    assert!(
                                        ratio >= 4.5,
                                        "{lang}-{case_name} low contrast {ratio:.2} for {t:?} ({fg:?} on {bg:?})"
                                    );
                                }
                            }
                        });
                    }

                    if let Some(dir) = &out_dir {
                        let painted = paint(&ink, &node, &laid, scale);
                        let out_bmp = if mat == Material::LiquidGlass {
                            let bg_n: Node<Action> = Node::new(Kind::Space)
                                .size(painted.w as f32 + 32.0, painted.h as f32 + 32.0)
                                .fill(if mode == Brightness::Light {
                                    Fill::Color(Color::rgb(0xdce3ee))
                                } else {
                                    Fill::Pic(backdrop.clone())
                                });
                            let bg_l = layout(&ink, &bg_n, painted.w as f32 + 32.0, painted.h as f32 + 32.0);
                            let mut sheet = paint(&ink, &bg_n, &bg_l, 1.0);
                            blit_over(&mut sheet, &painted, 16, 16);
                            sheet
                        } else {
                            painted
                        };
                        let dir_path = std::path::Path::new(dir);
                        std::fs::create_dir_all(dir_path).unwrap();
                        save_png(
                            &out_bmp,
                            &dir_path.join(format!("mail-form-{lang}-{theme_name}-{size_name}-{case_name}.png")),
                        )
                        .unwrap();
                    }
                }
            }
        }
    }
    pilune_core::lang::set_english(false);
}
