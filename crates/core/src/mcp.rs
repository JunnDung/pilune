//! MCP server definitions, profiles, and CLI config snippets for Ask AI chat.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerKind {
    Http { url: String },
    Stdio { command: String, #[serde(default)] args: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(flatten)]
    pub kind: ServerKind,
    #[serde(default)]
    pub secrets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(default)]
    pub servers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub servers: Vec<Server>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpCli {
    ClaudeCode,
    Cursor,
    CommandCode,
}

/// One imported server row: valid rows carry `server` and secret `values`; invalid or disabled rows carry `reason`.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub server: Option<Server>,
    pub values: Vec<(String, String)>,
    pub reason: Option<&'static str>,
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Found")
            .field("name", &self.name)
            .field("server", &self.server)
            .field(
                "values",
                &self.values.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            )
            .field("reason", &self.reason)
            .finish()
    }
}

pub fn valid_name(s: &str) -> bool {
    let n = s.len();
    (1..=40).contains(&n)
        && !s.contains("__")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn valid_secret_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn valid_command(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control())
}

/// HTTPS, hoặc HTTP tới chính máy này. Không nhận tên và mật khẩu nằm trong địa chỉ.
pub fn valid_url(s: &str) -> bool {
    let (https, rest) = match (s.strip_prefix("https://"), s.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (_, Some(rest)) => (false, rest),
        _ => return false,
    };
    let site = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host = match site.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => site.split(':').next().unwrap_or(""),
    };
    !host.is_empty()
        && !site.contains('@')
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
        && (https || matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1"))
}

fn name_taken<'a>(mut items: impl Iterator<Item = &'a str>, name: &str) -> bool {
    items.any(|n| n.eq_ignore_ascii_case(name))
}

fn normalize_store(store: Store) -> Store {
    let mut servers = Vec::new();
    for s in store.servers {
        if !valid_name(&s.name) {
            continue;
        }
        if name_taken(servers.iter().map(|x: &Server| x.name.as_str()), &s.name) {
            continue;
        }
        if !server_valid(&s) {
            continue;
        }
        servers.push(s);
    }
    let known: Vec<_> = servers.iter().map(|s| s.name.as_str()).collect();
    let mut profiles = Vec::new();
    for mut p in store.profiles {
        if !valid_name(&p.name) {
            continue;
        }
        if name_taken(profiles.iter().map(|x| x.name.as_str()), &p.name) {
            continue;
        }
        p.servers.retain(|n| known.iter().any(|k| k.eq_ignore_ascii_case(n)));
        profiles.push(p);
    }
    Store { servers, profiles }
}

fn server_valid(s: &Server) -> bool {
    if !valid_name(&s.name) || s.secrets.iter().any(|n| !valid_secret_name(n)) {
        return false;
    }
    match &s.kind {
        ServerKind::Http { url } => valid_url(url),
        ServerKind::Stdio { command, args } => {
            valid_command(command) && args.iter().all(|a| !a.chars().any(|c| c.is_control()))
        }
    }
}

/// File hỏng là lỗi, không phải kho trống: lưu đè lên sẽ mất mọi thứ.
pub fn parse_store(text: &str) -> Result<Store, &'static str> {
    toml_edit::de::from_str(text.trim_start_matches('\u{feff}')).map(normalize_store).map_err(|_| mcp_setup_error())
}

pub fn format_store(store: &Store) -> Result<String, &'static str> {
    toml_edit::ser::to_string(store).map_err(|_| mcp_setup_error())
}

pub fn profile_servers<'a>(store: &'a Store, profile: &str) -> Option<Vec<&'a Server>> {
    let profile = profile.trim();
    if profile.is_empty() {
        return None;
    }
    let list = store
        .profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(profile))?
        .servers
        .iter()
        .filter_map(|n| {
            store
                .servers
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(n))
        })
        .collect::<Vec<_>>();
    if list.is_empty() {
        return None;
    }
    Some(list)
}

/// Đọc `mcpServers` của Claude Code, Cursor hay Command Code: ba công cụ dùng cùng một dạng.
pub fn parse_import(text: &str) -> Result<Vec<Found>, &'static str> {
    if text.trim().is_empty() {
        return Ok(vec![]);
    }
    let bad = || crate::t!("Không đọc được tệp MCP.", "Could not read the MCP file.");
    let root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| bad())?;
    let servers = match root.get("mcpServers") {
        None => return Ok(vec![]),
        Some(v) => v.as_object().ok_or_else(bad)?,
    };
    Ok(servers
        .iter()
        .map(|(name, entry)| match import_one(name, entry) {
            Ok((server, values)) => Found { name: name.clone(), server: Some(server), values, reason: None },
            Err(reason) => Found { name: name.clone(), server: None, values: vec![], reason: Some(reason) },
        })
        .collect())
}

fn import_one(name: &str, entry: &Value) -> Result<(Server, Vec<(String, String)>), &'static str> {
    if entry["enabled"] == false || entry["disabled"] == true {
        return Err(crate::t!("Đang tắt", "Turned off"));
    }
    if !valid_name(name) {
        return Err(crate::t!("Tên không dùng được", "Name cannot be used"));
    }
    let text = |key: &str| entry[key].as_str().unwrap_or("").to_owned();
    let (kind, secret_key) = if entry.get("url").is_some() {
        (ServerKind::Http { url: text("url") }, "headers")
    } else {
        let args = entry["args"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(Into::into)).collect();
        (ServerKind::Stdio { command: text("command"), args }, "env")
    };
    let mut values = vec![];
    for (key, v) in entry[secret_key].as_object().into_iter().flatten() {
        let value = match v {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => v.to_string(),
            _ => return Err(crate::t!("Cấu hình không hợp lệ", "Settings are not valid")),
        };
        values.push((key.clone(), value));
    }
    // Biến của công cụ kia không có giá trị ở đây.
    if entry.to_string().contains("${") {
        return Err(crate::t!("Dùng biến, hãy thêm tay", "Uses variables, add it by hand"));
    }
    let server = Server { name: name.into(), kind, secrets: values.iter().map(|(k, _)| k.clone()).collect() };
    if !server_valid(&server) || values.iter().any(|(_, v)| v.is_empty() || v.chars().any(char::is_control)) {
        return Err(crate::t!("Cấu hình không hợp lệ", "Settings are not valid"));
    }
    Ok((server, values))
}

fn var_ref(cli: McpCli, var: &str) -> String {
    match cli {
        McpCli::Cursor => format!("${{env:{var}}}"),
        McpCli::ClaudeCode | McpCli::CommandCode => format!("${{{var}}}"),
    }
}

/// `(json, bindings)` where bindings are `(env_var, server_name, secret_name)`.
pub fn config_json(cli: McpCli, servers: &[Server]) -> (String, Vec<(String, String, String)>) {
    let mut bindings = Vec::new();
    let mut idx = 0usize;
    let mut map = Map::new();
    for server in servers {
        let mut entry = Map::new();
        match &server.kind {
            ServerKind::Http { url } => {
                entry.insert("url".into(), json!(url));
                if matches!(cli, McpCli::ClaudeCode) {
                    entry.insert("type".into(), json!("http"));
                }
                if !server.secrets.is_empty() {
                    let mut headers = Map::new();
                    for key in &server.secrets {
                        let var = format!("PILUNE_MCP_{idx}");
                        headers.insert(key.clone(), json!(var_ref(cli, &var)));
                        bindings.push((var, server.name.clone(), key.clone()));
                        idx += 1;
                    }
                    entry.insert("headers".into(), Value::Object(headers));
                }
            }
            ServerKind::Stdio { command, args } => {
                entry.insert("command".into(), json!(command));
                if !args.is_empty() {
                    entry.insert("args".into(), json!(args));
                }
                if matches!(cli, McpCli::CommandCode) {
                    entry.insert("transport".into(), json!("stdio"));
                }
                if !server.secrets.is_empty() {
                    let mut env = Map::new();
                    for key in &server.secrets {
                        let var = format!("PILUNE_MCP_{idx}");
                        env.insert(key.clone(), json!(var_ref(cli, &var)));
                        bindings.push((var, server.name.clone(), key.clone()));
                        idx += 1;
                    }
                    entry.insert("env".into(), Value::Object(env));
                }
            }
        }
        map.insert(server.name.clone(), Value::Object(entry));
    }
    (json!({ "mcpServers": map }).to_string(), bindings)
}

pub fn mcp_setup_error() -> &'static str {
    crate::t!(
        "Kết nối MCP chưa sẵn sàng. Kiểm tra cấu hình trong Cài đặt.",
        "MCP is not ready. Check your settings."
    )
}

pub fn mcp_secret_error() -> &'static str {
    crate::t!(
        "Kết nối MCP thiếu thông tin cần thiết. Kiểm tra cấu hình trong Cài đặt.",
        "MCP is missing a required value. Check your settings."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio() -> Server {
        Server {
            name: "good".into(),
            kind: ServerKind::Stdio {
                command: "node".into(),
                args: vec!["srv.js".into()],
            },
            secrets: vec!["TOKEN".into()],
        }
    }

    fn http() -> Server {
        Server {
            name: "api".into(),
            kind: ServerKind::Http { url: "https://mcp.example/tools".into() },
            secrets: vec!["Auth".into()],
        }
    }

    #[test]
    fn names_urls_commands() {
        assert!(valid_name("a-b_1"));
        assert!(!valid_name(""));
        assert!(!valid_name("a__b"));
        assert!(!valid_name(&"x".repeat(41)));
        assert!(valid_url("https://x.com"));
        assert!(valid_url("http://localhost/x"));
        assert!(valid_url("http://127.0.0.1:9"));
        assert!(valid_url("http://[::1]/"));
        assert!(!valid_url("http://evil.com"));
        for bad in ["https://u:p@x.com", "http://localhost.evil.com", "http://127.0.0.1.evil.com/", "http://localhost@evil.com", "http://evil.com\\@localhost", "https://", "https://a b.com", "ftp://x.com"] {
            assert!(!valid_url(bad), "{bad}");
        }
        assert!(!valid_command(""));
        assert!(!valid_command("a\0b"));
    }

    #[test]
    fn store_roundtrip_and_profile_filter() {
        let text = r#"
[[servers]]
name = "a"
kind = "stdio"
command = "node"
secrets = ["K"]

[[servers]]
name = "gone"
kind = "stdio"
command = "x"

[[profiles]]
name = "p"
servers = ["a", "missing"]
"#;
        let store = parse_store(text).unwrap();
        assert_eq!(store.servers.len(), 2);
        let got = profile_servers(&store, "p").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "a");
        let back = parse_store(&format_store(&store).unwrap()).unwrap();
        assert_eq!(back, store);
        assert!(parse_store("not toml [").is_err());
        assert_eq!(parse_store("").unwrap(), Store::default());
    }

    #[test]
    fn import_and_debug_hides_values() {
        let text = r#"{"mcpServers":{"ok":{"command":"node","args":["x"],"env":{"TOKEN":"sekret"}},"off":{"enabled":false,"command":"node"},"bad":{"command":""},"var":{"command":"x","env":{"K":"${HOME}"}},"web":{"type":"sse","url":"https://x.com/sse","headers":{"X-Key":"sekret2"}}}}"#;
        let rows = parse_import(text).unwrap();
        let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(row("ok").values, [("TOKEN".to_string(), "sekret".to_string())]);
        assert!(matches!(row("web").server.as_ref().unwrap().kind, ServerKind::Http { .. }));
        for name in ["off", "bad", "var"] {
            assert!(row(name).server.is_none() && row(name).reason.is_some(), "{name}");
        }
        let shown = format!("{rows:?}");
        assert!(shown.contains("TOKEN") && !shown.contains("sekret"));
        assert!(parse_import("").unwrap().is_empty());
        assert!(parse_import("{").is_err());
    }

    #[test]
    fn config_json_stdio_each_cli() {
        let s = stdio();
        let (cc, b) = config_json(McpCli::ClaudeCode, &[s.clone()]);
        assert_eq!(b, [("PILUNE_MCP_0".into(), "good".into(), "TOKEN".into())]);
        assert_eq!(
            cc,
            r#"{"mcpServers":{"good":{"command":"node","args":["srv.js"],"env":{"TOKEN":"${PILUNE_MCP_0}"}}}}"#
        );
        let (cur, _) = config_json(McpCli::Cursor, &[s.clone()]);
        assert_eq!(
            cur,
            r#"{"mcpServers":{"good":{"command":"node","args":["srv.js"],"env":{"TOKEN":"${env:PILUNE_MCP_0}"}}}}"#
        );
        let (cmd, _) = config_json(McpCli::CommandCode, &[s]);
        assert_eq!(
            cmd,
            r#"{"mcpServers":{"good":{"command":"node","args":["srv.js"],"transport":"stdio","env":{"TOKEN":"${PILUNE_MCP_0}"}}}}"#
        );
    }

    #[test]
    fn config_json_http_each_cli() {
        let s = http();
        let (cc, _) = config_json(McpCli::ClaudeCode, &[s.clone()]);
        assert_eq!(
            cc,
            r#"{"mcpServers":{"api":{"url":"https://mcp.example/tools","type":"http","headers":{"Auth":"${PILUNE_MCP_0}"}}}}"#
        );
        let (cur, _) = config_json(McpCli::Cursor, &[s.clone()]);
        assert_eq!(
            cur,
            r#"{"mcpServers":{"api":{"url":"https://mcp.example/tools","headers":{"Auth":"${env:PILUNE_MCP_0}"}}}}"#
        );
        let (cmd, _) = config_json(McpCli::CommandCode, &[s]);
        assert_eq!(
            cmd,
            r#"{"mcpServers":{"api":{"url":"https://mcp.example/tools","headers":{"Auth":"${PILUNE_MCP_0}"}}}}"#
        );
    }
}
