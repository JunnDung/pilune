//! App drawer page layout inside the Home panel.

use pilune_core::{t, tf};
use pilune_core::color::{MUTED, TILE, WHITE};
use pilune_core::data::AppWindow;
use pilune_core::msg::Action;
use pilune_core::settings;
use pilune_ui::node::{
    Align, Fill, Key, Len, Motion, Node, col, icon, row, space, stack, text,
};

use super::{Cx, ellipsis, small_button};
use super::panel::{HOME_HEADER_H, PANEL_W, page_title};

pub const BODY_KEY: Key = super::key_const("drawer-body");
const SCREEN_MARGIN_H: f32 = 56.0;
pub const APP_PAGE_TOP: f32 = 84.0;
const FOOTER_H: f32 = 38.0;

/// Panel width for the current Home page (logical px).
pub fn panel_width(cx: &Cx) -> f32 {
    let base = PANEL_W;
    let Some(app_id) = cx.app.extra_page().and_then(|p| p.app()) else {
        return base;
    };
    let Some(d) = cx.app.drawer.docked_for(app_id) else {
        return base;
    };
    let min_w = d.min_w.max(0) as f32;
    min_w.max(base).min(max_panel_width(cx))
}

fn max_panel_width(cx: &Cx) -> f32 {
    let scale = cx
        .app
        .monitors
        .get(cx.monitor)
        .map(|m| m.scale)
        .filter(|s| *s > 0.0 && s.is_finite())
        .unwrap_or(1.0);
    let work_w = cx
        .app
        .monitors
        .get(cx.monitor)
        .map(|m| m.rect.w as f32 / scale)
        .unwrap_or(cx.screen_w());
    (work_w - SCREEN_MARGIN_H * 2.0).max(PANEL_W)
}

/// Body height for the docked app: 16:9 of width plus chrome, within the panel.
pub fn body_height(cx: &Cx, width: f32, max_h: f32) -> f32 {
    let count = cx.app.config.pill.pages.len() + 1;
    let footer = if count > 1 { FOOTER_H } else { 0.0 };
    let header = HOME_HEADER_H;
    let want = width * 9.0 / 16.0 + APP_PAGE_TOP;
    let cap = (max_h - header - footer).max(120.0);
    let body = cap.min(want);
    if let Some(app_id) = cx.app.extra_page().and_then(|p| p.app())
        && let Some(d) = cx.app.drawer.docked_for(app_id)
    {
        let min_h = d.min_h.max(0) as f32;
        if min_h > 0.0 && min_h <= cap {
            return min_h.max(body.min(cap));
        }
    }
    body
}

fn width_at(app: &pilune_core::app::App, page: usize) -> f32 {
    if page == 0 {
        return PANEL_W;
    }
    app.config
        .pill
        .pages
        .get(page - 1)
        .and_then(|p| p.app())
        .and_then(|id| app.drawer.docked_for(id))
        .map(|d| PANEL_W.max(d.min_w.max(0) as f32))
        .unwrap_or(PANEL_W)
}

/// True when paging should skip the slide animation (different panel widths).
pub fn skip_page_slide(app: &pilune_core::app::App, from: usize, to: usize) -> bool {
    (width_at(app, from) - width_at(app, to)).abs() > 0.5
}

pub fn page_app(cx: &Cx, max_h: f32) -> Node<Action> {
    let w = panel_width(cx);
    let body_h = body_height(cx, w, max_h);
    let page = cx.app.page_index();
    let count = cx.app.config.pill.pages.len() + 1;
    let footer = if count > 1 { FOOTER_H } else { 0.0 };
    let app_id = cx.app.extra_page().and_then(|p| p.app()).unwrap_or("");
    let name = cx
        .app
        .apps
        .iter()
        .find(|a| a.id == app_id)
        .map(|a| a.name.as_str())
        .unwrap_or_else(|| cx.app.extra_page().map_or(app_id, |p| p.name.as_str()));

    let docked = cx.app.drawer.docked_for(app_id).is_some();
    let mut controls = vec![ellipsis(page_title(cx, page), 19.0, 650).color(WHITE).grow()];
    if docked {
        controls.push(small_button(t!("Trả về desktop", "Return to desktop"), Action::DrawerReturn));
    }
    let header = row(controls)
    .align(Align::Center)
    .pad(20.0, 0.0, 16.0, 0.0)
    .gap(12.0)
    .h(Len::Px(HOME_HEADER_H));

    let body = app_body(cx, w, body_h, app_id, name, docked);
    let mut kids = vec![header, body];
    if count > 1 {
        kids.push(page_dots(cx, page, count, footer));
    }
    let mut page = col(kids).w(Len::Px(w));
    if let Some(msg) = cx.app.drawer.pending.as_deref() {
        page = stack([page, pending_overlay(msg, w)]).w(Len::Px(w));
    }
    page
}

fn app_body(cx: &Cx, w: f32, h: f32, app_id: &str, name: &str, docked: bool) -> Node<Action> {
    let show_docked = docked && cx.app.drawer.external_drag().is_none();
    let inner = if show_docked {
        space().size(w, h).key(BODY_KEY, Motion::Slide)
    } else {
        empty_pick(cx, app_id, name, w, h)
    };
    stack([inner]).w(Len::Px(w)).h(Len::Px(h))
}

fn pending_banner(msg: &str) -> Node<Action> {
    row([ellipsis(msg, 13.0, 500).color(MUTED)])
        .pad(14.0, 12.0, 14.0, 12.0)
        .bg(TILE)
        .radius(12.0)
        .w(Len::Fill(1.0))
}

fn pending_overlay(msg: &str, w: f32) -> Node<Action> {
    stack([pending_banner(msg)])
        .pad(12.0, 10.0, 12.0, 10.0)
        .w(Len::Px(w))
        .over()
}

fn empty_pick(cx: &Cx, _app_id: &str, name: &str, w: f32, h: f32) -> Node<Action> {
    let wins = cx.app.drawer_open_windows();
    if wins.is_empty() {
        let open = tf!("Mở {name}", "Open {name}");
        return col([
            space().grow(),
            row([icon("f-apps", 22.0), ellipsis(open.clone(), 15.0, 600).grow()])
                .gap(10.0)
                .pad(14.0, 16.0, 14.0, 16.0)
                .bg(TILE)
                .radius(14.0)
                .button(open.clone(), Action::DrawerOpenApp)
                .tip(open),
            space().grow(),
        ])
        .size(w, h)
        .pad(12.0, 0.0, 12.0, 0.0)
        .center();
    }
    let rows: Vec<Node<Action>> = wins.iter().map(|w| window_row(cx, w)).collect();
    col(rows)
        .gap(6.0)
        .pad(12.0, 8.0, 12.0, 8.0)
        .scroll()
        .max_h(h)
        .w(Len::Px(w))
}

fn window_row(cx: &Cx, win: &AppWindow) -> Node<Action> {
    let title = if win.title.trim().is_empty() {
        t!("(Không tiêu đề)", "(Untitled)").to_string()
    } else {
        win.title.clone()
    };
    let entry = cx.app.apps.iter().find(|a| a.windows.iter().any(|w| w.id == win.id));
    let pic = entry
        .and_then(|e| cx.app_pic(e, 22.0))
        .unwrap_or_else(|| icon("f-apps", 22.0));
    row([pic, ellipsis(&title, 13.0, 550).grow()])
        .gap(10.0)
        .pad(10.0, 12.0, 10.0, 12.0)
        .bg(TILE)
        .hover(WHITE.alpha(0.13))
        .radius(12.0)
        .button(title.clone(), Action::DrawerPickWindow(win.id))
        .tip(title)
}

fn page_dots(cx: &Cx, page: usize, count: usize, footer: f32) -> Node<Action> {
    let dots = (0..count)
        .map(|i| {
            let active = page == i;
            let dot = space()
                .size(if active { 18.0 } else { 6.0 }, 6.0)
                .radius(3.0)
                .bg(WHITE.alpha(if active { 0.94 } else { 0.38 }));
            let name = page_title(cx, i);
            let n = i + 1;
            row([dot])
                .size(28.0, 28.0)
                .center()
                .radius(14.0)
                .hover(WHITE.alpha(0.08))
                .button(
                    tf!("{name}, trang {n} trên {count}", "{name}, page {n} of {count}"),
                    Action::Settings(settings::Do::PillPage(i)),
                )
        })
        .collect::<Vec<_>>();
    row([space().grow(), row(dots), space().grow()])
        .pad(46.0, 0.0, 18.0, 7.0)
        .h(Len::Px(footer))
        .align(Align::Center)
}

/// Drop hint shown on Home while an external window is dragged over the pill.
pub fn drop_overlay(_cx: &Cx, app_name: &str) -> Node<Action> {
    let label = tf!(
        "Thả vào đây để giữ {app_name} trong pill",
        "Drop here to keep {app_name} in the pill"
    );
    row([text(label, 14.0, 600).color(WHITE)])
        .pad(16.0, 14.0, 16.0, 14.0)
        .bg(WHITE.alpha(0.14))
        .radius(14.0)
        .w(Len::Fill(1.0))
        .center()
}

/// Full-panel drop target while an external window is dragged onto the pill.
pub fn panel_drop_overlay(cx: &Cx) -> Option<Node<Action>> {
    let drag = cx.app.drawer.external_drag()?;
    let name = cx
        .app
        .apps
        .iter()
        .find(|a| a.id == drag.app_id)
        .map(|a| a.name.as_str())
        .unwrap_or(&drag.app_id);
    Some(
        stack([drop_overlay(cx, name)])
            .fill(Fill::Color(pilune_core::color::BLACK.alpha(0.86)))
            .w(Len::Fill(1.0))
            .h(Len::Fill(1.0))
            .over(),
    )
}

/// Preview strip for an app page in settings.
pub fn app_page_preview(cx: &Cx, app_id: &str) -> Node<Action> {
    let name = cx
        .app
        .apps
        .iter()
        .find(|a| a.id == app_id)
        .map(|a| a.name.as_str())
        .unwrap_or_else(|| cx.app.extra_page().map_or(app_id, |p| p.name.as_str()));
    let state = if cx.app.drawer.docked_for(app_id).is_some() {
        t!("Đang giữ trong pill", "Docked in pill")
    } else if cx.app.drawer_open_windows().iter().any(|w| {
        cx.app.apps.iter().any(|a| a.id == app_id && a.windows.iter().any(|x| x.id == w.id))
    }) {
        t!("Có cửa sổ mở", "Has open windows")
    } else {
        t!("Chưa mở", "Not running")
    };
    let entry = cx.app.apps.iter().find(|a| a.id == app_id);
    col([
        entry
            .and_then(|e| cx.app_pic(e, 28.0))
            .unwrap_or_else(|| icon("f-apps", 28.0)),
        ellipsis(name, 13.0, 600),
        ellipsis(state, 12.0, 500).color(MUTED),
    ])
    .gap(6.0)
    .center()
}

#[cfg(test)]
mod sizing_tests {
    use super::*;
    use pilune_core::app::App;
    use pilune_core::config::{Config, PillPage};
    use pilune_core::data::Saved;
    use std::rc::Rc;

    #[test]
    fn header_body_footer_fit_max_h() {
        let ink = Rc::new(pilune_ui::Ink::new().unwrap());
        let mut app = App::new(Config::default(), Saved::default());
        app.config.pill.pages.push(PillPage {
            id: "app:x.exe".into(),
            name: "X".into(),
            ..Default::default()
        });
        app.on(
            1,
            pilune_core::msg::Msg::Event(pilune_core::msg::Event::DrawerMoveStart {
                window: 1,
                app_id: "x.exe".into(),
            }),
        );
        app.on(
            2,
            pilune_core::msg::Msg::Event(pilune_core::msg::Event::DrawerDropped {
                window: 1,
                in_panel: true,
            }),
        );
        app.on(
            3,
            pilune_core::msg::Msg::Event(pilune_core::msg::Event::DrawerPlaced {
                window: 1,
                min_w: 516,
                min_h: 400,
            }),
        );
        let cx = Cx::new(&app, 0, &ink);
        let w = panel_width(&cx);
        let max_h = 800.0;
        let footer = FOOTER_H;
        let body = body_height(&cx, w, max_h);
        assert!((HOME_HEADER_H + body + footer - max_h) <= 0.5 + 1e-3);
    }
}