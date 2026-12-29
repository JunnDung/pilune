//! Hồ sơ MCP của Hỏi AI: `chat-mcp.toml` cạnh `config.toml`, giá trị bí mật trong Credential Manager.
use pilune_core::{
    config::{ChatConfig, Provider},
    mcp::{McpCli, Store, config_json, format_store, mcp_secret_error, mcp_setup_error, parse_store, profile_servers},
};
use std::{fs, io, path::PathBuf};

const OWNER: &str = "chat-mcp";
type Result<T> = std::result::Result<T, &'static str>;

fn path() -> PathBuf {
    crate::files::Files::config_dir().join("chat-mcp.toml")
}

pub fn load() -> Result<Store> {
    match fs::read_to_string(path()) {
        Ok(text) => parse_store(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Store::default()),
        Err(_) => Err(mcp_setup_error()),
    }
}

pub fn secret(server: &str, name: &str) -> Option<String> {
    crate::secrets::get(OWNER, &format!("{server}/{name}"))
}

/// Phần MCP của một câu hỏi. Trống khi không chọn hồ sơ.
#[derive(Default)]
pub struct Mcp {
    pub names: Vec<String>,
    /// File cấu hình cho CLI, chỉ có tên biến, không có giá trị.
    pub json: String,
    /// Giá trị bí mật, chỉ đưa vào môi trường của tiến trình con.
    pub env: Vec<(String, String)>,
}

pub fn prepare(c: &ChatConfig, store: &Store, secret: &dyn Fn(&str, &str) -> Option<String>) -> Result<Mcp> {
    let cli = match c.provider {
        Provider::ClaudeCode => McpCli::ClaudeCode,
        Provider::Cursor => McpCli::Cursor,
        Provider::CommandCode => McpCli::CommandCode,
        _ => return Err(mcp_setup_error()),
    };
    let servers: Vec<_> = profile_servers(store, &c.mcp_profile).ok_or(mcp_setup_error())?.into_iter().cloned().collect();
    let (json, vars) = config_json(cli, &servers);
    let env = vars
        .into_iter()
        .map(|(var, server, name)| Ok((var, secret(&server, &name).ok_or(mcp_secret_error())?)))
        .collect::<Result<_>>()?;
    Ok(Mcp { names: servers.into_iter().map(|s| s.name).collect(), json, env })
}

#[test]
fn prepare_keeps_secrets_out_of_the_file() {
    let store = parse_store(
        "[[servers]]\nname = \"s\"\nkind = \"stdio\"\ncommand = \"node\"\nsecrets = [\"K\"]\n[[profiles]]\nname = \"p\"\nservers = [\"s\"]\n",
    )
    .unwrap();
    for provider in [Provider::ClaudeCode, Provider::Cursor, Provider::CommandCode] {
        let mut c = ChatConfig { mcp_profile: "p".into(), provider, ..ChatConfig::default() };
        let got = prepare(&c, &store, &|_, _| Some("sekret".into())).unwrap();
        assert_eq!(got.names, ["s"]);
        assert_eq!(got.env, [("PILUNE_MCP_0".to_string(), "sekret".to_string())]);
        assert!(got.json.contains("PILUNE_MCP_0") && !got.json.contains("sekret"));
        assert!(prepare(&c, &store, &|_, _| None).is_err());
        c.mcp_profile = "gone".into();
        assert!(prepare(&c, &store, &|_, _| Some("sekret".into())).is_err());
    }
}
