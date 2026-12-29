//! Hồ sơ MCP của Hỏi AI: `chat-mcp.toml` cạnh `config.toml`, giá trị bí mật trong Credential Manager.
use pilune_core::{
    config::{ChatConfig, Provider},
    data::Secret,
    mcp::{
        ImportRow, McpChange, McpCli, Server, Store, apply_change, config_json, format_store, mcp_secret_error,
        mcp_setup_error, parse_import, parse_store, profile_servers, Found,
    },
    msg::{Emit, Event},
    settings::{Data, McpJob},
};
use std::{
    env, fs, io,
    path::PathBuf,
    sync::Mutex,
};

const OWNER: &str = "chat-mcp";
type Result<T> = std::result::Result<T, &'static str>;

static MCP_LOCK: Mutex<()> = Mutex::new(());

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

fn save(store: &Store) -> Result<()> {
    let text = format_store(store)?;
    crate::files::write_atomic(&path(), text.as_bytes()).map_err(|_| mcp_setup_error())
}

fn cred_set(server: &str, name: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(mcp_secret_error());
    }
    crate::secrets::set(OWNER, &format!("{server}/{name}"), value).map_err(|_| {
        pilune_core::t!("Không lưu được khoá vào Credential Manager.", "Could not save the key in Credential Manager.")
    })
}

fn cred_remove(server: &Server) {
    for name in &server.secrets {
        let _ = crate::secrets::set(OWNER, &format!("{}/{name}", server.name), "");
    }
}

pub fn secret(server: &str, name: &str) -> Option<String> {
    crate::secrets::get(OWNER, &format!("{server}/{name}"))
}

fn import_file(cli: McpCli) -> &'static str {
    match cli {
        McpCli::ClaudeCode => ".claude.json",
        McpCli::Cursor => r".cursor\mcp.json",
        McpCli::CommandCode => r".commandcode\mcp.json",
    }
}

/// Chỉ đọc file của công cụ khác, không bao giờ ghi.
fn read_import(cli: McpCli) -> Result<Vec<Found>> {
    let home = env::var_os("USERPROFILE").map(PathBuf::from).ok_or(mcp_setup_error())?;
    match fs::read_to_string(home.join(import_file(cli))) {
        Ok(text) => parse_import(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(_) => Err(pilune_core::t!("Không đọc được tệp MCP.", "Could not read the MCP file.")),
    }
}

fn import_all() -> Vec<ImportRow> {
    let rows = |cli| match read_import(cli) {
        Ok(found) => found.into_iter().map(|f| ImportRow::from_found(cli, f)).collect(),
        Err(e) => vec![ImportRow { name: import_file(cli).into(), source: cli, server: None, secrets: vec![], reason: Some(e) }],
    };
    McpCli::ALL.into_iter().flat_map(rows).collect()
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

pub fn run_settings(job: McpJob, emit: Emit) {
    crate::worker::aside(move || emit(Event::Settings(mcp_data(job))));
}

fn mcp_data(job: McpJob) -> Data {
    match job {
        McpJob::Load => Data::Mcp(load()),
        McpJob::Import => Data::McpImport(import_all()),
        McpJob::Change { change, secrets } => Data::Mcp(apply_job(change, secrets)),
    }
}

/// Thêm máy chủ: xét tên trước khi chạm vào Credential Manager, để không đè khoá của máy chủ đang có.
fn add(store: Store, server: Server, profile: String, values: Vec<(String, Secret)>) -> Result<Store> {
    let next = apply_change(store, &McpChange::Add { server: server.clone(), profile })?;
    let saved = server
        .secrets
        .iter()
        .try_for_each(|name| {
            let value = values.iter().find(|(k, _)| k == name).ok_or(mcp_secret_error())?;
            cred_set(&server.name, name, &value.1.0)
        })
        .and_then(|()| save(&next));
    if let Err(e) = saved {
        cred_remove(&server);
        return Err(e);
    }
    Ok(next)
}

fn apply_job(change: McpChange, secrets: Vec<(String, Secret)>) -> Result<Store> {
    let _guard = MCP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let store = load()?;
    match change {
        McpChange::Add { server, profile } => add(store, server, profile, secrets),
        McpChange::Import { source, name, profile } => {
            let found = read_import(source)?.into_iter().find(|f| f.name == name).ok_or(mcp_setup_error())?;
            let server = found.server.ok_or(mcp_setup_error())?;
            add(store, server, profile, found.values.into_iter().map(|(k, v)| (k, Secret(v))).collect())
        }
        change => {
            let gone = match &change {
                McpChange::Remove(name) => store.servers.iter().find(|s| s.name.eq_ignore_ascii_case(name)).cloned(),
                _ => None,
            };
            let next = apply_change(store, &change)?;
            save(&next)?;
            if let Some(server) = gone {
                cred_remove(&server);
            }
            Ok(next)
        }
    }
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
        let empty = Store { profiles: vec![pilune_core::mcp::Profile { name: "new".into(), servers: vec![] }], ..Store::default() };
        c.mcp_profile = "new".into();
        assert!(prepare(&c, &empty, &|_, _| None).unwrap().names.is_empty());
        c.mcp_profile = "gone".into();
        assert!(prepare(&c, &store, &|_, _| Some("sekret".into())).is_err());
    }
}
