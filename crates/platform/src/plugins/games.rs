// SPDX-License-Identifier: GPL-3.0-only
// Adapted from fursonek/Smooth by the Smooth contributors. Modified for Pilune in 2027.
//! Launcher monitoring adapted from fursonek/Smooth (GPL-3.0).
mod cs2;
mod egl;
mod league;
use crate::{
    steam,
    worker::{PollHandle, Worker},
};
use pilune_core::{
    data::ActiveDownload,
    games::{Alert, Game},
    msg::{Emit, Event},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Activity {
    cs2: bool,
    league: bool,
}

impl Activity {
    pub(super) fn from_apps(apps: &[pilune_core::data::AppEntry], pill: &pilune_core::config::PillConfig) -> Self {
        let mut seen = Self::default();
        if !(pill.cs2 || pill.league) {
            return seen;
        }
        for app in apps.iter().filter(|a| !a.windows.is_empty()) {
            match Game::identify(app) {
                Some(Game::Cs2) => seen.cs2 = true,
                Some(Game::League) => seen.league = true,
                None => {}
            }
        }
        seen
    }
}

#[derive(Default)]
pub(super) struct Sources {
    configured: bool,
    cs2: Option<std::sync::mpsc::Sender<()>>,
    league: Option<std::sync::mpsc::Sender<()>>,
    launchers: (bool, bool),
    downloads: Option<PollHandle>,
}

impl Sources {
    pub(super) fn sync(&mut self, entries: &[super::Entry], pill: &pilune_core::config::PillConfig, active: Activity, emit: &Emit) {
        let loaded = |id| entries.iter().any(|e| e.spec.native() == Some(id));
        let configure = pill.cs2 && loaded("cs2");
        if configure != self.configured {
            self.configured = configure;
            match cs2::configure(configure) {
                Err(e) if configure || e.kind() != std::io::ErrorKind::NotFound => {
                    emit(Event::Game(Game::Cs2, None, Some(Alert::SetupError)));
                }
                Ok(()) if configure && active.cs2 => emit(Event::Game(Game::Cs2, None, Some(Alert::Restart))),
                _ => {}
            }
        }
        for (game, id, source) in [(Game::Cs2, "cs2", &mut self.cs2), (Game::League, "league", &mut self.league)] {
            let on = game.enabled(pill) && loaded(id) && match game { Game::Cs2 => active.cs2, Game::League => active.league };
            if source.is_some() != on {
                *source = on.then(|| start(game, emit.clone()));
                if !on {
                    emit(Event::Game(game, None, None));
                }
            }
        }
        let enabled = (
            pill.download_notices && pill.steam_downloads && loaded("steam"),
            pill.download_notices && pill.epic_downloads && loaded("epic"),
        );
        if enabled != self.launchers {
            self.launchers = enabled;
            self.downloads = None;
            emit(Event::GameDownloads(Vec::new()));
            self.downloads = watch(
                emit.clone(),
                &pilune_core::config::PillConfig {
                    steam_downloads: enabled.0,
                    epic_downloads: enabled.1,
                    ..pill.clone()
                },
            );
        }
    }
}

fn start(game: Game, emit: Emit) -> std::sync::mpsc::Sender<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::worker::aside(move || match game {
        Game::Cs2 => {
            if cs2::listen(&rx, &emit).is_err() {
                emit(Event::Game(game, None, Some(Alert::SetupError)));
            }
        }
        Game::League => league::follow(&rx, &emit),
    });
    tx
}

const STEAM: &str = "Steam";
const EPIC: &str = "Epic Games";

pub fn watch(emit: Emit, pill: &pilune_core::config::PillConfig) -> Option<PollHandle> {
    let (steam, epic) = (pill.steam_downloads, pill.epic_downloads);
    if !pill.download_notices || !(steam || epic) {
        return None;
    }
    let mut games = Transfers::default();
    let mut queue = egl::Queue::default();
    let mut last = Vec::new();
    Some(Worker::start().every(5, move || {
        // Launchers keep downloading from the system tray, so a taskbar window says nothing.
        if steam && steam::running() {
            games.steam();
        } else {
            games.active.retain(|k, _| k.0 != STEAM);
        }
        if epic
            && let Some(local) = std::env::var_os("LOCALAPPDATA")
        {
            let root = Path::new(&local);
            queue.poll(&root.join("com.epicgames.eglv2"), &mut games);
            let log = root.join("EpicGamesLauncher/Saved/Logs/EpicGamesLauncher.log");
            if fs::metadata(&log)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|d| d.as_secs() < 900)
                && let Some(text) = games.epic.read(&log)
            {
                for line in text.lines() {
                    games.epic_line(line);
                }
            }
        }
        let list = games.active.values().cloned().collect::<Vec<_>>();
        if last != list {
            last.clone_from(&list);
            emit(Event::GameDownloads(list));
        }
    }))
}

#[derive(Default)]
struct Transfers {
    active: BTreeMap<(&'static str, String), ActiveDownload>,
    steam_log: Tail,
    manifests: BTreeMap<std::path::PathBuf, SystemTime>,
    epic: Tail,
}
impl Transfers {
    fn observe(&mut self, source: &'static str, id: &str, name: &str, fraction: Option<f64>) {
        if id.is_empty() || id.len() > 256 || self.active.len() >= 64 && !self.active.contains_key(&(source, id.into())) {
            return;
        }
        let title: String = name.chars().filter(|c| !c.is_control()).take(120).collect();
        let pct = fraction
            .filter(|n| (0.0..=1.0).contains(n))
            .map_or(String::new(), |n| format!(" · {:.1}%", n * 100.));
        let name = format!("{source} · {title}{pct}");
        self.active.insert((source, id.into()), ActiveDownload { name, bytes: 0, speed: 0 });
    }
    fn end(&mut self, source: &'static str, id: &str) {
        self.active.remove(&(source, id.into()));
    }
    fn steam(&mut self) {
        let Some(root) = steam::steam_path() else { return };
        let cold = self.manifests.is_empty() && self.steam_log.offset == 0;
        let log = self.steam_log.read(&root.join("logs/content_log.txt"));
        if log.is_none() && !cold && !self.active.keys().any(|k| k.0 == STEAM) {
            return;
        }
        if let Some(text) = &log {
            for line in text.lines() {
                self.steam_line(line);
            }
        }
        for dir in steam::library_steamapps_dirs(&root) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten().take(8192) {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("appmanifest_")
                    && name.ends_with(".acf")
                    && let Ok(time) = entry.metadata().and_then(|m| m.modified())
                    && self.manifests.get(&entry.path()) != Some(&time)
                    && let Some(text) = steam::read_capped(&entry.path(), 2_000_000)
                {
                    self.steam_manifest(&text);
                    if self.manifests.len() < 8192 { self.manifests.insert(entry.path(), time); }
                }
            }
        }
        self.active.retain(|(source, id), _| {
            *source != STEAM || {
                let file = format!("appmanifest_{id}.acf");
                self.manifests
                    .keys()
                    .any(|p| p.file_name().is_some_and(|s| s == file.as_str()) && p.is_file())
            }
        });
    }
    fn steam_line(&mut self, line: &str) {
        let Some((id, event)) = line.split_once("] AppID ").and_then(|(_, s)| s.split_once(' ')) else {
            return;
        };
        if id == "228980" || !id.bytes().all(|n| n.is_ascii_digit()) {
            return;
        }
        if let Some((done, total)) = event
            .strip_prefix("update started : download ")
            .and_then(|s| s.split_once(','))
            .and_then(|(bytes, _)| bytes.split_once('/'))
            && let (Ok(done), Ok(total)) = (done.parse::<u64>(), total.parse::<u64>())
            && done < total
        {
            self.observe(STEAM, id, id, Some(done as f64 / total as f64));
            self.manifests
                .retain(|p, _| p.file_name().is_none_or(|s| s != format!("appmanifest_{id}.acf").as_str()));
        } else if event.contains("Update Paused,")
            || event.contains("Uninstalled,")
            || event.contains("(Suspended)")
            || event.starts_with("finished update,")
            || event.starts_with("update canceled")
            || event.starts_with("update failed")
        {
            self.end(STEAM, id);
        }
    }
    fn steam_manifest(&mut self, text: &str) {
        let parsed = steam::parse_vdf(text);
        let state = parsed.get("AppState").unwrap_or(&parsed);
        let field = |key| state.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let id = field("appid");
        let (Ok(flags), Ok(size), Ok(done)) = (
            field("StateFlags").parse::<u32>(),
            field("BytesToDownload").parse::<u64>(),
            field("BytesDownloaded").parse::<u64>(),
        ) else {
            return;
        };
        if id != "228980"
            && flags & 0x200 == 0
            && (flags & (0x100 | 0x100000) != 0 || flags & 0x400 != 0 && self.active.contains_key(&(STEAM, id.into())))
            && done < size
        {
            self.observe(STEAM, id, field("name"), Some(done as f64 / size as f64));
        } else {
            self.end(STEAM, id);
        }
    }
    fn epic_line(&mut self, line: &str) {
        if line.contains("LogExit: Exiting") || line.contains("LogCore: Engine exit requested") {
            self.active.retain(|(source, id), _| *source != EPIC || id.starts_with("egl:"));
        } else if let Some((_, msg)) = line.split_once("LogDownloadManager: ") {
            let id = |s: &str| s.rsplit(':').next().unwrap_or("").trim().to_owned();
            if let Some((key, rest)) = msg.strip_prefix("Queued install for the ").and_then(|s| s.split_once(',')) {
                let key = id(key);
                if !key.is_empty() && rest.contains("Queue length is 1,") && !rest.contains("uninstalling 1") {
                    self.observe(EPIC, &key, &key, None);
                }
            } else if let Some(key) = msg.strip_prefix("Pause is requested for the ") {
                self.end(EPIC, &id(key));
            } else if let Some((key, rest)) = msg
                .strip_prefix("HandleTaskComplete: AppId [")
                .and_then(|s| s.split_once("] AlertCode=["))
                && rest.contains(']')
            {
                self.end(EPIC, &id(key));
            }
        } else if let Some((_, json)) = line.split_once("LogEOSNotificationBridge: Sending response: ") {
            let Ok(data) = serde_json::from_str::<serde_json::Value>(json) else {
                return;
            };
            let Some(products) = data["payload"]["products"].as_array() else {
                return;
            };
            for p in products {
                let Some(id) = p["appName"].as_str() else { continue };
                match p["updateStatus"].as_str().unwrap_or("") {
                    "Downloading" | "Updating" => {
                        let value = p["progress"].as_f64().map(|n| if n > 1. { n / 100. } else { n });
                        self.observe(EPIC, id, id, value);
                    }
                    "Verifying" | "Installing" | "Paused" | "Cancelled" | "Failed" | "Installed" | "Completed" => self.end(EPIC, id),
                    _ => {}
                }
            }
        }
    }
}
#[derive(Default)]
struct Tail {
    created: Option<SystemTime>,
    offset: u64,
}

impl Tail {
    fn read(&mut self, path: &Path) -> Option<String> {
        let mut f = File::open(path).ok()?;
        let meta = f.metadata().ok()?;
        if self.created != meta.created().ok() || self.offset > meta.len() {
            self.offset = 0;
            self.created = meta.created().ok();
        }
        let offset = self.offset.max(meta.len().saturating_sub(512 * 1024));
        if offset == meta.len() {
            return None;
        }
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::new();
        f.take(meta.len() - offset).read_to_end(&mut bytes).ok()?;
        let end = bytes.iter().rposition(|b| *b == b'\n')? + 1;
        self.offset = offset + end as u64;
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugins_require_both_the_pill_and_an_enabled_source() {
        let mut pill = pilune_core::config::PillConfig::default();
        let emit: Emit = std::sync::Arc::new(|_| panic!("disabled"));
        pill.download_notices = false;
        assert!(watch(emit.clone(), &pill).is_none());
        pill.download_notices = true;
        pill.steam_downloads = false;
        pill.epic_downloads = false;
        assert!(watch(emit, &pill).is_none());
    }
    #[test]
    fn only_enabled_apps_with_windows_drive_monitoring() {
        use pilune_core::data::{AppEntry, AppWindow};
        let mut pill = pilune_core::config::PillConfig::default();
        let mut apps = [AppEntry {
            id: "cs2.exe".into(), name: "Counter-Strike 2".into(), icon: None,
            windows: vec![AppWindow { id: 1, title: String::new(), monitor: 0, minimized: true, active: false, attention: false, used: 1 }],
        }];
        assert_eq!(Activity::from_apps(&apps, &pill), Activity::default());
        pill.cs2 = true;
        assert!(Activity::from_apps(&apps, &pill).cs2);
        apps[0].windows.clear();
        assert_eq!(Activity::from_apps(&apps, &pill), Activity::default());
    }

    #[test]
    fn separate_launchers_and_pauses() {
        let mut t = Transfers::default();
        let manifest = |flags| {
            format!(
                r#""AppState" {{ "appid" "12" "name" "Game" "StateFlags" "{flags}" "BytesToDownload" "1000" "BytesDownloaded" "290" }}"#
            )
        };
        t.steam_line("[ts] AppID 12 update started : download 125/1000, store 0/0");
        assert!(t.active.values().next().unwrap().name.contains("12.5%"));
        t.steam_line("[ts] AppID 12 update canceled");
        assert!(t.active.is_empty());
        t.steam_line("[ts] AppID 12 update started : download 125/1000, store 0/0");
        t.steam_line("[ts] AppID 12 state changed : Update Required,Fully Installed,Update Queued,Update Running,Update Started,");
        t.steam_manifest(&manifest(1026));
        assert_eq!(t.active.len(), 1);
        t.steam_line("[ts] AppID 12 finished update, 1 mounted depots (BuildID 7) : 13 (9),");
        assert!(t.active.is_empty());
        // Shader and workshop updates of an installed game never log their end. The manifest settles them.
        t.steam_line("[ts] AppID 12 update started : download 0/29488, store 0/0");
        t.steam_manifest(&manifest(4));
        assert!(t.active.is_empty());
        t.steam_manifest(&manifest(1048832));
        assert_eq!(t.active.values().next().unwrap().name, "Steam · Game · 29.0%");
        t.epic_line(r#"LogEOSNotificationBridge: Sending response: {"payload":{"products":[{"appName":"Demo","updateStatus":"Downloading","progress":0.42}]}}"#);
        assert_eq!(t.active.len(), 2);
        t.steam_manifest(&manifest(768));
        assert_eq!(t.active.values().next().unwrap().name, "Epic Games · Demo · 42.0%");
        t.epic_line("LogDownloadManager: Pause is requested for the ns:Demo");
        assert!(t.active.is_empty());
    }
}
