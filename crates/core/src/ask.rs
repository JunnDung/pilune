use crate::{config::ChatConfig, msg::Effect};
use serde_json::json;
use std::sync::Arc;

pub const CLAUDE_CODE_MODELS: &[&str] = &["fable", "opus", "sonnet", "haiku"];

const CURSOR_PERM: &[&str] = &["Read(**)", "Write(**)", "Shell(*)", "WebFetch(*)", "Mcp(*:*)"];
const CC_PERM: &[&str] = &["Read", "Edit", "Write", "Shell", "WebFetch", "WebSearch", "mcp__*"];

fn perm_json(allow: Vec<String>, deny: Vec<String>) -> String {
    serde_json::to_string(&json!({"permissions":{"allow":allow,"deny":deny}})).unwrap()
}

fn cursor_allows_token(c: &ChatConfig, token: &str) -> bool {
    match token {
        "Read(**)" => c.allows("read"),
        "Write(**)" => c.allows("edit"),
        "Shell(*)" => c.allows("run"),
        "WebFetch(*)" => c.allows("web"),
        "Mcp(*:*)" => false,
        _ => false,
    }
}

/// Chỉ các máy chủ trong `mcp` được gọi. Cursor từ chối mọi máy chủ không có trong `allow`,
/// còn `Mcp(*:*)` trong `deny` sẽ chặn cả máy chủ được phép.
pub fn cursor_rules(c: &ChatConfig, mcp: &[String]) -> String {
    let (mut allow, mut deny): (Vec<String>, Vec<String>) =
        CURSOR_PERM.iter().map(|t| t.to_string()).partition(|t| cursor_allows_token(c, t));
    if !mcp.is_empty() {
        deny.retain(|t| t != "Mcp(*:*)");
        allow.extend(mcp.iter().map(|name| format!("Mcp({name}:*)")));
    }
    perm_json(allow, deny)
}

fn command_code_allows_token(c: &ChatConfig, token: &str) -> bool {
    match token {
        "Read" => c.allows("read"),
        "Edit" | "Write" => c.allows("edit"),
        "Shell" => c.allows("run"),
        "WebFetch" | "WebSearch" => c.allows("web"),
        _ => false,
    }
}

/// `hidden`: máy chủ riêng của người dùng, không nằm trong `mcp`.
pub fn command_code_rules(c: &ChatConfig, mcp: &[String], hidden: &[String]) -> String {
    let (mut allow, mut deny): (Vec<String>, Vec<String>) =
        CC_PERM.iter().map(|t| t.to_string()).partition(|t| command_code_allows_token(c, t));
    if !mcp.is_empty() {
        deny.retain(|t| t != "mcp__*");
        allow.extend(mcp.iter().map(|name| format!("mcp__{name}__*")));
        deny.extend(hidden.iter().map(|name| format!("mcp__{name}__*")));
    }
    perm_json(allow, deny)
}

/// Đường dẫn đi vào quy tắc của Claude Code và dòng lệnh của file .cmd, nên cấm mọi ký tự có nghĩa riêng ở đó.
pub fn valid_folder(s: &str) -> Result<(), &'static str> {
    let b = s.as_bytes();
    let absolute = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if s.is_empty()
        || absolute
            && !s.chars().any(|c| c.is_control() || "(),*?\"%^&|<>![]".contains(c))
            && !s.split(['\\', '/']).any(|p| p == "..")
    {
        Ok(())
    } else {
        Err(crate::t!("Thư mục không hợp lệ.", "Folder is not valid."))
    }
}

/// `folder` đã qua `valid_folder` và không trống.
fn claude_path_rule(folder: &str, kind: &str) -> String {
    let drive = folder[..1].to_ascii_lowercase();
    let rest = folder[2..].replace('\\', "/");
    format!("{kind}(//{drive}{}/**)", rest.trim_end_matches('/'))
}

fn push_tool_pair(args: &mut Vec<String>, name: &str) {
    args.push("--allowedTools".into());
    args.push(name.into());
}

pub fn claude_args(c: &ChatConfig, mcp: &[String]) -> Vec<String> {
    if !c.tools_enabled() {
        return Vec::new();
    }
    let folder = c.folder.trim();
    // Thư mục sai thì không cho gì, không được hiểu thành "mọi nơi".
    if valid_folder(folder).is_err() {
        return vec!["--tools".into(), String::new()];
    }
    let mut tools = Vec::new();
    if c.allows("read") {
        tools.extend(["Read", "Grep", "Glob"]);
    }
    if c.allows("edit") {
        tools.extend(["Edit", "Write"]);
    }
    if c.allows("web") {
        tools.extend(["WebFetch", "WebSearch"]);
    }
    if c.allows("run") {
        tools.push("Bash");
    }
    let mut args = vec![
        "--permission-mode".into(),
        "dontAsk".into(),
        "--tools".into(),
        tools.join(","),
    ];
    if !folder.is_empty() {
        if c.allows("read") {
            push_tool_pair(&mut args, &claude_path_rule(folder, "Read"));
        }
        if c.allows("edit") {
            push_tool_pair(&mut args, &claude_path_rule(folder, "Edit"));
        }
    } else {
        if c.allows("read") {
            for name in ["Read", "Grep", "Glob"] {
                push_tool_pair(&mut args, name);
            }
        }
        if c.allows("edit") {
            for name in ["Edit", "Write"] {
                push_tool_pair(&mut args, name);
            }
        }
    }
    if c.allows("web") {
        for name in ["WebFetch", "WebSearch"] {
            push_tool_pair(&mut args, name);
        }
    }
    if c.allows("run") {
        push_tool_pair(&mut args, "Bash");
    }
    for name in mcp {
        push_tool_pair(&mut args, &format!("mcp__{name}"));
    }
    args
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Checking,
    Missing,
    NeedsNode,
    SignedOut,
    Installing,
    SigningIn,
    Ready,
    Failed(&'static str),
}

/// `cursor-agent status` may prefix the line with a check mark; never log this output.
pub fn cursor_signed_in(output: &str) -> bool {
    output.lines().any(|line| {
        let t = line.trim();
        t.contains("Logged in as") && !t.contains("Not logged in")
    })
}

pub fn node_major(version: &str) -> Option<u32> {
    let rest = version.strip_prefix('v').or_else(|| version.strip_prefix('V'))?;
    let major = rest.split('.').next()?;
    major.parse().ok()
}

pub fn valid_cli_model_name(name: &str) -> Result<(), &'static str> {
    let name = name.trim();
    let plain = name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'.' | b'/' | b'_' | b':' | b'@' | b'[' | b']' | b'=' | b',' | b'-')
    });
    if name.is_empty() || name.starts_with('-') || name.len() > 100 || !plain {
        return Err(crate::t!("Tên model không hợp lệ.", "The model name is not valid."));
    }
    Ok(())
}

fn strip_zero_width(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect()
}

pub fn parse_cursor_agent_models(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = strip_zero_width(line.trim());
        if line.eq_ignore_ascii_case("available models") || !line.contains(" - ") {
            continue;
        }
        let id = line.split(" - ").next().unwrap_or("").trim();
        if !id.is_empty() {
            out.push(id.into());
        }
    }
    out
}

pub fn parse_commandcode_models(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.ends_with(':') {
            continue;
        }
        let word = trimmed.split_whitespace().next().unwrap_or("");
        if !word.contains('/') {
            continue;
        }
        let rest = trimmed.strip_prefix(word).unwrap_or("");
        if rest.len() - rest.trim_start().len() < 2 {
            continue;
        }
        out.push(word.into());
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Draft(String),
    Send,
    Stop,
    New,
    Link(String),
    Copy(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub messages: Vec<(bool, String)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub error: Option<&'static str>,
}
#[derive(Default)]
pub struct Chat {
    pub draft: String,
    pub refill: u32,
    pub busy: bool,
    pub error: Option<&'static str>,
    pub blocks: Vec<Arc<Block>>,
    id: u64,
    history: Vec<(bool, String)>,
    tail: String,
    stable: usize,
}
impl Chat {
    pub fn reset(&mut self, fx: &mut Vec<Effect>) {
        self.act(Do::Stop, fx);
        *self = Self {
            id: self.id,
            refill: self.refill.wrapping_add(1),
            ..Self::default()
        };
    }
    pub fn act(&mut self, a: Do, fx: &mut Vec<Effect>) {
        match a {
            Do::Draft(s) => self.draft = s,
            Do::New => self.reset(fx),
            Do::Stop if self.busy => {
                self.busy = false;
                fx.push(Effect::Chat(None));
            }
            Do::Send if !self.busy && !self.draft.trim().is_empty() => {
                let q = self.draft.trim().to_owned();
                if q.len() > 16384 {
                    self.error = Some(crate::t!("Câu hỏi quá dài, bạn hãy rút gọn lại.", "Please shorten your question"));
                    return;
                }
                self.draft.clear();
                self.refill = self.refill.wrapping_add(1);
                self.error = None;
                self.busy = true;
                self.id += 1;
                self.blocks.push(Arc::new(Block::Question(q.clone())));
                self.stable = self.blocks.len();
                self.tail.clear();
                if self.history.last().is_some_and(|(_, s)| s.is_empty()) {
                    self.history.pop();
                    self.history.pop();
                }
                self.history.push((true, q));
                fx.push(Effect::Chat(Some(Request {
                    id: self.id,
                    messages: self.history.clone(),
                })));
                self.history.push((false, String::new()));
            }
            Do::Link(s) if url(&s) => fx.push(Effect::OpenUrl(s)),
            Do::Copy(s) => fx.push(Effect::Copy(s)),
            _ => {}
        }
    }
    pub fn update(&mut self, u: Update) {
        if !self.busy || self.id != u.id {
            return;
        }
        if let Some((_, s)) = self.history.last_mut() {
            s.push_str(&u.text);
        }
        if !u.text.is_empty() {
            self.tail.push_str(&u.text);
            self.blocks.truncate(self.stable);
            let mut rest = self.tail.as_str();
            while !rest.is_empty() {
                let (b, next, closed) = block(rest);
                if let Some(b) = b {
                    self.blocks.push(Arc::new(b))
                }
                if !closed {
                    break;
                }
                rest = next;
                self.stable = self.blocks.len();
            }
            self.tail.drain(..self.tail.len() - rest.len());
        }
        self.error = u.error;
        self.busy = !u.done;
    }
}

#[derive(Debug)]
pub enum Block {
    Question(String),
    Code(String),
    Table(Vec<String>),
    Line(bool, Vec<Span>),
    Formula(String),
}
#[derive(Debug)]
pub enum Span {
    Plain(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link(String, String),
    Math(String),
}
fn url(s: &str) -> bool {
    ["https://", "http://"].iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|t| !t.starts_with('/') && !t.is_empty())
    }) && !s
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
}
fn block(s: &str) -> (Option<Block>, &str, bool) {
    let (line, next, closed) = s
        .split_once('\n')
        .map_or((s, "", false), |(l, n)| (l, n, true));
    let t = line.trim();
    if t.is_empty() {
        return (None, next, closed);
    }
    if t.starts_with("```") || t.starts_with("~~~") {
        let fence = &t[..3];
        if let Some((body, end)) = next
            .strip_prefix(fence)
            .map(|e| ("", e))
            .or_else(|| next.split_once(&format!("\n{fence}")))
        {
            return (Some(Block::Code(body.into())), end, true);
        }
        return (Some(Block::Code(next.into())), "", false);
    }
    for (l, r) in [("$$", "$$"), (r"\[", r"\]")] {
        if let Some(rest) = s.trim_start().strip_prefix(l) {
            if let Some((body, end)) = rest.split_once(r) {
                return (Some(Block::Formula(format!("{l}{body}{r}"))), end, true);
            }
            return (
                Some(Block::Line(false, vec![Span::Plain(s.into())])),
                "",
                false,
            );
        }
    }
    if t.contains('|') && t.trim_matches('|').contains('|') {
        let cells: Vec<_> = t
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_owned())
            .collect();
        if cells.len() <= 8 {
            let rule = cells
                .iter()
                .all(|c| c.contains("---") && c.trim_matches([':', '-']).is_empty());
            return ((!rule).then_some(Block::Table(cells)), next, closed);
        }
    }
    let head = t.trim_start_matches('#');
    let heading = head.len() < t.len() && head.starts_with(' ');
    let list = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "));
    let body = if heading {
        head.trim().into()
    } else if let Some(item) = list {
        format!("• {item}")
    } else {
        t.to_string()
    };
    (Some(Block::Line(heading, markdown(&body))), next, closed)
}
fn markdown(mut s: &str) -> Vec<Span> {
    let mut out = vec![];
    let mut plain = String::new();
    while !s.is_empty() {
        let mut matched = None;
        for (l, r, make) in [
            ("`", "`", Span::Code as fn(String) -> Span),
            ("**", "**", Span::Bold),
            ("__", "__", Span::Bold),
            ("*", "*", Span::Italic),
            ("_", "_", Span::Italic),
            ("$$", "$$", Span::Math),
            ("$", "$", Span::Math),
            (r"\(", r"\)", Span::Math),
            (r"\[", r"\]", Span::Math),
        ] {
            if let Some((v, end)) = s.strip_prefix(l).and_then(|a| a.split_once(r))
                && !v.is_empty()
            {
                matched = Some((
                    make(if matches!(l, "$" | "$$" | r"\(" | r"\[") {
                        format!("{l}{v}{r}")
                    } else {
                        v.into()
                    }),
                    end,
                ));
                break;
            }
        }
        if let Some((name, tail)) = s.strip_prefix('[').and_then(|x| x.split_once("]("))
            && let Some((href, end)) = tail.split_once(')')
            && url(href)
        {
            matched = Some((Span::Link(name.into(), href.into()), end))
        }
        if let Some((span, end)) = matched {
            if !plain.is_empty() {
                out.push(Span::Plain(std::mem::take(&mut plain)))
            }
            out.push(span);
            s = end;
        } else {
            let c = s.chars().next().unwrap();
            plain.push(c);
            s = &s[c.len_utf8()..];
        }
    }
    if !plain.is_empty() {
        out.push(Span::Plain(plain))
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::App, msg::*};

    fn cfg(words: &[&str]) -> ChatConfig {
        ChatConfig {
            allow: words.iter().map(|s| (*s).into()).collect(),
            ..ChatConfig::default()
        }
    }

    fn cfg_mcp(profile: &str) -> ChatConfig {
        ChatConfig { mcp_profile: profile.into(), ..ChatConfig::default() }
    }

    #[test]
    fn chat_permission_rules() {
        let none = r#"{"permissions":{"allow":[],"deny":["Read(**)","Write(**)","Shell(*)","WebFetch(*)","Mcp(*:*)"]}}"#;
        assert_eq!(cursor_rules(&cfg(&[]), &[]), none);
        assert_eq!(
            command_code_rules(&cfg(&[]), &[], &[]),
            r#"{"permissions":{"allow":[],"deny":["Read","Edit","Write","Shell","WebFetch","WebSearch","mcp__*"]}}"#
        );
        assert_eq!(
            cursor_rules(&cfg(&["read"]), &[]),
            r#"{"permissions":{"allow":["Read(**)"],"deny":["Write(**)","Shell(*)","WebFetch(*)","Mcp(*:*)"]}}"#
        );
        assert_eq!(
            command_code_rules(&cfg(&["read"]), &[], &[]),
            r#"{"permissions":{"allow":["Read"],"deny":["Edit","Write","Shell","WebFetch","WebSearch","mcp__*"]}}"#
        );
        assert_eq!(
            cursor_rules(&cfg(&["edit"]), &[]),
            r#"{"permissions":{"allow":["Read(**)","Write(**)"],"deny":["Shell(*)","WebFetch(*)","Mcp(*:*)"]}}"#
        );
        assert_eq!(
            cursor_rules(&cfg(&["run"]), &[]),
            r#"{"permissions":{"allow":["Shell(*)"],"deny":["Read(**)","Write(**)","WebFetch(*)","Mcp(*:*)"]}}"#
        );
        assert_eq!(
            cursor_rules(&cfg(&["web"]), &[]),
            r#"{"permissions":{"allow":["WebFetch(*)"],"deny":["Read(**)","Write(**)","Shell(*)","Mcp(*:*)"]}}"#
        );
        let all = r#"{"permissions":{"allow":["Read(**)","Write(**)","Shell(*)","WebFetch(*)"],"deny":["Mcp(*:*)"]}}"#;
        assert_eq!(cursor_rules(&cfg(&["read", "web", "edit", "run"]), &[]), all);
        assert_eq!(
            command_code_rules(&cfg(&["read", "web", "edit", "run"]), &[], &[]),
            r#"{"permissions":{"allow":["Read","Edit","Write","Shell","WebFetch","WebSearch"],"deny":["mcp__*"]}}"#
        );
        let mcp_c = cfg_mcp("p");
        assert_eq!(
            cursor_rules(&mcp_c, &[String::from("docs")]),
            r#"{"permissions":{"allow":["Mcp(docs:*)"],"deny":["Read(**)","Write(**)","Shell(*)","WebFetch(*)"]}}"#
        );
        assert_eq!(
            command_code_rules(&mcp_c, &[String::from("docs")], &[String::from("user")]),
            r#"{"permissions":{"allow":["mcp__docs__*"],"deny":["Read","Edit","Write","Shell","WebFetch","WebSearch","mcp__user__*"]}}"#
        );
        assert!(cfg(&["edit"]).allows("read"));
        assert!(!cfg(&["read"]).allows("edit"));
        assert!(cfg_mcp("p").tools_enabled() && !cfg_mcp(" ").tools_enabled());
        assert!(!cfg(&["mcp"]).allows("mcp"));
    }

    #[test]
    fn valid_folder_and_claude_args() {
        assert!(valid_folder("").is_ok());
        assert!(valid_folder(r"C:\work").is_ok());
        assert!(valid_folder(r"C:\work\sub").is_ok());
        for bad in ["work", "C:work", r"C:\a*b", r"C:\a(b)", r"C:\a[b]", r"C:\%TEMP%", r"C:\..\x", r"\\server\x", "C:\\x\0y", "é:\\x"] {
            assert!(valid_folder(bad).is_err(), "{bad}");
        }
        assert!(claude_args(&cfg(&[]), &[]).is_empty());
        let args = claude_args(&cfg(&["read"]), &[]);
        assert!(args.contains(&"--permission-mode".into()));
        assert!(args.contains(&"dontAsk".into()));
        assert!(args.contains(&"Read,Grep,Glob".into()));
        let mut foldered = cfg(&["read", "edit"]);
        foldered.folder = r"C:\repo".into();
        let scoped = claude_args(&foldered, &[]);
        assert!(scoped.contains(&"Read(//c/repo/**)".into()));
        assert!(scoped.contains(&"Edit(//c/repo/**)".into()));
        for name in ["Read", "Grep", "Glob", "Edit", "Write"] {
            assert!(!scoped.iter().any(|a| a == name), "{name}");
        }
        foldered.folder = r"D:\".into();
        assert!(claude_args(&foldered, &[]).contains(&"Read(//d/**)".into()));
        foldered.folder = r"C:\a*b".into();
        assert_eq!(claude_args(&foldered, &[]), ["--tools", ""]);
        let args = claude_args(&cfg_mcp("p"), &[String::from("docs")]);
        assert!(args.contains(&"--allowedTools".into()) && args.contains(&"mcp__docs".into()));
    }

    #[test]
    fn cursor_signed_in_status() {
        assert!(cursor_signed_in("Logged in as user@example.com"));
        assert!(cursor_signed_in("  ✓ Logged in as user@example.com"));
        assert!(!cursor_signed_in("Not logged in"));
    }

    #[test]
    fn node_major_version() {
        assert_eq!(node_major("v22.3.0"), Some(22));
        assert_eq!(node_major("V21.0.0"), Some(21));
        assert_eq!(node_major("bad"), None);
    }

    #[test]
    fn cli_model_name_rules() {
        assert!(valid_cli_model_name("composer-2.5").is_ok());
        assert!(valid_cli_model_name("deepseek/deepseek-v4").is_ok());
        assert!(valid_cli_model_name("").is_err());
        assert!(valid_cli_model_name(" -x").is_err());
        assert!(valid_cli_model_name(&"a".repeat(101)).is_err());
        for bad in ["bad&name", "two words", "a%PATH%", "a\"b", "a^b", "a|b", "a>b"] {
            assert!(valid_cli_model_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parse_cli_model_lists() {
        let cursor = "Available models\ncomposer-2.5 - Composer 2.5 (current)\ngpt-4 - Other\n";
        assert_eq!(
            parse_cursor_agent_models(cursor),
            ["composer-2.5", "gpt-4"]
        );
        let cc = "Providers\n\ndeepseek/deepseek-v4-pro                hybrid-attention\nshort line\n";
        assert_eq!(parse_commandcode_models(cc), ["deepseek/deepseek-v4-pro"]);
    }

    #[test]
    fn off() {
        let mut app = App::new(Default::default(), Default::default());
        assert!(!app.config.chat.enabled);
        for a in [Action::Hot(Hot::Chat), Action::Chat(Do::Send)] {
            let fx = app.on(1, Msg::Do(0, a));
            assert!(app.open.is_none() && !fx.iter().any(|f| matches!(f, Effect::Chat(_))));
        }
    }
    #[test]
    fn conversation() {
        let mut app = App::new(Default::default(), Default::default());
        app.config.chat.enabled = true;
        app.config.pill.edge = crate::config::PillEdge::Bottom;
        app.config.pill.reserve_space = false;
        app.on(1, Msg::Do(0, Action::StartButton));
        app.on(2, Msg::Do(0, Action::StartType("đạo hàm".into())));
        let i = app.start.found.len() - 1;
        assert!(matches!(app.start.found[i], crate::search::Found::Chat(_)));
        app.on(3, Msg::Do(0, Action::StartRun(i)));
        assert!(matches!(app.open.as_ref().unwrap().place, Place::Chat));
        assert_eq!(app.chat.draft, "đạo hàm");
        app.on(65000, Msg::Event(Event::Wake));
        assert!(!app.pill_tucked(0));
        let mut fx = vec![];
        let c = &mut app.chat;
        c.act(Do::Send, &mut fx);
        let update = |text: &str| Update {
            id: 1,
            text: text.into(),
            done: false,
            error: None,
        };
        c.update(update("đầu\ncu"));
        let saved = c.blocks[1].clone();
        c.update(update("ối"));
        assert!(Arc::ptr_eq(&saved, &c.blocks[1]));
        c.act(Do::Stop, &mut fx);
        c.act(Do::Draft("tiếp".into()), &mut fx);
        c.act(Do::Send, &mut fx);
        c.update(update("cũ"));
        assert!(
            matches!(&fx[..],[Effect::Chat(Some(_)),Effect::Chat(None),Effect::Chat(Some(req))] if req.messages.len()==3 && req.messages[1].1=="đầu\ncuối")
        );
        assert_eq!(c.blocks.len(), 4);
        let fx = app.on(66000, Msg::Event(Event::Config(Box::default())));
        assert!(fx.contains(&Effect::Chat(None)));
        assert!(app.open.is_none() && app.chat.blocks.is_empty());
    }
    #[test]
    fn broken() {
        for raw in [
            "**chưa",
            "[x](file:///x)",
            "[x](javascript:alert)",
            "$ệ",
            "~~~",
            "[🐈](https://",
            "```rs\nạ",
        ] {
            assert!(!markdown(raw).is_empty());
        }
        assert!(!url("file:///C:/x") && url("https://example.org"));
    }
}
