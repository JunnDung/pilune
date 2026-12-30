//! Orbit is opt-in. The existing renderer owns layout, interaction and motion.
use pilune_core::color::{Color, WHITE, mix_color};
use pilune_core::msg::Action;
use pilune_ui::Frame;
use pilune_ui::node::{Fill, Kind, Node, Shape, Len, shape, stack, row, icon, Key, Motion};
use super::Cx;

pub const LILAC: Color = Color::rgb(0xb7a6ff);
pub const ICE: Color = Color::rgb(0xccf7ff);
pub const SECONDARY: Color = Color::rgb(0xb5c4dd);
const LAYER: Color = Color::rgb(0x9ebaf1);

// One ramp across every cluster, longer color transitions on reading surfaces.
pub fn frame(cx: &Cx, f: &mut Frame<Action>) {
    let theme = cx.theme();
    if let Fill::Down(stops) | Fill::Fade(stops) = &f.fill
        && stops.first().is_some_and(|s| s.1 == theme.top)
    {
        f.fill = if f.rect.h <= 60. {
            Fill::Fade(vec![(0., mix_color(theme.top, LAYER, 0.13)), (0.095, theme.top),
                (0.73, mix_color(theme.top, theme.deep, 0.5)), (1., theme.deep)])
        } else {
            let h = f.rect.h.min(320.);
            Fill::Down(vec![(0., mix_color(theme.top, LILAC, 0.07)), (h*0.23, theme.top),
                (h*0.78, mix_color(theme.top, theme.deep, 0.7)), (h, theme.deep)])
        };
    } else if let Fill::Color(c) = &f.fill && *c == theme.surface.menu {
        f.fill = Fill::Fade(vec![(0., mix_color(theme.top, LAYER, 0.05)),(1.,mix_color(theme.deep,theme.top,0.25))]);
    }
    style(&mut f.content, theme.accent);
}

// Recolor neutral UI paint. Preserve warning/health colors, artwork and
// thumbnails and leave transparent hit areas and text measurements untouched.
fn style(n: &mut Node<Action>, accent: Color) {
    if let Some(c) = n.hover && c.alpha(1.) == WHITE && c.a > 0. && c.a <= 0.28 {
        n.hover = Some(accent.alpha((c.a * 1.15).clamp(0.10, 0.23)));
    }
    if let Some(Fill::Color(c)) = &mut n.fill
        && c.alpha(1.) == WHITE && (0.03..=0.19).contains(&c.a)
        && !matches!(n.kind, Kind::Space)
    {
        *c = LAYER.alpha(c.a * 1.14);
    }
    if n.color == Some(pilune_core::color::MUTED) {
        n.color = Some(match &n.kind {
            Kind::Text(_, t) if t.weight >= 600 && t.size >= 12.5 => ICE,
            _ => SECONDARY,
        });
    }
    match &mut n.kind {
        Kind::Row(v) | Kind::Col(v) | Kind::Stack(v) => {
            for child in v { style(child, accent); }
        }
        Kind::Shape(Shape::Bar { track, .. } | Shape::Ring { track, .. })
            if track.alpha(1.) == WHITE && track.a > 0. => *track = LAYER.alpha(track.a.max(0.17)),
        _ => {}
    }
}

pub fn gauge(cx: &Cx, name: &str, image: &'static str, value: u8) -> Node<Action> {
    let hue = match name {
        "RAM" => LILAC,
        "GPU" => Color::rgb(0x9fccff),
        "Disk" => Color::rgb(0xffcb89),
        _ => cx.theme().accent,
    };
    let color = if value >= 95 { pilune_core::color::WARN } else { hue };
    let ring = shape(Shape::Ring {
        radius: 10.1, width: 2., value: f32::from(value.min(100))/100.,
        color, track: hue.alpha(0.18)
    },Len::Px(23.),Len::Px(23.)).key(Key::at("orbit-usage", name), Motion::Value);
    let center = row([icon(image, 13.)]).size(23.,23.).center();
    stack([ring,center]).size(23.,23.)
}

pub fn round_targets(n: &mut Node<Action>, radius: f32) {
    if n.hover.is_some() && n.radius == 0. {
        n.radius = radius;
    }
    if let Kind::Row(v) | Kind::Col(v) | Kind::Stack(v) = &mut n.kind {
        for child in v { round_targets(child, radius); }
    }
}
