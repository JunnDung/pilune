// SPDX-License-Identifier: GPL-3.0-only
// Adapted from fursonek/Smooth by the Smooth contributors. Modified for Pilune in 2027.
//! Epic Games Launcher v2. Queue state is authoritative, the accessibility tree supplies live progress.
use super::{EPIC, Tail, Transfers};
use std::{collections::HashMap, fs, path::Path};
use windows::Win32::{
    Foundation::HWND,
    System::{Com::*, Variant::VARIANT},
    UI::{Accessibility::*, WindowsAndMessaging::*},
};
use windows::core::{Result, w};

#[derive(Default)]
pub(super) struct Queue {
    log: Tail,
    names: HashMap<String, String>,
    active: HashMap<String, String>,
    paused: std::collections::HashSet<String>,
}

fn window() -> Option<HWND> {
    // SAFETY: Only inspect the live launcher window and its process ID.
    unsafe {
        let hwnd = FindWindowW(None, w!("Epic Games Launcher")).ok()?;
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        Path::new(&crate::apps::query_exe_and_start(pid)?.0)
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case("EpicGamesLauncher.exe")
            .then_some(hwnd)
    }
}

fn labels(hwnd: HWND) -> Result<Vec<String>> {
    let _com = crate::icons::ComGuard::init();
    // SAFETY: COM is initialized on the polling thread, all interfaces stay here.
    unsafe {
        let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        ui.SetConnectionTimeout(500)?;
        ui.SetTransactionTimeout(500)?;
        let root = ui.ElementFromHandle(hwnd)?;
        let filter = |id: UIA_CONTROLTYPE_ID| ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(id.0));
        let wanted = ui.CreateOrCondition(&filter(UIA_TextControlTypeId)?, &filter(UIA_ButtonControlTypeId)?)?;
        let cache = ui.CreateCacheRequest()?;
        cache.AddProperty(UIA_NamePropertyId)?;
        let rows = root.FindAllBuildCache(TreeScope_Descendants, &wanted, &cache)?;
        (0..rows.Length()?.min(2000)).map(|i| Ok(String::from_utf16_lossy(&rows.GetElement(i)?.CachedName()?))).collect()
    }
}
fn eta(text: &str) -> Option<i64> {
    let mut seconds = 0;
    let mut parts = text.split_whitespace();
    while let Some(n) = parts.next() {
        let value = n.parse::<i64>().ok().filter(|v| (0..=604800).contains(v))?;
        seconds += value
            * match parts.next()? {
                "h" | "hr" | "godz." | "godz" => 3600,
                "min" | "m" => 60,
                "s" | "sec" => 1,
                _ => return None,
            };
    }
    (1..=604800).contains(&seconds).then_some(seconds)
}
fn fraction(text: &str) -> Option<f64> {
    let n = text.strip_suffix('%')?.trim().replace(',', ".").parse::<f64>().ok()?;
    (0.0..=100.0).contains(&n).then_some(n / 100.)
}
fn progress(rows: &[String], title: &str) -> Option<(f64, Option<i64>)> {
    for (i, s) in rows.iter().enumerate() {
        if s == title {
            for j in i + 1..(i + 4).min(rows.len()) {
                if let Some(value) = fraction(&rows[j]) {
                    return Some((value, rows.get(j + 1).and_then(|s| eta(s))));
                }
            }
        }
    }
    rows.iter().find_map(|s| Some((fraction(s.rsplit_once(title)?.1.strip_prefix(' ')?)?, None)))
}
impl Queue {
    fn line(&mut self, line: &str, transfers: &mut Transfers) {
        if let Some((_, tail)) = line.split_once("tray active title=\"") {
            if let Some((title, rest)) = tail.split_once("\" overridden=")
                && let Some(id) =
                    rest.split_once("category=Tray.ActiveSet app_id=").and_then(|(_, v)| v.split_whitespace().next()?.rsplit(':').next())
            {
                if self.names.len() >= 64 {
                    self.names.clear();
                }
                if id.len() <= 256 && title.len() <= 512 { self.names.insert(id.to_owned(), title.to_owned()); }
            }
        } else if let Some((_, event)) = line.split_once("category=Download.QueueOperation") {
            let Some((action, rest)) = event.split_once(" download_key=game:") else { return };
            let Some(id) = rest.split_whitespace().next().and_then(|s| s.rsplit(':').next()) else { return };
            match action {
                "Paused" | "Cancelled" => {
                    if self.paused.len() < 128 && id.len() <= 256 { self.paused.insert(id.to_owned()); }
                }
                "Started" | "Resumed" => {
                    self.paused.remove(id);
                }
                _ => {}
            }
        } else if line.contains("category=Download.Ended ") {
            let field = |key: &str| line.split_once(key)?.1.split('"').next();
            let Some(id) = field(" app_name=\"") else { return };
            let Some(op) = field(" operation_id=\"") else { return };
            if self.active.get(id).is_some_and(|s| s == op) {
                if self.paused.len() < 128 && id.len() <= 256 { self.paused.insert(id.to_owned()); }
                transfers.end(EPIC, &format!("egl:{id}"));
            }
        }
    }
    pub(super) fn poll(&mut self, root: &Path, t: &mut Transfers) {
        let file = root.join("download/queue.json");
        if !file.is_file() && self.active.is_empty() {
            return;
        }
        let hwnd = window();
        let data = fs::metadata(&file)
            .ok()
            .filter(|m| m.len() <= 1024 * 1024)
            .and_then(|_| crate::steam::read_capped(&file, 1024 * 1024))
            .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok());
        let Some(ops) = data.as_ref().and_then(|v| v["operations"].as_array()) else {
            if hwnd.is_none() {
                self.clear(t);
            }
            return;
        };
        if ops.is_empty() && self.active.is_empty() {
            self.paused.clear();
            return;
        }
        if let Some(log) = fs::read_dir(root.join("logs"))
            .into_iter()
            .flatten()
            .flatten()
            .take(4096)
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.starts_with("EpicGamesLauncher_") && n.ends_with(".log")))
            .max()
        {
            let previous = self.log.created;
            if let Some(text) = self.log.read(&log) {
                if previous != self.log.created {
                    self.paused.clear();
                }
                for line in text.lines() {
                    self.line(line, t);
                }
            }
        }
        self.paused.retain(|id| ops.iter().any(|op| op["app_id"]["appName"].as_str() == Some(id)));
        let Some(h) = hwnd else {
            self.clear(t);
            return;
        };
        let mut live = HashMap::new();
        let mut rows = None;
        for op in
            ops.iter().filter(|op| op["state"] == "Active" && matches!(op["kind"].as_str(), Some("Install" | "Update" | "Repair"))).take(16)
        {
            let (Some(id), Some(operation)) = (op["app_id"]["appName"].as_str(), op["operation_id"].as_str()) else { continue };
            if id.len() > 240 || operation.len() > 256 || self.paused.contains(id) {
                continue;
            }
            let key = format!("egl:{id}");
            if self.active.get(id).is_some_and(|s| s != operation) {
                t.end(EPIC, &key);
            }
            let name =
                self.names.get(id).map(String::as_str).or_else(|| Path::new(op["dir"].as_str()?).file_name()?.to_str()).unwrap_or(id);
            let rows = rows.get_or_insert_with(|| labels(h).unwrap_or_default());
            let compact = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
            let title = compact(name);
            let name = rows.iter().find(|row| !title.is_empty() && row.len() < 256 && compact(row) == title).map_or(name, String::as_str);
            let current = progress(rows, name);
            let name = match current {
                Some((_, Some(s))) => format!("{name} · {} min", (s + 59) / 60),
                _ => name.to_owned(),
            };
            t.observe(EPIC, &key, &name, current.map(|p| p.0));
            live.insert(id.to_owned(), operation.to_owned());
        }
        for id in self.active.keys().filter(|id| !live.contains_key(*id)) {
            t.end(EPIC, &format!("egl:{id}"));
        }
        self.active = live;
    }
    fn clear(&mut self, t: &mut Transfers) {
        for (id, _) in self.active.drain() {
            t.end(EPIC, &format!("egl:{id}"));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_overrides_stale_active_queue() {
        let mut q = Queue::default();
        let mut t = Transfers::default();
        for (event, paused) in [("Paused", true), ("Started", false)] {
            q.line(&format!("category=Download.QueueOperation{event} download_key=game:ns:item:Garlic"), &mut t);
            assert_eq!(q.paused.contains("Garlic"), paused);
        }
        t.observe(EPIC, "egl:Garlic", "Enter the Gungeon", Some(0.5));
        t.epic_line("LogExit: Exiting");
        assert_eq!(t.active.len(), 1);
    }
    #[test]
    fn finish_removes_only_the_matching_operation() {
        let mut q = Queue::default();
        let mut t = Transfers::default();
        q.active.insert("Example".into(), "new".into());
        t.observe(EPIC, "egl:Example", "Example", None);
        for id in ["old", "new", "new"] {
            q.line(&format!(r#"category=Download.Ended app_name="Example" operation_id="{id}" outcome="success""#), &mut t);
        }
        assert!(t.active.is_empty());
    }
    #[test]
    fn matches_the_game_not_disk_usage() {
        let rows = ["Enter the Gungeon", "Pobieranie", "3%", "28 min 49 s", "Dysk", "71%"].map(String::from);
        assert_eq!(progress(&rows, "Enter the Gungeon"), Some((0.03, Some(1729))));
        assert_eq!(progress(&rows, "Another game"), None);
        assert_eq!(progress(&["Pobieranie: Enter the Gungeon 21%".into()], "Enter the Gungeon"), Some((0.21, None)));
    }
}
