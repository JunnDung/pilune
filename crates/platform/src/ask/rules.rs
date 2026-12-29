//! Ghi quyền của CLI vào thư mục chạy riêng trước mỗi câu hỏi.
use pilune_core::{
    ask::{command_code_rules, cursor_rules, valid_folder},
    config::{ChatConfig, Provider},
    t,
};
use serde_json::{Map, Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

type Result<T> = std::result::Result<T, &'static str>;

fn failed() -> &'static str {
    t!("Không ghi được cấu hình quyền cho AI.", "Could not write AI permission settings.")
}

fn mcp_bad() -> &'static str {
    t!("Không đọc được cấu hình MCP của Command Code.", "Could not read Command Code MCP settings.")
}

/// Bỏ cấu hình mà lần chạy trước có thể đã để lại: AI được sửa file có thể tự ghi thêm quyền, hook hay MCP cho lần sau.
/// Chỉ xoá mục cấu hình, không xoá file AI làm ra cho người dùng.
fn clear(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.starts_with('.') && !matches!(name.as_str(), "agents.md" | "claude.md" | "claude.local.md") {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path()).or_else(|_| fs::remove_dir(entry.path()))?;
        }
    }
    Ok(())
}

/// Tiến trình vừa bị dừng còn giữ file một lúc ngắn.
pub fn clear_patiently(dir: &Path) -> Result<()> {
    for _ in 0..40 {
        if clear(dir).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(failed())
}

fn write(path: PathBuf, body: &str) -> Result<()> {
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(path, body))
        .map_err(|_| failed())
}

/// Lỗi ở đây thì không được chạy CLI: thiếu quy tắc, Cursor tự ghi file.
pub fn prepare_dir(c: &ChatConfig, source: Provider, dir: &Path) -> Result<()> {
    clear_patiently(dir)?;
    match source {
        Provider::Cursor => write(dir.join(r".cursor\cli.json"), &cursor_rules(c)),
        Provider::CommandCode => {
            write(dir.join(r".commandcode\settings.json"), &command_code_rules(c))?;
            let own = env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(r".commandcode\mcp.json"));
            let text = match own.map(fs::read_to_string) {
                Some(Ok(text)) => text,
                Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => return Err(mcp_bad()),
                _ => return Ok(()),
            };
            write(dir.join(".mcp.json"), &hide_mcp(&text)?)
        }
        _ => Ok(()),
    }
}

/// Command Code luôn nạp MCP của người dùng. Mục cùng tên ở thư mục chạy, đã tắt, che mục đó đi.
fn hide_mcp(own: &str) -> Result<String> {
    let own: Value = serde_json::from_str(own.trim_start_matches('\u{feff}')).map_err(|_| mcp_bad())?;
    let mut hidden = Map::new();
    match own.as_object().map(|o| o.get("mcpServers")) {
        Some(Some(Value::Object(servers))) => {
            for name in servers.keys() {
                hidden.insert(name.clone(), json!({"transport": "stdio", "enabled": false, "command": "none"}));
            }
        }
        Some(None) => {}
        _ => return Err(mcp_bad()),
    }
    Ok(json!({ "mcpServers": hidden }).to_string())
}

/// Thư mục người dùng riêng cho Cursor: không có MCP, hook của người dùng, và bản sao cuộc trò chuyện nằm ở đây.
pub fn cursor_home() -> Result<PathBuf> {
    let home = env::temp_dir().join("pilune-cursor-home");
    fs::create_dir_all(&home).map_err(|_| failed())?;
    clear_patiently(&home)?;
    Ok(home)
}

pub fn folder_for_run(c: &ChatConfig) -> Result<Option<PathBuf>> {
    let folder = c.folder.trim();
    if folder.is_empty() {
        return Ok(None);
    }
    valid_folder(folder)?;
    let path = PathBuf::from(folder);
    if !path.is_dir() {
        return Err(t!("Thư mục không tồn tại.", "Folder does not exist."));
    }
    Ok(Some(path))
}

pub fn folder_scoped(c: &ChatConfig) -> bool {
    c.allows("read") || c.allows("edit") || c.allows("run")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_replaces_planted_settings_and_keeps_files() {
        let dir = env::temp_dir().join(format!("pilune-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in [".cursor", ".commandcode"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let planted = [r".cursor\hooks.json", r".commandcode\settings.local.json", ".mcp.json", "AGENTS.md"];
        for name in planted {
            fs::write(dir.join(name), "planted").unwrap();
        }
        fs::write(dir.join("report.txt"), "made for the user").unwrap();
        let c = ChatConfig { allow: vec!["read".into()], ..ChatConfig::default() };
        prepare_dir(&c, Provider::Cursor, &dir).unwrap();
        for name in planted {
            assert!(!dir.join(name).exists(), "{name}");
        }
        assert!(dir.join("report.txt").is_file());
        assert_eq!(fs::read_to_string(dir.join(r".cursor\cli.json")).unwrap(), cursor_rules(&c));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_own_mcp_server_is_hidden() {
        let out: Value = serde_json::from_str(&hide_mcp(r#"{"mcpServers":{"a":{"command":"x","env":{"K":"secret"}},"b":{}}}"#).unwrap()).unwrap();
        for name in ["a", "b"] {
            assert_eq!(out["mcpServers"][name], json!({"transport":"stdio","enabled":false,"command":"none"}));
        }
        assert!(hide_mcp("{}").is_ok());
        for bad in ["", "[]", "not json", r#"{"mcpServers":[]}"#] {
            assert!(hide_mcp(bad).is_err(), "{bad}");
        }
    }
}
