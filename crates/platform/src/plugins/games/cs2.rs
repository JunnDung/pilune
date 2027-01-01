// SPDX-License-Identifier: GPL-3.0-only
// Adapted from fursonek/Smooth by the Smooth contributors. Modified for Pilune in 2027.
//! CS2 Game State Integration. Only listen on loopback while the game is open.
// Adapted from fursonek/Smooth (GPL-3.0).
use pilune_core::{
    games::{Alert, Game},
    msg::{Emit, Event},
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

const ADDRESS: &str = "127.0.0.1:47633";
fn path() -> io::Result<PathBuf> {
    crate::steam::steam_path()
        .map(|root| crate::steam::library_steamapps_dirs(&root))
        .unwrap_or_default()
        .into_iter()
        .map(|lib| lib.join("common/Counter-Strike Global Offensive/game/csgo/cfg"))
        .find(|dir| dir.is_dir())
        .map(|dir| dir.join("gamestate_integration_pilune.cfg"))
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}
fn contents(key: &str) -> String {
    format!(
        r#""Pilune"
{{
    "uri" "http://{ADDRESS}/cs2"
    "timeout" "2.0"
    "buffer" "0.1"
    "throttle" "0.25"
    "heartbeat" "3.0"
    "auth"
    {{
        "token" "{key}"
    }}
    "data"
    {{
        "provider" "1"
        "map" "1"
        "round" "1"
        "player_id" "1"
        "player_state" "1"
        "player_match_stats" "1"
    }}
}}
"#
    )
}
fn key(path: &Path) -> io::Result<String> {
    let s = crate::steam::read_capped(path, 4096).ok_or(io::ErrorKind::InvalidData)?;
    if let Some(token) = s.split_once("\"token\" \"").and_then(|(_, v)| v.split('"').next())
        && token.len() == 32
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && s == contents(token)
    {
        return Ok(token.to_string());
    }
    Err(io::Error::other("gamestate_integration_pilune.cfg"))
}
pub(super) fn configure(on: bool) -> io::Result<()> {
    let file = path()?;
    change(&file, on)
}
fn change(file: &Path, on: bool) -> io::Result<()> {
    if file.try_exists()? {
        key(file)?;
        if !on {
            fs::remove_file(file)?;
        }
    } else if on {
        let token = windows::core::GUID::new().map_err(io::Error::other)?;
        let text = contents(&format!("{:032x}", token.to_u128()));
        fs::File::create_new(file)?.write_all(text.as_bytes())?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Team {
    Ct,
    T,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bomb {
    Planted,
    Defused,
    Exploded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Life {
    #[default]
    Playing,
    Dead,
    BetweenRounds,
    Returned(Instant),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Score {
    pub team: Option<Team>,
    pub bomb: Option<Bomb>,
    pub round: Option<u32>,
    pub ct: u32,
    pub t: u32,
    pub life: Life,
    over: bool,
    kills: Option<u32>,
    ace: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Connecting,
    Disconnected,
    Menu,
    Match(Score),
}
impl Status {
    pub fn from_packet(v: &Value, last: Self) -> Self {
        let old = if let Self::Match(s) = last { Some(s) } else { None };
        score(v, old).map_or(Self::Menu, Self::Match)
    }
    pub fn next_round(self) -> bool {
        matches!(self, Self::Match(Score { life: Life::Returned(_), .. }))
    }
    fn expire(&mut self, now: Instant) {
        if let Self::Match(s) = self
            && matches!(s.life, Life::Returned(until) if until <= now)
        {
            s.life = Life::Playing;
        }
    }
}
fn alert(last: Status, next: Status) -> Option<Alert> {
    let Status::Match(s) = next else { return None };
    let old = if let Status::Match(previous) = last { Some(previous) } else { None };
    if s.over {
        if old.is_some_and(|o| o.over) {
            return None;
        }
        let (ours, theirs) = match s.team? {
            Team::Ct => (s.ct, s.t),
            Team::T => (s.t, s.ct),
        };
        return Some(match ours.cmp(&theirs) {
            std::cmp::Ordering::Greater => Alert::Win,
            std::cmp::Ordering::Less => Alert::Loss,
            std::cmp::Ordering::Equal => Alert::Draw,
        });
    }
    if let Some(bomb) = s.bomb
        && old.and_then(|o| o.bomb) != Some(bomb)
    {
        return Some(match bomb {
            Bomb::Planted => Alert::Planted,
            Bomb::Exploded => Alert::Exploded,
            Bomb::Defused => Alert::Defused,
        });
    }
    if next.next_round() && !last.next_round() {
        return Some(Alert::Round);
    }
    let old = old?;
    if s.ace && !old.ace {
        return Some(Alert::Ace);
    }
    s.kills.filter(|&n| old.kills.is_some_and(|previous| n > previous)).map(Alert::Kill)
}

fn label(status: Status) -> String {
    match status {
        Status::Match(s) => {
            let bomb = match s.bomb {
                Some(Bomb::Planted) => " · C4",
                Some(Bomb::Defused) => " · ✓",
                Some(Bomb::Exploded) => " · ✸",
                None => "",
            };
            let (left, right) = match s.team {
                Some(Team::Ct) => ("•CT", "T"),
                Some(Team::T) => ("CT", "T•"),
                None => ("CT", "T"),
            };
            let round = s.round.map_or(String::new(), |r| format!("  #{r}"));
            format!("{left} {}–{} {right}{bomb}{round}", s.ct, s.t)
        }
        Status::Menu => "CS2 · Menu".into(),
        Status::Connecting => "GSI…".into(),
        Status::Disconnected => "GSI !".into(),
    }
}
fn score(v: &Value, old: Option<Score>) -> Option<Score> {
    let map = &v["map"];
    if !matches!(map["phase"].as_str(), Some("live" | "intermission" | "warmup" | "gameover")) {
        return None;
    }
    let points = |team: &str| map[team]["score"].as_u64().filter(|n| *n <= 999).map(|n| n as u32);
    let (ct, t) = (points("team_ct")?, points("team_t")?);
    let player = &v["player"];
    let own = player["steamid"].is_string() && player["steamid"] == v["provider"]["steamid"];
    let team = if own {
        match player["team"].as_str() {
            Some("CT") => Some(Team::Ct),
            Some("T") => Some(Team::T),
            _ => None,
        }
    } else {
        old.and_then(|s| s.team)
    };
    let round = map["round"].as_u64().filter(|n| *n < 999).map(|n| n as u32 + 1);
    let same = old.filter(|s| s.round == round);
    let health = player["state"]["health"].as_u64().filter(|_| own);
    let bomb = match v["round"]["bomb"].as_str().or_else(|| v["bomb"]["state"].as_str()) {
        Some("planted" | "defusing") => Some(Bomb::Planted),
        Some("exploded") => Some(Bomb::Exploded),
        Some("defused") => Some(Bomb::Defused),
        _ if v["round"]["phase"] == "over" => match map["round_wins"][round.unwrap_or(ct + t).to_string()].as_str() {
            Some("ct_win_defuse") => Some(Bomb::Defused),
            Some("t_win_bomb") => Some(Bomb::Exploded),
            _ => same.and_then(|s| s.bomb).filter(|b| *b != Bomb::Planted),
        },
        _ => None,
    };
    let rounds = matches!(map["mode"].as_str(), Some("competitive" | "casual" | "scrimcomp2v2" | "premier"));
    let phase = v["round"]["phase"].as_str();
    let previous = old.map(|s| s.life).unwrap_or_default();
    let advanced = old.and_then(|s| s.round).zip(round).is_some_and(|(a, b)| b > a);
    let life = if map["phase"] != "live" {
        Life::Playing
    } else if rounds && phase == Some("over") {
        Life::BetweenRounds
    } else if matches!(previous, Life::Dead | Life::BetweenRounds)
        && ((rounds && phase == Some("freezetime"))
            || (phase == Some("live") && (health.is_some_and(|hp| hp > 0) || advanced || previous == Life::BetweenRounds)))
    {
        Life::Returned(Instant::now() + Duration::from_secs(4))
    } else if phase == Some("live") && health == Some(0) {
        Life::Dead
    } else {
        previous
    };
    let kills = if own { player["match_stats"]["kills"].as_u64().and_then(|n| n.try_into().ok()) } else { old.and_then(|o| o.kills) };
    let ace = own && player["state"]["round_kills"].as_u64().is_some_and(|k| k >= 5);
    Some(Score { ct, t, team, round, bomb, life, over: map["phase"] == "gameover", kills, ace })
}
fn receive(stream: &mut TcpStream, token: &str) -> Option<Value> {
    stream.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    stream.set_write_timeout(Some(Duration::from_millis(500))).ok()?;
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    let start = Instant::now();
    loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 || start.elapsed() > Duration::from_secs(1) {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
        let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            if bytes.len() > 8192 {
                return None;
            }
            continue;
        };
        let mut lines = std::str::from_utf8(&bytes[..end]).ok()?.lines();
        if !matches!(lines.next()?, "POST /cs2 HTTP/1.1" | "POST /cs2 HTTP/1.0") {
            return None;
        }
        let mut length = None;
        for line in lines {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("transfer-encoding") {
                return None;
            }
            if k.eq_ignore_ascii_case("content-length") && length.replace(v.trim().parse::<usize>().ok()?).is_some() {
                return None;
            }
        }
        let length = length.filter(|n| *n <= 65536)?;
        let body = &bytes[end + 4..];
        if body.len() < length {
            continue;
        }
        let data: Value = serde_json::from_slice(body).ok()?;
        if data["auth"]["token"].as_str() != Some(token) || data["provider"]["appid"] != 730 {
            return None;
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        return Some(data);
    }
}
pub(super) fn listen(stop: &Receiver<()>, emit: &Emit) -> io::Result<()> {
    let token = key(&path()?)?;
    let server = TcpListener::bind(ADDRESS)?;
    server.set_nonblocking(true)?;
    let mut last = Instant::now();
    let mut current = Status::Connecting;
    emit(Event::Game(Game::Cs2, Some(label(current)), None));
    let mut checked = Instant::now();
    while matches!(stop.recv_timeout(Duration::from_millis(125)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
        if checked.elapsed().as_secs() >= 2 {
            if !super::running("cs2.exe") {
                break;
            }
            checked = Instant::now();
        }
        let mut next = match server.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false)?;
                let Some(v) = receive(&mut stream, &token) else { continue };
                last = Instant::now();
                Status::from_packet(&v, current)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if last.elapsed().as_secs() < 10 {
                    current
                } else {
                    Status::Disconnected
                }
            }
            Err(e) => return Err(e),
        };
        next.expire(Instant::now());
        if next != current {
            emit(Event::Game(Game::Cs2, Some(label(next)), alert(current, next)));
            current = next;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_user_files() {
        let dir = std::env::temp_dir().join(format!("pilune-cs2-{:?}", windows::core::GUID::new().unwrap()));
        fs::create_dir(&dir).unwrap();
        let p = dir.join("test.cfg");
        change(&p, true).unwrap();
        let token = key(&p).unwrap();
        change(&p, true).unwrap();
        assert_eq!(key(&p).unwrap(), token);
        change(&p, false).unwrap();
        assert!(!p.exists());
        fs::write(&p, "user").unwrap();
        assert!(change(&p, true).is_err() && change(&p, false).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "user");
        fs::remove_file(p).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn reject_other_tokens() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut s = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let body = r#"{"auth":{"token":"other"},"provider":{"appid":730}}"#;
        write!(s, "POST /cs2 HTTP/1.1\r\nContent-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        assert!(receive(&mut listener.accept().unwrap().0, "test").is_none());
    }
    #[test]
    fn bomb_and_own_team_follow_the_round_while_spectating() {
        let mut v = serde_json::json!({"provider":{"steamid":"me"},"map":{"mode":"competitive","phase":"live","round":4,"team_ct":{"score":1},"team_t":{"score":3}},"player":{"steamid":"me","team":"T","state":{"health":0}},"round":{"phase":"live","bomb":"planted"}});
        let first = score(&v, None).unwrap();
        assert_eq!((first.team, first.round, first.bomb), (Some(Team::T), Some(5), Some(Bomb::Planted)));
        v["player"] = serde_json::json!({"steamid":"other","team":"CT","state":{"health":100}});
        for (event, bomb) in [("defused", Bomb::Defused), ("exploded", Bomb::Exploded)] {
            v["round"] = serde_json::json!({"phase":"over","bomb":event});
            let end = score(&v, Some(first)).unwrap();
            assert_eq!(end.life, Life::BetweenRounds);
            assert_eq!((end.team, end.bomb), (Some(Team::T), Some(bomb)));
        }
        v["round"] = serde_json::json!({"phase":"freezetime"});
        v["map"]["round"] = 5.into();
        let next = score(&v, Some(first)).unwrap();
        assert_eq!((next.round, next.bomb), (Some(6), None));
        assert!(Status::Match(next).next_round());
        v["player"] = serde_json::json!({"steamid":"me","team":"CT"});
        assert_eq!(score(&v, Some(next)).unwrap().team, Some(Team::Ct));
    }
    #[test]
    fn next_round_only_on_return_and_expires_without_another_packet() {
        let mut v = serde_json::json!({"provider":{"steamid":"me"},"map":{"mode":"competitive","phase":"live","round":4,"team_ct":{"score":1},"team_t":{"score":3}},"player":{"steamid":"me","team":"T","state":{"health":0}},"round":{"phase":"live"}});
        let dead = Status::from_packet(&v, Status::Connecting);
        assert!(!dead.next_round());
        v["player"]["steamid"] = "spectated".into();
        v["player"]["state"]["health"] = 100.into();
        let watching = Status::from_packet(&v, dead);
        assert!(!watching.next_round());
        v["round"]["phase"] = "over".into();
        let end = Status::from_packet(&v, watching);
        assert!(!end.next_round());
        v["round"]["phase"] = "live".into();
        v["map"]["round"] = 5.into();
        let mut next = Status::from_packet(&v, end);
        assert!(next.next_round());
        assert_eq!(Status::from_packet(&v, next), next);
        next.expire(Instant::now() + Duration::from_secs(5));
        assert!(!Status::from_packet(&v, next).next_round());
        v["player"]["steamid"] = "me".into();
        v["map"]["mode"] = "deathmatch".into();
        assert!(Status::from_packet(&v, dead).next_round());
        assert!(!Status::from_packet(&v, Status::Connecting).next_round());
    }
    #[test]
    fn result_requires_confirmed_gameover_and_our_side() {
        let mut v = serde_json::json!({"provider":{"steamid":"me"},"map":{"mode":"competitive","phase":"live","team_ct":{"score":13},"team_t":{"score":9}},"player":{"steamid":"me","team":"CT"}});
        let live = Status::from_packet(&v, Status::Connecting);
        v["map"]["phase"] = "gameover".into();
        let done = Status::from_packet(&v, live);
        assert_eq!(alert(live, done), Some(Alert::Win));
        assert_eq!(alert(done, done), None);
        assert_eq!(alert(live, Status::Disconnected), None);
        v["player"]["team"] = "T".into();
        assert_eq!(alert(live, Status::from_packet(&v, live)), Some(Alert::Loss));
    }
}
