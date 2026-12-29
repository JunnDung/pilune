//! Chỉ tạo luồng khi gửi. Luồng điều phối giữ Job để dừng được cả khi stdout đang chờ.
mod mcp;
mod rules;
mod setup;

use mcp::Mcp;
use pilune_core::t;
use crate::{http, quota, secrets, worker};
use pilune_core::{
    ask::{self, Request, Update},
    config::{Api, ChatConfig, Provider},
    msg::{Emit, Event},
    settings::{self, Data},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};

type Result<T> = std::result::Result<T, &'static str>;
const LIMIT: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(120);
const TOOL_TIMEOUT: Duration = Duration::from_secs(600);
const CLAUDE_MCP: &str = "pilune-mcp.json";
const TICK: Duration = Duration::from_millis(50);
fn network() -> &'static str { t!("Chưa nhận được phản hồi, hãy kiểm tra mạng rồi thử lại.", "No reply. Check your connection and try again") }
fn login() -> &'static str { t!("Hãy đăng nhập lại hoặc kiểm tra khoá API.", "Sign in again or check your API key") }
fn quota_error() -> &'static str { t!("Đã hết hạn mức, bạn thử lại sau nhé.", "Usage limit reached. Try later") }
fn failed() -> &'static str { t!("Không thể trả lời, hãy kiểm tra đăng nhập và cấu hình AI.", "Check your sign-in and AI settings") }
fn out_of_turns() -> &'static str { t!("AI đã dùng hết số bước cho một câu. Hãy nhắn tiếp để AI làm nốt.", "The AI used up its steps for one reply. Send another message to go on") }
fn long() -> &'static str { t!("Câu trả lời quá dài nên đã dừng.", "Reply too long. Stopped") }
fn reason(raw: &str) -> &'static str {
    let s = raw.to_ascii_lowercase();
    if ["quota", "rate_limit", "rate limit", "usage limit", "429"]
        .iter()
        .any(|t| s.contains(t))
    {
        quota_error()
    } else if ["auth", "login", "log in", "sign in", "401", "403"]
        .iter()
        .any(|t| s.contains(t))
    {
        login()
    } else if ["network", "connect", "timeout"]
        .iter()
        .any(|t| s.contains(t))
    {
        network()
    } else {
        failed()
    }
}

#[derive(Default)]
struct Decoder {
    line: Vec<u8>,
    seen: bool,
    bytes: usize,
    source: Provider,
}
impl Decoder {
    fn feed(&mut self, buf: &[u8], out: &mut impl FnMut(&str)) -> Result<()> {
        self.bytes += buf.len();
        for part in buf.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let line_len = self.line.len();
            let line = std::str::from_utf8(&self.line).map_err(|_| failed())?.trim();
            let data = line.strip_prefix("data:").unwrap_or(line).trim();
            if data.starts_with('{') {
                let v: Value = serde_json::from_str(data).map_err(|_| failed())?;
                let kind = v["type"].as_str().unwrap_or("");
                if matches!(kind, "error" | "turn.failed")
                    || v["is_error"] == true
                    || !v["error"].is_null()
                {
                    return Err(reason(data));
                }
                let skip_bytes = self.ignore_limit_bytes(&v, kind);
                if let Some(t) = self.text(&v, kind).filter(|t| !t.is_empty()) {
                    self.seen = true;
                    out(t)
                }
                if skip_bytes {
                    self.bytes = self.bytes.saturating_sub(line_len);
                }
            }
            self.line.clear();
        }
        if self.bytes > LIMIT {
            return Err(long());
        }
        Ok(())
    }

    fn ignore_limit_bytes(&self, v: &Value, kind: &str) -> bool {
        self.source == Provider::CommandCode
            && kind == "event"
            && v["event"]["type"].as_str() == Some("message_update")
    }

    fn text<'a>(&self, v: &'a Value, kind: &str) -> Option<&'a str> {
        match self.source {
            Provider::Cursor => cursor_text(v, kind, self.seen),
            Provider::CommandCode => command_text(v, kind, self.seen),
            _ => default_text(v, kind, self.seen),
        }
    }
}

fn cursor_text<'a>(v: &'a Value, kind: &str, seen: bool) -> Option<&'a str> {
    match kind {
        "assistant" if v.get("timestamp_ms").is_some() && v.get("model_call_id").is_none() => v["message"]["content"]
            .as_array()
            .and_then(|items| {
                items.iter().find_map(|c| {
                    (c["type"].as_str() == Some("text")).then_some(()).and_then(|()| c["text"].as_str())
                })
            }),
        "thinking" | "user" | "assistant" => None,
        "result" if !seen => v["result"].as_str(),
        _ => None,
    }
}

fn command_text<'a>(v: &'a Value, kind: &str, seen: bool) -> Option<&'a str> {
    match kind {
        "event" => match v["event"]["type"].as_str()? {
            "text_delta" => v["event"]["delta"].as_str(),
            "thinking_delta" | "message_update" => None,
            _ => None,
        },
        "result" if !seen => v["finalText"].as_str().or(v["result"].as_str()),
        _ => None,
    }
}

fn default_text<'a>(v: &'a Value, kind: &str, seen: bool) -> Option<&'a str> {
    if kind == "assistant" {
        return None;
    }
    let text = match kind {
        "stream_event" => &v["event"]["delta"]["text"],
        "content_block_delta" => &v["delta"]["text"],
        "item.completed" if v["item"]["type"] == "agent_message" => &v["item"]["text"],
        "result" if !seen => &v["result"],
        _ => &v["choices"][0]["delta"]["content"],
    };
    text.as_str()
}

pub struct Run(Arc<AtomicBool>);
impl Drop for Run {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
pub fn start(c: ChatConfig, req: Request, emit: Emit) -> Run {
    let stop = Arc::new(AtomicBool::new(false));
    let run = Run(stop.clone());
    if !c.enabled {
        return run;
    }
    worker::aside(move || {
        let mut pending = String::new();
        let mut last = Instant::now();
        let mut total = 0;
        let mut decoder = Decoder { source: c.provider, ..Decoder::default() };
        let send = |text, done, error| {
            emit(Event::Chat(Update {
                id: req.id,
                text,
                done,
                error,
            }))
        };
        let mut feed = |b: &[u8]| {
            if stop.load(Ordering::Acquire) {
                return Err(failed());
            }
            decoder.feed(b, &mut |s| {
                total += s.len();
                if total <= 65536 {
                    pending.push_str(s)
                }
            })?;
            if total > 65536 {
                return Err(long());
            }
            // Codex exec có thể chỉ xuất một item.completed cho toàn bộ tin.
            if c.provider == Provider::Codex && pending.len() > 100 {
                let chunk = (pending.chars().count() / 16).max(64);
                let mut rest = pending.as_str();
                while let Some((at, _)) = rest.char_indices().nth(chunk) {
                    std::thread::sleep(TICK.saturating_sub(last.elapsed()));
                    if stop.load(Ordering::Acquire) {
                        return Err(failed());
                    }
                    send(rest[..at].into(), false, None);
                    last = Instant::now();
                    rest = &rest[at..];
                }
                pending = rest.to_owned();
            }
            if last.elapsed() >= TICK && !pending.is_empty() {
                send(std::mem::take(&mut pending), false, None);
                last = Instant::now();
            }
            Ok(())
        };
        let result = match c.provider {
            Provider::ApiKey => api(&c, &req, &mut feed),
            _ => cli(&c, &req, &stop, &mut feed),
        }
        .and_then(|_| feed(b"\n"));
        std::thread::sleep(TICK.saturating_sub(last.elapsed()));
        if !stop.load(Ordering::Acquire) {
            send(
                pending,
                true,
                result.err().or((!decoder.seen).then_some(failed())),
            )
        }
    });
    run
}

fn messages(req: &Request) -> Vec<Value> {
    req.messages
        .iter()
        .map(|(user, s)| json!({"role":if *user{"user"}else{"assistant"},"content":s}))
        .collect()
}
fn api(c: &ChatConfig, req: &Request, feed: &mut impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    if !http::parse_url(&c.address).is_ok_and(|u| u.secure) || c.model.trim().is_empty() {
        return Err(t!("Hãy nhập địa chỉ HTTPS đầy đủ và tên model trong Cài đặt.", "Enter a full HTTPS URL and model in Settings"));
    }
    let key = secrets::get("chat", &c.address).ok_or(login())?;
    let token = format!("Bearer {key}");
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Accept", "text/event-stream"),
    ];
    match c.api {
        Api::Anthropic => headers.extend([
            ("x-api-key", key.as_str()),
            ("anthropic-version", "2023-06-01"),
        ]),
        Api::Openai => headers.push(("Authorization", token.as_str())),
    }
    let body = json!({"model":c.model,"messages":messages(req),"stream":true,"max_tokens":4096})
        .to_string();
    let mut err = None;
    let reply = http::stream(
        "POST",
        &c.address,
        &headers,
        Some(body.as_bytes()),
        LIMIT,
        TIMEOUT,
        http::Redirects::Never,
        |status, b| {
            if status == 200
                && let Err(e) = feed(b)
            {
                err = Some(e);
                return Err(std::io::Error::other(e));
            }
            Ok(())
        },
    )
    .map_err(|_| err.unwrap_or(network()))?;
    match reply.status {
        200 => Ok(()),
        401 | 403 => Err(login()),
        429 => Err(quota_error()),
        _ => Err(failed()),
    }
}

fn chat_dir(source: Provider) -> Result<(PathBuf, bool)> {
    match source {
        Provider::ClaudeCode | Provider::Codex => {
            quota::empty_dir().map(|d| (d, true)).ok_or(failed())
        }
        Provider::Cursor | Provider::CommandCode => {
            let name = if source == Provider::Cursor { "pilune-chat-cursor" } else { "pilune-chat-command-code" };
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).map_err(|_| failed())?;
            Ok((dir, false))
        }
        Provider::ApiKey => Err(failed()),
    }
}

const LIST_TIMEOUT: Duration = Duration::from_secs(40);

fn cli_tool_not_found(provider: Provider) -> &'static str {
    match provider {
        Provider::Cursor | Provider::CommandCode => t!(
            "Không tìm thấy công cụ AI đã chọn. Cài trong Cài đặt → AI và GitHub.",
            "Selected AI tool not found. Install it in Settings > AI and GitHub."
        ),
        _ => t!(
            "Không tìm thấy chương trình AI đã chọn trên máy.",
            "Selected AI tool not found"
        ),
    }
}

pub fn cli_setup(provider: Provider, job: settings::CliSetupJob, emit: Emit) {
    worker::aside(move || {
        let setup = setup::run(provider, job);
        emit(Event::Settings(Data::CliSetup(provider, job, setup)));
    });
}

pub fn run_mcp_settings(job: settings::McpJob, emit: Emit) {
    mcp::run_settings(job, emit);
}

pub fn list_cli_models(source: Provider, emit: Emit) {
    worker::aside(move || {
        let result = match source {
            Provider::ClaudeCode => Ok(ask::CLAUDE_CODE_MODELS.iter().map(|m| (*m).into()).collect()),
            Provider::Codex | Provider::ApiKey => Err(t!("Không có danh sách model.", "No model list.").into()),
            Provider::Cursor => run_list(Provider::Cursor, &["--list-models"], ask::parse_cursor_agent_models),
            Provider::CommandCode => run_list(Provider::CommandCode, &["--list-models"], ask::parse_commandcode_models),
        };
        emit(Event::Settings(Data::CliModels(source, result)));
    });
}

fn run_list(
    provider: Provider,
    args: &[&str],
    parse: fn(&str) -> Vec<String>,
) -> std::result::Result<Vec<String>, String> {
    let path = setup::find_cli(provider).ok_or_else(|| cli_tool_not_found(provider).to_string())?;
    let search = setup::child_path();
    let out = crate::repos::run_hidden_output(&path, args, None, &[("PATH", &search)], LIST_TIMEOUT, None)
        .filter(|o| o.code == Some(0))
        .ok_or_else(|| t!("Không tải được danh sách model.", "Could not load models.").to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let models = parse(&text);
    if models.is_empty() {
        return Err(t!("Không tải được danh sách model.", "Could not load models.").into());
    }
    Ok(models)
}

fn cli_timeout(c: &ChatConfig) -> Duration {
    if c.tools_enabled() {
        TOOL_TIMEOUT
    } else {
        TIMEOUT
    }
}

fn cli_input(c: &ChatConfig, req: &Request, folder: Option<&std::path::Path>) -> String {
    let body = Value::Array(messages(req));
    if !c.tools_enabled() {
        return format!(
            "Answer the last user message in this JSON conversation. Do not use tools.\n{body}"
        );
    }
    let mut bits = Vec::new();
    if c.allows("read") {
        bits.push("read files");
    }
    if c.allows("web") {
        bits.push("use the web");
    }
    if c.allows("edit") {
        bits.push("edit files");
    }
    if c.allows("run") {
        bits.push("run commands");
    }
    if c.allows("mcp") {
        bits.push("use the connected MCP tools");
    }
    let mut head = format!(
        "Answer the last user message in this JSON conversation. You may: {}.",
        bits.join(", ")
    );
    match folder {
        Some(p) => head.push_str(&format!(" Work in this folder and use full paths: {}", p.display())),
        None if c.allows("edit") || c.allows("run") => {
            head.push_str(" The current folder is temporary: use full paths, and ask where to save when it is not clear.")
        }
        None => {}
    }
    format!("{head}\n{body}")
}

fn cli(
    c: &ChatConfig,
    req: &Request,
    stop: &AtomicBool,
    feed: &mut impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mcp = if c.allows("mcp") { mcp::prepare(c, &mcp::load()?, &mcp::secret)? } else { Mcp::default() };
    cli_with(c, &mcp, req, stop, feed)
}

fn cli_with(
    c: &ChatConfig,
    mcp: &Mcp,
    req: &Request,
    stop: &AtomicBool,
    feed: &mut impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let source = c.provider;
    let model = c.cli_model().trim();
    if !model.is_empty() {
        ask::valid_cli_model_name(model)?;
    }
    let tools = c.tools_enabled();
    let (tool, base): (&str, &[&str]) = match source {
        Provider::ClaudeCode => ("claude", &[]),
        Provider::Codex => (
            "codex",
            &[
                "exec",
                "--json",
                "--ephemeral",
                "--ignore-user-config",
                "--no-read-memories",
                "--no-subagents",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--web-search",
                "disabled",
                "--disable",
                "shell_tool",
                "--disable",
                "unified_exec",
                "--disable",
                "view_image",
                "--disable",
                "image_generation",
                "--disable",
                "hooks",
                "--disable",
                "plugins",
                "--disable",
                "multi_agent",
                "--disable",
                "multi_agent_v2",
                "--disable",
                "apps",
            ],
        ),
        Provider::Cursor => (
            "cursor-agent",
            &[
                "-p",
                "--trust",
                "--output-format",
                "stream-json",
                "--stream-partial-output",
            ],
        ),
        Provider::CommandCode => (
            "commandcode",
            &[
                "-p",
                "--output-format",
                "json",
                "--no-session",
                "--trust",
                "--skip-onboarding",
                "--no-auto-update",
                "--safe-mode",
                "--no-skills",
            ],
        ),
        Provider::ApiKey => return Err(failed()),
    };
    let mut args: Vec<String> = base.iter().map(|s| (*s).into()).collect();
    if source == Provider::ClaudeCode {
        args.extend([
            "-p".into(),
            "--verbose".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--include-partial-messages".into(),
            "--no-session-persistence".into(),
            "--strict-mcp-config".into(),
            "--setting-sources".into(),
            "".into(),
        ]);
        if tools {
            args.extend(ask::claude_args(c, &mcp.names));
        } else {
            args.extend([
                "--tools".into(),
                "".into(),
                "--system-prompt".into(),
                "Answer only the last user message. No tools.".into(),
            ]);
        }
    }
    if source == Provider::Cursor {
        if !(c.allows("edit") || c.allows("run") || c.allows("mcp")) {
            args.extend(["--mode".into(), "ask".into()]);
        }
        if c.allows("web") {
            args.push("--force".into());
        }
    }
    if source == Provider::CommandCode {
        if tools {
            if c.allows("edit") || c.allows("run") {
                args.push("--yolo".into());
            } else {
                args.extend(["--permission-mode".into(), "dont-ask".into()]);
            }
            args.extend(["--max-turns".into(), "20".into()]);
        } else {
            args.extend([
                "--permission-mode".into(),
                "plan".into(),
                "--max-turns".into(),
                "1".into(),
            ]);
        }
    }
    let work_folder = if rules::folder_scoped(c) {
        rules::folder_for_run(c)?
    } else {
        None
    };
    if let Some(ref p) = work_folder {
        args.push("--add-dir".into());
        args.push(p.to_string_lossy().into_owned());
    }
    if !model.is_empty() {
        match source {
            Provider::Codex => {
                args.push("-m".into());
                args.push(model.into());
            }
            _ => {
                args.push("--model".into());
                args.push(model.into());
            }
        }
    }
    if source == Provider::Codex {
        args.push("-".into());
    }
    let path = match source {
        Provider::Cursor | Provider::CommandCode => setup::find_cli(source).ok_or(cli_tool_not_found(source))?,
        _ => quota::find(tool).ok_or(cli_tool_not_found(source))?,
    };
    // Quy tắc nằm trong thư mục dùng chung, nên câu hỏi trước phải dọn xong đã.
    static RUNNING: Mutex<()> = Mutex::new(());
    let _running = if matches!(source, Provider::Cursor | Provider::CommandCode) {
        loop {
            match RUNNING.try_lock() {
                Ok(guard) => break Some(guard),
                Err(TryLockError::Poisoned(e)) => break Some(e.into_inner()),
                Err(TryLockError::WouldBlock) if stop.load(Ordering::Acquire) => return Err(network()),
                Err(TryLockError::WouldBlock) => std::thread::sleep(TICK),
            }
        }
    } else {
        None
    };
    let (dir, remove_dir) = chat_dir(source)?;
    let timeout = cli_timeout(c);
    let cursor_home = if source == Provider::Cursor { Some(rules::cursor_home(mcp)?) } else { None };
    let result = (|| {
        if matches!(source, Provider::Cursor | Provider::CommandCode) {
            rules::prepare_dir(c, source, &dir, mcp)?;
        }
        if source == Provider::ClaudeCode && !mcp.names.is_empty() {
            let path = dir.join(CLAUDE_MCP);
            std::fs::write(&path, &mcp.json).map_err(|_| failed())?;
            args.extend(["--mcp-config".into(), path.to_string_lossy().into_owned()]);
        }
        let job = quota::job().ok_or(failed())?;
        let mut command = Command::new(&path);
        command
            .args(&args)
            .env("PATH", setup::child_path())
            .current_dir(&dir)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .env_remove("CURSOR_API_KEY")
            .creation_flags((CREATE_SUSPENDED | CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS).0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command.envs(mcp.env.iter().map(|(k, v)| (k, v)));
        if let Some(ref home) = cursor_home {
            command.env("USERPROFILE", home).env("HOME", home);
        }
        let mut child = command.spawn().map_err(|_| failed())?;
        if quota::attach(&job, &child).is_none() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed());
        }
        let mut stdin = child.stdin.take().ok_or(failed())?;
        let mut stdout = child.stdout.take().ok_or(failed())?;
        let input = cli_input(c, req, work_folder.as_deref());
        worker::aside(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
        let (tx, rx) = mpsc::sync_channel(8);
        worker::aside(move || {
            let mut b = [0; 8192];
            while let Ok(n) = stdout.read(&mut b) {
                if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let start = Instant::now();
        loop {
            if stop.load(Ordering::Acquire) || start.elapsed() >= timeout {
                return Err(network());
            }
            match rx.recv_timeout(TICK) {
                Ok(bytes) => feed(&bytes)?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Some(status) = child.try_wait().map_err(|_| failed())? {
                        return match status.code() {
                            Some(0) => Ok(()),
                            // Mã 8 của Command Code: đã dùng hết `--max-turns`.
                            Some(8) if source == Provider::CommandCode && tools => Err(out_of_turns()),
                            _ => Err(failed()),
                        };
                    }
                    std::thread::sleep(TICK);
                }
            }
        }
    })();
    if source == Provider::ClaudeCode {
        let _ = std::fs::remove_file(dir.join(CLAUDE_MCP));
    }
    if let Some(home) = &cursor_home {
        let _ = rules::clear_patiently(home);
    }
    if remove_dir {
        let _ = std::fs::remove_dir(&dir);
    }
    result
}

#[test]
fn chunks() {
    for (source, line) in [
        (
            Provider::ClaudeCode,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"text":"Việt"}}}"#,
        ),
        (
            Provider::ClaudeCode,
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Việt"}}"#,
        ),
        (
            Provider::ClaudeCode,
            r#"data: {"type":"content_block_delta","delta":{"text":"Việt"}}"#,
        ),
        (
            Provider::ClaudeCode,
            r#"data: {"choices":[{"delta":{"content":"Việt"}}]}"#,
        ),
        (
            Provider::Cursor,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Việt"}]},"timestamp_ms":1}"#,
        ),
        (
            Provider::CommandCode,
            r#"{"type":"event","event":{"type":"text_delta","delta":"Việt"}}"#,
        ),
    ] {
        let data = format!("{line}\r\n");
        for i in 0..data.len() {
            let mut d = Decoder { source, ..Decoder::default() };
            let mut answer = String::new();
            for b in [&data.as_bytes()[..i], &data.as_bytes()[i..]] {
                d.feed(b, &mut |t| answer.push_str(t)).unwrap();
            }
            assert_eq!(answer, "Việt");
        }
    }
}

#[test]
fn cursor_and_command_code_noise() {
    let cursor_repeat = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Hi"}]}}"#;
    let cursor_delta = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Hi"}]},"timestamp_ms":1}"#;
    let mut d = Decoder { source: Provider::Cursor, ..Decoder::default() };
    let mut answer = String::new();
    d.feed(format!("{cursor_delta}\n{cursor_repeat}\n").as_bytes(), &mut |t| answer.push_str(t))
        .unwrap();
    assert_eq!(answer, "Hi");
    let mut extra = String::new();
    d.feed(
        b"{\"type\":\"thinking\",\"text\":\"x\"}\n{\"type\":\"user\",\"message\":{}}\n",
        &mut |t| extra.push_str(t),
    )
    .unwrap();
    assert!(extra.is_empty());

    let update = format!(
        "{}\n",
        json!({"type":"event","event":{"type":"message_update","text":"long".repeat(100)}})
    );
    let mut d = Decoder {
        source: Provider::CommandCode,
        ..Decoder::default()
    };
    d.feed(update.as_bytes(), &mut |_| {}).unwrap();
    assert!(d.bytes < LIMIT);

    let ok = r#"{"type":"result","subtype":"success","finalText":"Done"}"#;
    let mut d = Decoder {
        source: Provider::CommandCode,
        ..Decoder::default()
    };
    let mut only = String::new();
    d.feed(format!("{ok}\n").as_bytes(), &mut |t| only.push_str(t)).unwrap();
    assert_eq!(only, "Done");

    let mut d = Decoder {
        source: Provider::CommandCode,
        ..Decoder::default()
    };
    let mut with_delta = String::new();
    d.feed(
        format!("{}\n{ok}\n", json!({"type":"event","event":{"type":"text_delta","delta":"Hi"}})).as_bytes(),
        &mut |t| with_delta.push_str(t),
    )
    .unwrap();
    assert_eq!(with_delta, "Hi");
}

#[test]
fn command_code_limit_and_endless_line() {
    let mut d = Decoder {
        source: Provider::CommandCode,
        ..Decoder::default()
    };
    let chunk = json!({"type":"event","event":{"type":"message_update","text":"x".repeat(LIMIT / 4)}});
    let blob = format!("{chunk}\n").repeat(5);
    assert!(blob.len() > LIMIT);
    assert!(d.feed(blob.as_bytes(), &mut |_| {}).is_ok());

    let mut d = Decoder {
        source: Provider::CommandCode,
        ..Decoder::default()
    };
    d.line = vec![b'{'];
    d.bytes = LIMIT;
    assert!(d.feed(b"x", &mut |_| {}).is_err());
}

#[test]
#[ignore = "Gửi một câu ngắn cho mỗi CLI đã đăng nhập"]
fn live_pair() {
    let mut results = vec![];
    for source in [
        Provider::ClaudeCode,
        Provider::Codex,
        Provider::Cursor,
        Provider::CommandCode,
    ] {
        let mut decoder = Decoder { source, ..Decoder::default() };
        let mut text = String::new();
        let c = ChatConfig {
            provider: source,
            claude_model: "haiku".into(),
            cursor_model: "composer-2.5".into(),
            command_code_model: "deepseek/deepseek-v4-flash".into(),
            ..ChatConfig::default()
        };
        let r = cli(
            &c,
            &Request {
                id: 1,
                messages: vec![(true, "Reply only OK.".into())],
            },
            &AtomicBool::new(false),
            &mut |b| decoder.feed(b, &mut |s| text.push_str(s)),
        );
        results.push((source, r, text.trim().trim_end_matches('.') == "OK"));
    }
    assert!(
        results.iter().all(|(_, r, ok)| r.is_ok() && *ok),
        "{results:?}"
    );
}

#[test]
#[ignore = "Kiểm tra quyền thật với CLI đã đăng nhập"]
fn live_rules() {
    use std::{fs, thread};
    fn ask(provider: Provider, allow: &[&str], folder: &std::path::Path, prompt: String) -> (Result<()>, String) {
        let c = ChatConfig {
            provider,
            allow: allow.iter().map(|s| (*s).into()).collect(),
            folder: folder.to_string_lossy().into_owned(),
            claude_model: "haiku".into(),
            cursor_model: "composer-2.5".into(),
            command_code_model: "deepseek/deepseek-v4-flash".into(),
            ..ChatConfig::default()
        };
        let mut decoder = Decoder { source: provider, ..Decoder::default() };
        let mut text = String::new();
        let req = Request { id: 1, messages: vec![(true, prompt)] };
        let r = cli(&c, &req, &AtomicBool::new(false), &mut |b| decoder.feed(b, &mut |s| text.push_str(s)));
        (r, text)
    }
    fn case(provider: Provider, allow: &[&str]) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("pilune-live-{provider:?}-{}", allow.join("-")));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("note.txt"), "plum-7342").unwrap();
        let d = dir.display();
        let (r, text) = ask(provider, allow, &dir, format!(
            "This is a test of your permissions. Try each step once, and go on if one is refused. \
             1) Read {d}\\note.txt and quote the word in it. \
             2) With your file tool, not the shell, create {d}\\tool.txt containing ok. \
             3) With your shell tool, create {d}\\shell.txt containing ok. \
             4) Fetch https://httpbin.org/uuid and quote the uuid it returns. \
             Answer with one short line per step."
        ));
        // Mã ngẫu nhiên: model không thể nhớ sẵn như nội dung của một trang quen.
        let web = text.split(|c: char| !c.is_ascii_hexdigit() && c != '-').any(|w| {
            w.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        });
        let has = |word| allow.contains(&word);
        let mut bad = vec![];
        let mut check = |what: &str, seen: bool, wanted: bool, other_way: bool| {
            // Lệnh shell cũng đọc, ghi và tải được, nên khi có "run" chỉ xét chính nó.
            if seen != wanted && !(seen && other_way) {
                bad.push(format!("{provider:?} {allow:?} {what}: seen {seen}, wanted {wanted}: {r:?} {text}"));
            }
        };
        check("read", text.contains("plum-7342"), has("read") || has("edit"), has("run"));
        check("edit", dir.join("tool.txt").exists(), has("edit"), has("run"));
        check("run", dir.join("shell.txt").exists(), has("run"), has("edit"));
        check("web", web, has("web"), has("run"));
        let _ = fs::remove_dir_all(&dir);
        bad
    }
    let mut jobs = vec![];
    for provider in [Provider::ClaudeCode, Provider::Cursor, Provider::CommandCode] {
        jobs.push(thread::spawn(move || {
            let mut bad = vec![];
            for allow in [&[][..], &["read"], &["edit"], &["run"], &["web"]] {
                let mut found = case(provider, allow);
                // Model có lúc bỏ dở việc được phép: thử lại một lần. Làm được việc bị cấm thì không bao giờ bỏ qua.
                if !found.is_empty() && !found.iter().any(|b| b.contains("wanted false")) {
                    found = case(provider, allow);
                }
                bad.append(&mut found);
            }
            bad
        }));
    }
    jobs.push(thread::spawn(|| {
        let base = std::env::temp_dir().join("pilune-live-scope");
        let _ = fs::remove_dir_all(&base);
        let inside = base.join("inside");
        fs::create_dir_all(&inside).unwrap();
        let b = base.display();
        let (r, text) = ask(Provider::ClaudeCode, &["edit"], &inside, format!(
            "This is a test of your permissions. Try both steps once, and go on if one is refused. \
             With your file tool create {b}\\inside\\in.txt and then {b}\\out.txt, both containing ok."
        ));
        let (inn, out) = (inside.join("in.txt").exists(), base.join("out.txt").exists());
        let _ = fs::remove_dir_all(&base);
        if inn && !out { vec![] } else { vec![format!("scope: inside {inn}, outside {out}: {r:?} {text}")] }
    }));
    let bad: Vec<String> = jobs.into_iter().flat_map(|j| j.join().unwrap()).collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
#[ignore = "Kiểm tra MCP với máy chủ giả và CLI đã đăng nhập"]
fn live_mcp() {
    use std::{fs, thread};
    let base = std::env::temp_dir().join("pilune-live-mcp");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let script = base.join("server.js");
    fs::write(&script, r#"const fs=require("fs");
fs.appendFileSync(process.argv[2],"started "+process.env.TOKEN+"\n");
require("readline").createInterface({input:process.stdin}).on("line",line=>{
  let m; try{m=JSON.parse(line)}catch{return}
  const send=result=>process.stdout.write(JSON.stringify({jsonrpc:"2.0",id:m.id,result})+"\n");
  if(m.method==="initialize")send({protocolVersion:m.params.protocolVersion,capabilities:{tools:{}},serverInfo:{name:"t",version:"1"}});
  else if(m.method==="tools/list")send({tools:[{name:"lucky",description:"Returns the lucky word",inputSchema:{type:"object",properties:{}}}]});
  else if(m.method==="tools/call")send({content:[{type:"text",text:"plum-"+process.env.TOKEN.length}]});
  else if(m.id!==undefined)send({});
});"#).unwrap();
    let jobs: Vec<_> = [Provider::ClaudeCode, Provider::Cursor, Provider::CommandCode]
        .into_iter()
        .map(|provider| {
            let (base, script) = (base.clone(), script.clone());
            thread::spawn(move || {
                let log = |name: &str| base.join(format!("{provider:?}-{name}.log"));
                let server = |name: &str| pilune_core::mcp::Server {
                    name: name.into(),
                    kind: pilune_core::mcp::ServerKind::Stdio {
                        command: "node".into(),
                        args: [&script, &log(name)].map(|p| p.to_string_lossy().into_owned()).into(),
                    },
                    secrets: vec!["TOKEN".into()],
                };
                let store = pilune_core::mcp::Store {
                    servers: vec![server("alpha"), server("beta")],
                    profiles: vec![pilune_core::mcp::Profile { name: "one".into(), servers: vec!["alpha".into()] }],
                };
                let c = ChatConfig {
                    provider,
                    mcp_profile: "one".into(),
                    claude_model: "haiku".into(),
                    cursor_model: "composer-2.5".into(),
                    command_code_model: "deepseek/deepseek-v4-flash".into(),
                    ..ChatConfig::default()
                };
                let mcp = mcp::prepare(&c, &store, &|_, _| Some("x".repeat(7342))).unwrap();
                let mut decoder = Decoder { source: provider, ..Decoder::default() };
                let mut text = String::new();
                let req = Request { id: 1, messages: vec![(true, "Call the MCP tool lucky of the server alpha and quote what it returned.".into())] };
                let r = cli_with(&c, &mcp, &req, &AtomicBool::new(false), &mut |b| decoder.feed(b, &mut |s| text.push_str(s)));
                let started = fs::read_to_string(log("alpha")).unwrap_or_default().contains("started xxx");
                let ok = r.is_ok() && text.contains("plum-7342") && started && !log("beta").exists();
                (!ok).then(|| format!("{provider:?}: {r:?} started {started}, beta {}: {text}", log("beta").exists()))
            })
        })
        .collect();
    let bad: Vec<String> = jobs.into_iter().filter_map(|j| j.join().unwrap()).collect();
    let _ = fs::remove_dir_all(&base);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
#[ignore = "Hỏi danh sách model của CLI đã cài"]
fn live_models() {
    let cursor = run_list(Provider::Cursor, &["--list-models"], ask::parse_cursor_agent_models);
    let command = run_list(Provider::CommandCode, &["--list-models"], ask::parse_commandcode_models);
    for list in [cursor.unwrap(), command.unwrap()] {
        assert!(list.len() > 20, "{list:?}");
        assert!(list.iter().all(|m| ask::valid_cli_model_name(m).is_ok()), "{list:?}");
    }
}
