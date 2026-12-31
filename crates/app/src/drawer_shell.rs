//! Pure shell decisions for app-drawer timers (unit-tested).

use pilune_core::app::{App, Open};
use pilune_core::msg::{Action, Event, Msg, Place, Page};

pub fn move_timer_on(msg: &Msg) -> bool {
    matches!(msg, Msg::Event(Event::DrawerMoveBegin { .. }))
}

pub fn move_timer_off(msg: &Msg) -> bool {
    matches!(
        msg,
        Msg::Event(Event::DrawerMoveEnd | Event::DrawerDropped { .. })
    )
}

pub fn body_timer_want(app: &App, monitor: pilune_core::data::MonitorId, pill_settled: bool) -> bool {
    if app.drawer_active_app().is_none() {
        return false;
    }
    let Some(Open {
        monitor: m,
        place: Place::Panel(Page::Home),
        ..
    }) = &app.open
    else {
        return false;
    };
    if *m != monitor {
        return false;
    }
    !pill_settled
        || app
            .drawer
            .placed_body()
            .is_none_or(|(mon, r)| mon != monitor || r.w <= 0 || r.h <= 0)
}

pub fn hover_timer_on(msg: &Msg, active_app: bool) -> bool {
    matches!(msg, Msg::Do(_, Action::PillLeave)) && active_app
}

pub fn hover_timer_off(msg: &Msg) -> bool {
    matches!(msg, Msg::Do(_, Action::DrawerAppHover(false)))
}

pub fn drawer_monitor(app: &App) -> pilune_core::data::MonitorId {
    app.open
        .as_ref()
        .filter(|o| matches!(o.place, Place::Panel(_)))
        .map(|o| o.monitor)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::config::Config;
    use pilune_core::data::Saved;
    use pilune_core::msg::Msg;

    #[test]
    fn move_timer_edges() {
        assert!(move_timer_on(&Msg::Event(Event::DrawerMoveBegin { window: 1 })));
        assert!(!move_timer_on(&Msg::Event(Event::DrawerMoveStart {
            window: 1,
            app_id: "a".into(),
        })));
        assert!(move_timer_off(&Msg::Event(Event::DrawerMoveEnd)));
        assert!(move_timer_off(&Msg::Event(Event::DrawerDropped {
            window: 1,
            in_panel: true,
        })));
    }

    #[test]
    fn body_timer_while_settling() {
        let mut app = pilune_core::app::App::new(Config::default(), Saved::default());
        assert!(!body_timer_want(&app, 0, true));
        app.on(0, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
        assert!(!body_timer_want(&app, 0, false));
    }

    #[test]
    fn hover_timer_rules() {
        assert!(hover_timer_on(&Msg::Do(0, Action::PillLeave), true));
        assert!(!hover_timer_on(&Msg::Do(0, Action::PillLeave), false));
        assert!(hover_timer_off(&Msg::Do(0, Action::DrawerAppHover(false))));
    }
}