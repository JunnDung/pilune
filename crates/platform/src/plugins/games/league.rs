// SPDX-License-Identifier: GPL-3.0-only
// Adapted from fursonek/Smooth by the Smooth contributors. Modified for Pilune in 2027.
//! Riot Live Client Data API. Score and player matching adapted from fursonek/Smooth (GPL-3.0).
use pilune_core::{
    games::{Alert, Game},
    msg::{Emit, Event},
};
use serde_json::Value;
use std::{sync::mpsc::Receiver, time::Duration};

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub respawn: u32,
    pub score: Option<[u32; 2]>,
    kda: Option<[u32; 3]>,
    result: Option<Alert>,
}
fn score(team: &str, list: &Value) -> Option<[u32; 2]> {
    if !matches!(team, "ORDER" | "CHAOS") {
        return None;
    }
    let mut kills = [0u32; 2];
    for player in list.as_array()? {
        let side = player["team"].as_str()?;
        if !matches!(side, "ORDER" | "CHAOS") {
            return None;
        }
        let n = player["scores"]["kills"].as_u64()?;
        let i = usize::from(side != team);
        kills[i] = kills[i].checked_add(u32::try_from(n).ok()?)?;
    }
    Some(kills)
}
fn status(name: &str, list: &Value) -> Option<Match> {
    if name.is_empty() {
        return None;
    }
    let mut players = list
        .as_array()?
        .iter()
        .filter(|p| p["riotId"].as_str() == Some(name) || (!name.contains('#') && p["summonerName"].as_str() == Some(name)));
    let me = players.next()?;
    if players.next().is_some() {
        return None;
    }
    let seconds = if me["isDead"].as_bool()? {
        me["respawnTimer"].as_f64()?
    } else {
        0.
    };
    let score = me["team"].as_str().and_then(|side| score(side, list));
    let stat = |field: &str| u32::try_from(me["scores"][field].as_u64()?).ok();
    let kda = (|| Some([stat("kills")?, stat("deaths")?, stat("assists")?]))();
    (0.0..=999.).contains(&seconds).then_some(Match {
        respawn: seconds.ceil() as u32,
        score,
        kda,
        result: None,
    })
}

fn snapshot(data: &Value) -> Option<Match> {
    let me = &data["activePlayer"];
    let mut game = status(
        me["riotId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| me["summonerName"].as_str())?,
        &data["allPlayers"],
    )?;
    game.result = data["events"]["Events"]
        .as_array()
        .and_then(|events| events.iter().rev().find(|e| e["EventName"] == "GameEnd"))
        .and_then(|e| match e["Result"].as_str()? {
            "Win" => Some(Alert::Win),
            "Lose" | "Loss" => Some(Alert::Loss),
            _ => None,
        });
    Some(game)
}

fn update(old: Option<Match>, game: Match) -> Option<Alert> {
    if game.result.is_some() {
        return game.result.filter(|_| old.is_none_or(|o| o.result.is_none()));
    }
    if (1..=3).contains(&game.respawn) {
        return (old.map(|o| o.respawn) != Some(game.respawn)).then_some(Alert::Respawn(game.respawn));
    }
    if old.is_some_and(|o| (1..=3).contains(&o.respawn)) {
        return Some(Alert::Respawn(0));
    }
    let [kills, _, assists] = game.kda?;
    let [a, _, b] = old?.kda?;
    if kills > a {
        Some(Alert::Kill(kills))
    } else if assists > b {
        Some(Alert::Assist(assists))
    } else {
        None
    }
}

fn label(game: Match) -> String {
    let mut label = game.score.map_or("LoL".into(), |[a, b]| format!("{a}–{b}"));
    if game.respawn > 0 {
        label = format!("{} s · {label}", game.respawn);
    }
    if let Some([k, d, a]) = game.kda {
        label.push_str(&format!("  {k}/{d}/{a}"));
    }
    label
}

pub(super) fn follow(stop: &Receiver<()>, emit: &Emit) {
    let mut last = None;
    let mut missed = 0;
    while matches!(
        stop.recv_timeout(Duration::from_millis(if missed >= 4 { 5000 } else { 900 })),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ) {
        let current = crate::http::league_data()
            .ok()
            .filter(|r| r.status == 200)
            .and_then(|r| serde_json::from_slice(&r.body).ok())
            .and_then(|v| snapshot(&v));
        if stop.try_recv().is_err_and(|e| e == std::sync::mpsc::TryRecvError::Disconnected) { break; }
        if let Some(game) = current {
            missed = 0;
            if last != Some(game) {
                emit(Event::Game(Game::League, Some(label(game)), update(last, game)));
                last = Some(game);
            }
        } else {
            missed += 1;
            if missed == 6 {
                last = None;
                emit(Event::Game(Game::League, None, None));
            }
            if missed > 6 {
                missed = 3;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn own_side_first() {
        let players = serde_json::json!([{"team":"ORDER","scores":{"kills":7}},{"team":"CHAOS","scores":{"kills":3}},{"team":"ORDER","scores":{"kills":1}}]);
        assert_eq!(score("CHAOS", &players), Some([3, 8]));
        assert_eq!(score("ORDER", &players), Some([8, 3]));
        assert_eq!(
            score("ORDER", &serde_json::json!([{"team":"ORDER","scores":{"kills":0}}])),
            Some([0, 0])
        );
    }
    #[test]
    fn own_timer_only() {
        let players = serde_json::json!([{"riotId":"Me#EU","summonerName":"Me","isDead":true,"respawnTimer":4.3},{"riotId":"Me#NA","summonerName":"Me","isDead":false}]);
        assert_eq!(status("Me#EU", &players).unwrap().respawn, 5);
        assert_eq!(status("Me#NA", &players).unwrap().respawn, 0);
        assert_eq!(status("Me", &players), None);
        assert_eq!(status("", &players), None);
    }

    #[test]
    fn countdown_until_respawn_and_confirmed_win() {
        let state = |respawn| Match {
            respawn,
            ..Default::default()
        };
        assert_eq!(update(Some(state(4)), state(3)), Some(Alert::Respawn(3)));
        for n in (0..3).rev() {
            assert_eq!(update(Some(state(n + 1)), state(n)), Some(Alert::Respawn(n)));
            assert_eq!(update(Some(state(n)), state(n)), None);
        }
        assert_eq!(update(Some(state(5)), state(2)), Some(Alert::Respawn(2)));
        let v = serde_json::json!({"activePlayer":{"riotId":"a#1"},"allPlayers":[{"riotId":"a#1","isDead":false,"team":"ORDER","scores":{"kills":5,"deaths":1,"assists":3}}],"events":{"Events":[{"EventName":"GameEnd","Result":"Win"}]}});
        let done = snapshot(&v).unwrap();
        assert_eq!(update(Some(state(0)), done), Some(Alert::Win));
        assert_eq!(update(Some(done), done), None);
        assert_eq!(label(done), "5–0  5/1/3");
    }
}
