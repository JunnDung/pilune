use super::*;
use std::{fs, thread};

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pilune-hook-{label}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

#[test]
fn round_trip() {
    let root = temp("round");
    let cases = [
        None,
        Some(""),
        Some("{}"),
        Some("{\r\n  \"hooks\": {},\r\n \"note\":\"ghi chú\"\r\n}"),
        Some(
            "{\r\n// ghi chú\r\n\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"other\",\"type\":\"command\"}]}],\"PermissionRequest\":[]}\r\n}",
        ),
    ];
    for (i, source) in cases.into_iter().enumerate() {
        let path = root.join(format!("{i}.json"));
        if let Some(s) = source {
            fs::write(&path, s).unwrap();
        }
        for exe in [
            r"C:\a b\pilune.exe",
            r"C:\a b\pilune.exe",
            r"C:\new\pilune.exe",
        ] {
            assert!(config::update_with(&path, "claude", exe, Some(true), false).unwrap());
            let s = fs::read_to_string(&path).unwrap();
            assert_eq!(s.matches("--hook").count(), EVENTS.len());
            assert!(s.contains(if exe.contains("new") { "new" } else { "a b" }));
        }
        assert!(!config::update(&path, "claude", "x", Some(false)).unwrap());
        assert!(fs::read_to_string(&path).ok().as_deref() == source);
        if source.is_some() {
            assert!(
                fs::read_to_string(path.with_extension("json.pilune-old"))
                    .ok()
                    .as_deref()
                    == source
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed() {
    let root = temp("bad");
    let path = root.join("hooks.json");
    fs::write(&path, "{").unwrap();
    assert!(config::update(&path, "codex", "x", Some(true)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    fs::remove_dir_all(root).unwrap();
}

fn sample(id: &str, event: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"session_id":id,"cwd":"C:/demo","hook_event_name":event,"prompt":"private"})).unwrap()
}

#[test]
fn payloads() {
    for tool in ["claude", "codex"] {
        for (event, state) in [
            ("UserPromptSubmit", AgentState::Running),
            ("PermissionRequest", AgentState::WaitingCommand),
            ("Stop", AgentState::Done),
        ] {
            let msg = message(tool, &sample("1", event)).unwrap();
            assert!(!String::from_utf8_lossy(&msg).contains("private"));
            let a = agent(&msg, 10).unwrap();
            assert_eq!(a.id, format!("{tool}:1"));
            assert_eq!(a.title, "demo");
            assert_eq!(a.state, state);
        }
    }
}

#[test]
fn two_clients() {
    const LIMIT: Duration = Duration::from_secs(2);
    let name = pipe::test_name("pair");
    let (tx, rx) = mpsc::channel();
    let (busy, retry) = mpsc::channel();
    let mut first = true;
    let _server = pipe::listen(&name, move |bytes| {
        // Giữ kết nối đầu đến khi bên kia thực sự phải thử mở lại pipe.
        if first {
            first = false;
            retry.recv_timeout(LIMIT).expect("client did not retry a busy pipe");
        }
        tx.send(agent(bytes, 1).unwrap().id).unwrap()
    })
    .unwrap();
    thread::scope(|s| {
        let (a, wait_a) = mpsc::channel();
        let (b, wait_b) = mpsc::channel();
        for (id, ready, peer) in [("a", a, wait_b), ("b", b, wait_a)] {
            let name = &name;
            let mut notify = Some(busy.clone());
            s.spawn(move || {
                let mut ready = Some(ready);
                let start = std::time::Instant::now();
                pipe::send_while(name, "codex", sample(id, "Stop").as_slice(), || {
                    // Cả hai đã qua WaitNamedPipe trước khi một bên mở kết nối.
                    if let Some(tx) = ready.take() {
                        tx.send(()).unwrap();
                        peer.recv_timeout(LIMIT).expect("peer did not reach open");
                    } else if let Some(tx) = notify.take() {
                        tx.send(()).unwrap();
                    }
                    start.elapsed() < LIMIT
                });
            });
        }
    });
    let mut ids = [0, 1].map(|_| rx.recv_timeout(LIMIT).unwrap());
    ids.sort();
    assert_eq!(ids, ["codex:a", "codex:b"]);
}

#[test]
fn absent() {
    // Đo hạn gửi cho recv_timeout, không tính thời gian luồng bị Windows tạm ngừng.
    let name = pipe::test_name("absent");
    let mut waited = false;
    let code = relay_wait("claude", move || Ok(name), |rx, limit| {
        waited = true;
        assert_eq!(limit, Duration::from_millis(85));
        rx.recv_timeout(Duration::from_secs(10)).expect("pipe vắng phải thoát ngay");
    });
    assert!(waited);
    assert_eq!(code, ExitCode::SUCCESS);
    struct NeverRead;
    impl std::io::Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("không được đợi stdin khi thiếu pipe");
        }
    }
    pipe::send(&pipe::test_name("absent"), "claude", NeverRead);
}

#[test]
fn expiry_and_duplicates() {
    let (tx, rx) = mpsc::channel();
    let emit: Emit = Arc::new(move |event| tx.send(event).unwrap());
    let mut st = State::default();
    st.publish(&emit, 0);
    assert!(matches!(rx.try_recv(), Ok(Event::Agents(None))));
    st.hooks.push(Hooked {
        tool: Tool::Claude,
        on: true,
    });
    let msg=message("claude",br#"{"hook_event_name":"SubagentStart","session_id":"parent","agent_id":"child","cwd":"C:/demo"}"#).unwrap();
    st.receive(agent(&msg, 1).unwrap(), &emit);
    assert!(
        matches!(rx.try_recv(),Ok(Event::Agents(Some(v))) if v[0].child && v[0].id=="claude:child")
    );
    st.receive(agent(&msg, 100).unwrap(), &emit);
    st.publish(&emit, 1899);
    assert!(rx.try_recv().is_err());
    st.publish(&emit, 1900);
    assert!(matches!(rx.try_recv(),Ok(Event::Agents(Some(v))) if v.is_empty()));
}

#[test]
fn codex_preserves_edits() {
    let root = temp("edits");
    let path = root.join("hooks.json");
    let s = r#"{"other":1,"hooks":{"Stop":[{"hooks":[{"type":"command","command":"\"other.exe\" --hook codex"}]}]}}"#;
    fs::write(&path, s).unwrap();
    assert!(config::update(&path, "codex", r"C:\old\pilune.exe", Some(true)).unwrap());
    let changed = fs::read_to_string(&path)
        .unwrap()
        .replace("other\":1", "other\":2");
    fs::write(&path, changed).unwrap();
    assert!(config::update(&path, "codex", r"C:\new\pilune.exe", None).unwrap());
    assert!(!fs::read_to_string(&path).unwrap().contains("old"));
    config::update(&path, "codex", "", Some(false)).unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        s.replace("other\":1", "other\":2")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn codex_shells() {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let root = temp("shells");
    let probe = root.join("probe.rs");
    fs::write(
        &probe,
        r#"
        #![windows_subsystem = "windows"]
        fn main() {
            assert!(std::env::args().skip(1).eq(["--hook", "codex"]));
            let event = std::io::read_to_string(std::io::stdin()).unwrap();
            assert!(event.contains("Việt"));
            println!("received");
            std::process::exit(if event.contains("fail") { 7 } else { 0 });
        }
    "#,
    )
    .unwrap();
    let exe = root.join("pilune.exe");
    // Cargo records the toolchain path even when CI runs the test without rustc on PATH.
    let rustc = Path::new(env!("CARGO")).with_file_name("rustc.exe");
    assert!(
        Command::new(if rustc.is_file() {
            &rustc
        } else {
            Path::new("rustc")
        })
            .arg(&probe)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let cfg = root.join("hooks.json");
    for dir in ["plain", "Việt Nam", "O'Brien & $test (1) %TEMP% ’ Việt"] {
        let folder = root.join(dir);
        fs::create_dir(&folder).unwrap();
        let target = folder.join("pilune.exe");
        fs::copy(&exe, &target).unwrap();
        config::update(&cfg, "codex", target.to_str().unwrap(), Some(true)).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&fs::read(&cfg).unwrap()).unwrap();
        let line = v["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        let mut ps = Command::new("powershell.exe");
        ps.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(format!(
            "{line}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
        ));
        let mut cmd = Command::new("cmd.exe");
        cmd.arg("/C").raw_arg(format!(r#""{line}""#));
        for (event, code) in [("ok", 0), ("fail", 7)] {
            let event = format!(r#"{{"status":"{event}","text":"Việt"}}"#);
            for shell in [&mut ps, &mut cmd] {
                let mut child = shell
                    .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(event.as_bytes())
                    .unwrap();
                let out = child.wait_with_output().unwrap();
                assert_eq!(out.status.code(), Some(code), "{shell:?}");
                assert!(
                    out.stderr.is_empty(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "received");
            }
        }
        assert!(config::update(&cfg, "codex", target.to_str().unwrap(), None).unwrap());
        config::update(&cfg, "codex", "", Some(false)).unwrap();
        assert!(!cfg.exists());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn codex_launcher_selection() {
    let root = temp("launcher");
    let cfg = root.join("hooks.json");
    for path in [r"C:\Việt\pilune.exe", r"C:\Việt Nam\pilune.exe"] {
        config::update(&cfg, "codex", path, Some(true)).unwrap();
        let contents = fs::read_to_string(&cfg).unwrap();
        assert!(contents.contains("cmd.exe /d /c "));
        config::update(&cfg, "codex", path, None).unwrap();
        assert_eq!(fs::read_to_string(&cfg).unwrap(), contents);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn codex_migrates_without_enabling_missing_events() {
    let root = temp("migration");
    let cfg = root.join("hooks.json");
    let legacy =
        r#"{"hooks":[{"type":"command","command":"\"C:\\old\\pilune.exe\" --hook codex"}]}"#;
    let other = legacy.replace("pilune.exe", "another.exe");
    let original = format!(r#"{{"hooks":{{"Stop":[{other},{legacy},{legacy}]}}}}"#);
    fs::write(&cfg, &original).unwrap();
    let exe = r"C:\old\pilune.exe";
    assert!(config::update(&cfg, "codex", exe, None).unwrap());
    let updated = fs::read_to_string(&cfg).unwrap();
    assert_ne!(updated, original);
    assert!(updated.contains(&other));
    assert_eq!(updated.matches("--hook").count(), 2);
    assert!(!updated.contains("PostToolUse"));
    config::update(&cfg, "codex", exe, None).unwrap();
    assert_eq!(fs::read_to_string(&cfg).unwrap(), updated);
    for _ in 0..2 {
        config::update(&cfg, "codex", exe, Some(true)).unwrap();
    }
    assert_eq!(
        fs::read_to_string(&cfg).unwrap().matches("--hook").count(),
        EVENTS.len() + 1
    );
    let mixed = fs::read_to_string(&cfg)
        .unwrap()
        .replace(&other, &format!("{other},{legacy}"));
    fs::write(&cfg, mixed).unwrap();
    config::update(&cfg, "codex", "", Some(false)).unwrap();
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        original.replace(&format!(",{legacy}"), "")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn claude_exec_form_requires_a_verified_supported_version() {
    assert!(needs_claude_shell(None));
    assert!(needs_claude_shell(Some((2, 1, 138))));
    assert!(!needs_claude_shell(Some((2, 1, 139))));
    assert!(!needs_claude_shell(Some((3, 0, 0))));
}

#[test]
fn claude_switches_between_shell_and_exec_forms() {
    let root = temp("claude-compat");
    let cfg = root.join("settings.json");
    for exe in [r"C:\Apps\pilune.exe", r"C:\O'Brien & $test\pilune.exe"] {
        for legacy in [false, true, true, false] {
            assert!(config::update_with(&cfg, "claude", exe, Some(true), legacy).unwrap());
            let v: serde_json::Value = serde_json::from_slice(&fs::read(&cfg).unwrap()).unwrap();
            for key in EVENTS {
                let entries = v["hooks"][key].as_array().unwrap();
                assert_eq!(entries.len(), 1);
                let h = &entries[0]["hooks"][0];
                if !legacy {
                    assert_eq!(h["args"], serde_json::json!(["--hook", "claude"]));
                    assert_eq!(h["command"], exe);
                } else if exe.contains(' ') {
                    assert!(h["command"].as_str().unwrap().contains(" -EncodedCommand "));
                } else {
                    assert_eq!(h["command"], "C:/Apps/pilune.exe --hook claude");
                }
            }
        }
    }
    config::update(&cfg, "claude", "", Some(false)).unwrap();
    assert!(!cfg.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn duplicate_registrations_are_removed_without_touching_neighbors() {
    let root = temp("duplicates");
    for (tool, command) in [
        ("claude", r#"{"hooks":[{"command":"C:\\old\\pilune.exe","args":["--hook","claude"],"type":"command"}]}"#),
        ("codex", r#"{"hooks":[{"command":"\"C:\\old\\pilune.exe\" --hook codex","type":"command"}]}"#),
    ] {
        let cfg = root.join(tool);
        let other = command.replace("pilune.exe", "other.exe");
        let original = format!(r#"{{"hooks":{{"Stop":[{command},{other},{command},{command}]}}}}"#);
        for refresh in [false, true] {
            fs::write(&cfg, &original).unwrap();
            if refresh {
                config::update(&cfg, tool, r"C:\new\pilune.exe", None).unwrap();
                let result: serde_json::Value = serde_json::from_slice(&fs::read(&cfg).unwrap()).unwrap();
                assert_eq!(result["hooks"]["Stop"].as_array().unwrap().len(), 2);
            }
            config::update(&cfg, tool, "", Some(false)).unwrap();
            assert_eq!(fs::read_to_string(&cfg).unwrap(), format!(r#"{{"hooks":{{"Stop":[{other}]}}}}"#));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn disabled_only_clears_hooks() {
    let (tx, rx) = mpsc::channel();
    let hooks = Hooks::start(
        &Worker::start(),
        false,
        Arc::new(move |event| tx.send(event).unwrap()),
    );
    assert!(matches!(rx.try_recv(), Ok(Event::Hooks(items)) if items.is_empty()));
    drop(hooks);
    assert!(rx.try_recv().is_err());
}
