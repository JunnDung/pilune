//! Every pipe test runs its own server in this process, never the real Discord. Requests to the site are answered here.
use super::*;
use std::io::{Read, Write};
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};
use windows::core::HSTRING;

const ID: &str = "123456789012345678";
const SOON: Duration = Duration::from_millis(500);
const LONG: Duration = Duration::from_secs(5);

fn frame(op: u32, body: &[u8]) -> Vec<u8> {
    [&op.to_le_bytes()[..], &(body.len() as u32).to_le_bytes(), body].concat()
}

/// The Discord end of one connection.
struct Peer(File);

impl Peer {
    fn new(path: &str) -> Self {
        // SAFETY: A new pipe instance whose only owner is the File.
        unsafe {
            let h = CreateNamedPipeW(&HSTRING::from(path), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_WAIT, 4, 65536, 65536, 0, None);
            assert!(!h.is_invalid());
            Self(File::from_raw_handle(h.0))
        }
    }

    fn accept(self) -> Self {
        // SAFETY: Blocks until a client opens the pipe. An error means one already has.
        let _ = unsafe { ConnectNamedPipe(HANDLE(self.0.as_raw_handle()), None) };
        self
    }

    fn read(&mut self) -> Option<(u32, Value)> {
        let mut head = [0; 8];
        self.0.read_exact(&mut head).ok()?;
        let mut body = vec![0; u32::from_le_bytes(head[4..].try_into().unwrap()) as usize];
        self.0.read_exact(&mut body).ok()?;
        Some((u32::from_le_bytes(head[..4].try_into().unwrap()), serde_json::from_slice(&body).unwrap()))
    }

    fn write(&mut self, v: Value) {
        self.0.write_all(&frame(1, v.to_string().as_bytes())).unwrap();
    }

    fn greet(&mut self) {
        let (op, hello) = self.read().unwrap();
        assert_eq!((op, &hello["v"], &hello["client_id"]), (0, &json!(1), &json!(ID)));
        self.write(json!({ "cmd": "DISPATCH", "evt": "READY", "data": { "user": { "username": "minh", "global_name": "Minh" } } }));
    }

    fn expect(&mut self, cmd: &str) -> Value {
        let v = self.read().expect(cmd).1;
        assert_eq!(v["cmd"], cmd);
        v
    }

    fn reply(&mut self, to: &Value, data: Value) {
        self.write(json!({ "cmd": to["cmd"], "nonce": to["nonce"], "evt": null, "data": data }));
    }

    fn refuse(&mut self, to: &Value, code: u32, message: &str) {
        self.write(json!({ "cmd": to["cmd"], "nonce": to["nonce"], "evt": "ERROR", "data": { "code": code, "message": message } }));
    }
}

type Store = Arc<Mutex<Option<String>>>;

fn setup(label: &str, http: Http) -> (Env, Store) {
    let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    let store = Store::default();
    let (r, w) = (store.clone(), store.clone());
    let env = Env {
        pipes: vec![crate::hooks::pipe::test_name(&format!("discord-{label}"))],
        exes: vec![exe],
        publisher: |_| true,
        read: Arc::new(move |_| r.lock().unwrap().clone()),
        write: Arc::new(move |_, value| {
            *w.lock().unwrap() = (!value.is_empty()).then(|| value.into());
            true
        }),
        http,
        retry: vec![Duration::from_millis(50)],
    };
    (env, store)
}

fn offline() -> Http {
    Arc::new(|_, _| Err(io::ErrorKind::NotConnected.into()))
}

fn answers(status: u16, body: Value, seen: Arc<Mutex<Vec<String>>>) -> Http {
    Arc::new(move |url, form| {
        assert_eq!(url, TOKEN_URL);
        seen.lock().unwrap().push(form.unwrap().into());
        Ok((status, body.to_string().into_bytes()))
    })
}

fn token(expires_in: u64) -> Token {
    Token { access: "old-access".into(), refresh: "old-refresh".into(), expires_at: unix() + expires_in }
}

fn new_pair() -> Value {
    json!({ "access_token": "new-access", "refresh_token": "new-refresh", "expires_in": 604800 })
}

fn listen() -> (Emit, Receiver<Update>) {
    let (tx, rx) = mpsc::channel();
    let emit: Emit = Arc::new(move |e| {
        if let Msg::Discord(u) = e {
            let _ = tx.send(u);
        }
    });
    (emit, rx)
}

fn no_picture(_: &[u8], _: u32) -> Option<Pic> {
    None
}

fn until(rx: &Receiver<Update>, want: impl Fn(&Update) -> bool) -> Vec<Update> {
    let mut seen = vec![];
    while !seen.last().is_some_and(&want) {
        seen.push(rx.recv_timeout(LONG).unwrap_or_else(|_| panic!("only saw {seen:?}")));
    }
    seen
}

fn form_value(body: &str, key: &str) -> Option<String> {
    body.split('&').find_map(|p| p.strip_prefix(&format!("{key}=")).map(String::from))
}

// ---- Frames ----

#[test]
fn frames_come_out_of_any_split() {
    let mut f = Frames::default();
    for b in frame(1, b"{}") {
        assert_eq!(f.next().unwrap(), None);
        f.0.push(b);
    }
    assert_eq!(f.next().unwrap(), Some((1, b"{}".to_vec())));
    f.0.extend([frame(3, b"a"), frame(1, b""), frame(2, b"bc")].concat());
    let all: Vec<_> = std::iter::from_fn(|| f.next().unwrap()).collect();
    assert_eq!(all, [(3, b"a".to_vec()), (1, vec![]), (2, b"bc".to_vec())]);
    f.0.extend([1, 0, 0, 0, 1, 0, 16, 0]);
    assert!(f.next().is_err());
}

// ---- Session ----

struct Play {
    s: Session,
    now: Instant,
}

impl Play {
    fn new() -> Self {
        Self { s: Session::default(), now: Instant::now() }
    }

    fn event(&mut self, evt: &str, data: Value) -> Vec<Out> {
        self.s.on_message(self.now, &json!({ "cmd": "DISPATCH", "evt": evt, "data": data }))
    }

    fn reply(&mut self, to: &Value, data: Value) -> Vec<Out> {
        self.s.on_message(self.now, &json!({ "cmd": to["cmd"], "nonce": to["nonce"], "evt": null, "data": data }))
    }

    fn error(&mut self, to: &Value) -> Vec<Out> {
        self.s.on_message(self.now, &json!({ "nonce": to["nonce"], "evt": "ERROR", "data": { "code": 5000 } }))
    }

    /// In the channel `id` with these people, through the same messages as the real app.
    fn join(id: &str, people: &[(&str, &str)]) -> Self {
        let mut p = Self::new();
        let out = p.event("VOICE_CHANNEL_SELECT", json!({ "channel_id": id }));
        let get = sent(&out).pop().unwrap();
        p.reply(&get, channel(id, people));
        p
    }

    fn names(&self) -> Vec<&str> {
        self.s.people.iter().map(|p| p.name.as_str()).collect()
    }
}

fn state(id: &str, name: &str) -> Value {
    json!({ "user": { "id": id, "username": name, "avatar": "ab12" }, "voice_state": {}, "volume": 100, "mute": false })
}

fn channel(id: &str, people: &[(&str, &str)]) -> Value {
    json!({ "id": id, "name": "room", "voice_states": people.iter().map(|(i, n)| state(i, n)).collect::<Vec<_>>() })
}

fn sent(out: &[Out]) -> Vec<Value> {
    out.iter().filter_map(|o| if let Out::Send(v) = o { Some(v.clone()) } else { None }).collect()
}

fn names(out: &[Out]) -> Vec<String> {
    sent(out).iter().map(|v| format!("{} {}", v["cmd"].as_str().unwrap(), v["evt"].as_str().unwrap_or(""))).collect()
}

#[test]
fn signing_in_starts_the_whole_reading() {
    let mut p = Play::new();
    let Out::Send(auth) = p.s.sign_in(p.now, "t") else { panic!() };
    let out = p.reply(&auth, json!({ "user": { "id": "7", "username": "me" }, "scopes": SCOPES }));
    assert_eq!(out[0], Out::Emit(Update::Link(Link::Ready { id: "7".into(), account: "me".into() })));
    assert_eq!(names(&out), [
        "SUBSCRIBE VOICE_CHANNEL_SELECT", "SUBSCRIBE VOICE_SETTINGS_UPDATE", "GET_VOICE_SETTINGS ", "GET_SELECTED_VOICE_CHANNEL ",
    ]);
    // Already in a channel when Pilune starts: listen first, then read again so nobody is missed.
    let out = p.reply(&sent(&out)[3], channel("c", &[("1", "a")]));
    let asks = sent(&out);
    assert_eq!(asks.len(), 6);
    for (ask, evt) in asks.iter().zip(ROOM_EVENTS) {
        assert_eq!((&ask["cmd"], &ask["evt"], &ask["args"]), (&json!("SUBSCRIBE"), &json!(evt), &json!({ "channel_id": "c" })));
    }
    let out = p.reply(&asks[5], channel("c", &[("1", "a")]));
    assert!(matches!(&out[0], Out::Emit(Update::Room(Some(r))) if r.id == "c" && r.channel == "room" && r.people.len() == 1));
    assert_eq!(out[1], Out::Picture("1".into(), "https://cdn.discordapp.com/avatars/1/ab12.png?size=64".into()));
}

#[test]
fn a_read_only_grant_keeps_the_room_and_blocks_commands() {
    let mut p = Play::new();
    let Out::Send(auth) = p.s.sign_in(p.now, "t") else { panic!() };
    let out = p.reply(&auth, json!({ "user": {}, "scopes": ["rpc", "rpc.voice.read"] }));
    assert!(out.contains(&Out::Emit(Update::ReadOnly(true))));
    assert!(names(&out).contains(&"GET_SELECTED_VOICE_CHANNEL ".to_string()));
    assert!(p.s.command(p.now, Ask::Leave).is_empty());
}

#[test]
fn people_join_change_and_leave_in_place() {
    let mut p = Play::join("c", &[("1", "a"), ("2", "b")]);
    p.event("VOICE_STATE_CREATE", state("3", "c"));
    assert_eq!(p.names(), ["a", "b", "c"]);
    let mut muted = state("1", "a");
    muted["voice_state"] = json!({ "self_mute": true, "self_deaf": true });
    muted["mute"] = json!(true);
    muted["volume"] = json!(49.6);
    p.event("VOICE_STATE_UPDATE", muted);
    assert_eq!(p.names(), ["a", "b", "c"]);
    let one = &p.s.people[0];
    assert!(one.muted && one.deafened && one.muted_by_me && one.volume == 50);
    let out = p.event("VOICE_STATE_DELETE", state("2", "b"));
    assert_eq!(p.names(), ["a", "c"]);
    assert!(matches!(&out[..], [Out::Emit(Update::Room(Some(_)))]));
    assert_eq!(p.event("SPEAKING_START", json!({ "user_id": "3" })), [Out::Emit(Update::Speaking("3".into(), true))]);
    assert_eq!(p.event("SPEAKING_STOP", json!({ "user_id": "3" })), [Out::Emit(Update::Speaking("3".into(), false))]);
}

#[test]
fn late_events_of_the_old_channel_do_nothing() {
    let mut p = Play::join("old", &[("1", "a")]);
    let out = p.event("VOICE_CHANNEL_SELECT", json!({ "channel_id": "new" }));
    let asks = sent(&out);
    assert!(asks[..5].iter().all(|a| a["cmd"] == "UNSUBSCRIBE" && a["args"]["channel_id"] == "old"));
    assert!(asks[5..10].iter().all(|a| a["cmd"] == "SUBSCRIBE" && a["args"]["channel_id"] == "new"));
    assert!(out.contains(&Out::Emit(Update::Room(None))));
    assert_eq!(p.event("VOICE_STATE_CREATE", state("9", "late")), []);
    assert_eq!(p.event("SPEAKING_START", json!({ "user_id": "1" })), []);
    p.reply(&asks[10], channel("new", &[("5", "e")]));
    assert_eq!(p.names(), ["e"]);
}

#[test]
fn leaving_the_channel_empties_the_room() {
    let mut p = Play::join("c", &[("1", "a")]);
    let out = p.event("VOICE_CHANNEL_SELECT", json!({ "channel_id": null }));
    assert!(out.contains(&Out::Emit(Update::Room(None))));
    assert!(sent(&out).iter().all(|a| a["cmd"] == "UNSUBSCRIBE"));
}

#[test]
fn each_change_sends_only_its_own_field() {
    let person = |volume, mute| Ask::Person { id: "1".into(), volume, mute };
    for (ask, cmd, args) in [
        (Ask::Mute(true), "SET_VOICE_SETTINGS", json!({ "mute": true })),
        (Ask::Deafen(false), "SET_VOICE_SETTINGS", json!({ "deaf": false })),
        (Ask::Input(40), "SET_VOICE_SETTINGS", json!({ "input": { "volume": 40 } })),
        (Ask::Output(150), "SET_VOICE_SETTINGS", json!({ "output": { "volume": 150 } })),
        (person(Some(80), None), "SET_USER_VOICE_SETTINGS", json!({ "user_id": "1", "volume": 80 })),
        (person(None, Some(true)), "SET_USER_VOICE_SETTINGS", json!({ "user_id": "1", "mute": true })),
        (Ask::Leave, "SELECT_VOICE_CHANNEL", json!({ "channel_id": null, "force": true })),
    ] {
        let mut p = Play::new();
        let out = sent(&p.s.command(p.now, ask));
        assert_eq!(out.len(), 1);
        assert_eq!((&out[0]["cmd"], &out[0]["args"]), (&json!(cmd), &args));
    }
}

#[test]
fn a_dragged_slider_sends_ten_a_second_and_always_the_last_value() {
    let mut p = Play::new();
    let mut values = vec![];
    for n in 0..=50 {
        values.extend(sent(&p.s.command(p.now, Ask::Input(n))));
        p.now += Duration::from_millis(10);
    }
    // Muting must not wait for a slider, nor drop its value.
    assert_eq!(sent(&p.s.command(p.now, Ask::Mute(true))).len(), 1);
    p.now = p.s.due().unwrap().max(p.now);
    values.extend(sent(&p.s.tick(p.now)));
    let values: Vec<_> = values.iter().map(|v| v["args"]["input"]["volume"].as_u64().unwrap()).collect();
    assert!(values.len() <= 7, "{values:?}");
    assert_eq!(values.last(), Some(&50));
    assert!(p.s.sliders.is_empty());
}

#[test]
fn a_refused_change_shows_the_real_value_again() {
    let mut p = Play::join("c", &[("1", "a")]);
    p.event("VOICE_SETTINGS_UPDATE", json!({ "mute": false, "input": { "volume": 74.99 }, "output": { "volume": 100.0 } }));
    let ask = sent(&p.s.command(p.now, Ask::Mute(true))).remove(0);
    let real = Voice { mute: false, deaf: false, input: 75, output: 100 };
    assert_eq!(p.error(&ask), [Out::Emit(Update::Failed(Fault::Other)), Out::Emit(Update::Voice(real))]);
    let ask = sent(&p.s.command(p.now, Ask::Person { id: "1".into(), volume: None, mute: Some(true) })).remove(0);
    assert!(matches!(&p.error(&ask)[1], Out::Emit(Update::Room(Some(r))) if !r.people[0].muted_by_me));
}

#[test]
fn a_missing_answer_ends_the_connection_or_undoes_the_change() {
    let mut p = Play::new();
    p.s.sign_in(p.now, "t");
    assert_eq!(p.s.due(), Some(p.now + REPLY_WAIT));
    assert_eq!(p.s.tick(p.now), []);
    assert_eq!(p.s.tick(p.now + REPLY_WAIT), [Out::Lost]);
    assert_eq!(p.s.due(), None, "nothing to wait for means no wake-ups");
    p.s.command(p.now, Ask::Mute(true));
    assert_eq!(p.s.tick(p.now + REPLY_WAIT), [Out::Emit(Update::Failed(Fault::Other))]);
}

#[test]
fn names_and_pictures_come_from_the_right_fields() {
    let mut v = json!({ "nick": "n", "user": { "id": "1", "global_name": "g", "username": "u" } });
    assert_eq!(person(&v).unwrap().name, "n");
    v["nick"] = Value::Null;
    assert_eq!(person(&v).unwrap().name, "g");
    v["user"]["global_name"] = Value::Null;
    assert_eq!(person(&v).unwrap().name, "u");
    assert_eq!(picture_url("4194304", None).unwrap(), "https://cdn.discordapp.com/embed/avatars/1.png");
    assert!(picture_url("1", Some("a_9f")).is_some());
    for (id, hash) in [("", None), ("+1", None), ("1/..", None), ("1", Some("")), ("1", Some("../x")), ("1", Some("a?b"))] {
        assert_eq!(picture_url(id, hash), None);
    }
}

// ---- Pipe ----

#[test]
fn another_program_behind_the_pipe_gets_nothing() {
    let (mut env, _store) = setup("foreign", offline());
    env.exes = vec!["Discord.exe".into()];
    let mut peer = Peer::new(&env.pipes[0]);
    let control = Control::new().unwrap();
    assert_eq!(greet(&env, ID, &control).err(), Some(End::Fault(Fault::NotRunning)));
    assert_eq!(peer.read(), None, "the client closed without writing a byte");
}

#[test]
fn a_split_greeting_and_a_ping_are_understood() {
    let (env, _store) = setup("split", offline());
    let peer = Peer::new(&env.pipes[0]);
    let server = thread::spawn(move || {
        let mut peer = peer.accept();
        peer.read().unwrap();
        peer.0.write_all(&frame(3, br#"{"p":1}"#)).unwrap();
        assert_eq!(peer.read().unwrap(), (4, json!({ "p": 1 })));
        let ready = frame(1, br#"{"cmd":"DISPATCH","evt":"READY"}"#);
        for part in ready.chunks(5) {
            peer.0.write_all(part).unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        peer.read()
    });
    let (mut pipe, _) = greet(&env, ID, &Control::new().unwrap()).unwrap();
    // Dropped with a read still running.
    assert_eq!(pipe.wait(&Signal::new().unwrap(), Some(Instant::now())).unwrap(), Woke::Time);
    drop(pipe);
    assert_eq!(server.join().unwrap(), None);
}

// ---- Whole client ----

#[test]
fn the_client_reads_the_room_obeys_and_stops_at_once() {
    let (env, _store) = setup("live", offline());
    assert!(save(&env, ID, &token(7 * DAY_SECS)));
    let peer = Peer::new(&env.pipes[0]);
    let server = thread::spawn(move || {
        let mut peer = peer.accept();
        peer.greet();
        let auth = peer.expect("AUTHENTICATE");
        assert_eq!(auth["args"]["access_token"], "old-access");
        peer.reply(&auth, json!({ "user": { "id": "1", "username": "me" }, "scopes": SCOPES }));
        for _ in 0..2 {
            peer.expect("SUBSCRIBE");
        }
        let settings = peer.expect("GET_VOICE_SETTINGS");
        peer.reply(&settings, json!({ "mute": false, "deaf": false, "input": { "volume": 60.0 }, "output": { "volume": 100.0 } }));
        let get = peer.expect("GET_SELECTED_VOICE_CHANNEL");
        peer.reply(&get, channel("c", &[("1", "me"), ("2", "b")]));
        for _ in 0..5 {
            peer.expect("SUBSCRIBE");
        }
        let get = peer.expect("GET_SELECTED_VOICE_CHANNEL");
        // An event between a request and its reply is not lost.
        peer.write(json!({ "cmd": "DISPATCH", "evt": "VOICE_SETTINGS_UPDATE", "data": { "deaf": true } }));
        peer.reply(&get, channel("c", &[("1", "me"), ("2", "b")]));
        peer.write(json!({ "cmd": "DISPATCH", "evt": "SPEAKING_START", "data": { "user_id": "2" } }));
        let set = peer.expect("SET_VOICE_SETTINGS");
        assert_eq!(set["args"], json!({ "mute": true }));
        peer.reply(&set, json!({ "mute": true }));
        assert_eq!(peer.read(), None);
    });
    let (emit, rx) = listen();
    let mut client = Discord::start(env, ID.into(), no_picture, emit).unwrap();
    let seen = until(&rx, |u| matches!(u, Update::Speaking(..)));
    assert!(seen.iter().any(|u| matches!(u, Update::Room(Some(r)) if r.people.len() == 2)));
    assert!(seen.iter().any(|u| matches!(u, Update::Voice(v) if v.deaf && v.input == 60)));
    assert_eq!(seen.last(), Some(&Update::Speaking("2".into(), true)));
    client.ask(Ask::Mute(true));
    until(&rx, |u| matches!(u, Update::Voice(v) if v.mute));
    let thread = client.thread.take().unwrap();
    let start = Instant::now();
    drop(client);
    thread.join().unwrap();
    assert!(start.elapsed() < SOON);
    server.join().unwrap();
    assert_eq!(rx.try_recv().ok(), None);
}

#[test]
fn without_a_sign_in_the_client_sleeps_until_told() {
    let (env, _store) = setup("asleep", offline());
    let (emit, rx) = listen();
    let _client = Discord::start(env.clone(), ID.into(), no_picture, emit).unwrap();
    until(&rx, |u| *u == Update::Link(Link::NeedsSignIn));
    assert!(rx.recv_timeout(SOON).is_err(), "no loop");
    let peer = Peer::new(&env.pipes[0]);
    assert!(save(&env, ID, &token(7 * DAY_SECS)));
    _client.ask(Ask::Retry);
    let mut peer = peer.accept();
    peer.greet();
    peer.expect("AUTHENTICATE");
}

#[test]
fn a_new_token_is_stored_before_it_is_used() {
    let seen = Arc::new(Mutex::new(vec![]));
    let (env, _store) = setup("renew", answers(200, new_pair(), seen.clone()));
    assert!(save(&env, ID, &token(3600)));
    let peer = Peer::new(&env.pipes[0]);
    let (emit, _rx) = listen();
    let _client = Discord::start(env.clone(), ID.into(), no_picture, emit).unwrap();
    let mut peer = peer.accept();
    peer.greet();
    assert_eq!(peer.expect("AUTHENTICATE")["args"]["access_token"], "new-access");
    assert_eq!(load(&env, ID).unwrap().refresh, "new-refresh");
    let body = seen.lock().unwrap().join("|");
    assert_eq!(form_value(&body, "refresh_token").as_deref(), Some("old-refresh"));
    assert!(!body.contains("client_secret"));
}

#[test]
fn an_ended_sign_in_is_deleted_and_asks_the_user_once() {
    let seen = Arc::new(Mutex::new(vec![]));
    let (env, _store) = setup("ended", answers(400, json!({ "error": "invalid_grant" }), seen.clone()));
    assert!(save(&env, ID, &token(7 * DAY_SECS)));
    let peer = Peer::new(&env.pipes[0]);
    let (emit, rx) = listen();
    let _client = Discord::start(env.clone(), ID.into(), no_picture, emit).unwrap();
    let mut peer = peer.accept();
    peer.greet();
    let auth = peer.expect("AUTHENTICATE");
    peer.refuse(&auth, 4009, "Invalid access token");
    until(&rx, |u| *u == Update::Link(Link::NeedsSignIn));
    assert!(rx.recv_timeout(SOON).is_err(), "asked once, no loop");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(load(&env, ID), None);
}

#[test]
fn without_network_the_token_is_kept_and_tried_again() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let http: Http = Arc::new(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Err(io::ErrorKind::NotConnected.into())
    });
    let (env, _store) = setup("offline", http);
    let old = Token { expires_at: 1, ..token(0) };
    assert!(save(&env, ID, &old));
    let (first, second) = (Peer::new(&env.pipes[0]), Peer::new(&env.pipes[0]));
    let (emit, rx) = listen();
    let _client = Discord::start(env.clone(), ID.into(), no_picture, emit).unwrap();
    // Either instance may be the one that answers first.
    let a = thread::spawn(move || first.accept().greet());
    let b = thread::spawn(move || second.accept().greet());
    until(&rx, |u| *u == Update::Link(Link::WaitingForDiscord));
    a.join().unwrap();
    b.join().unwrap();
    assert_eq!(load(&env, ID), Some(old));
    assert!(calls.load(Ordering::SeqCst) >= 1);
}

// ---- Sign-in ----

fn sign_in(label: &str, http: Http, serve: impl FnOnce(Peer) + Send + 'static) -> (Result<String, Fault>, Env, Store) {
    let (env, store) = setup(label, http);
    let peer = Peer::new(&env.pipes[0]);
    let server = thread::spawn(move || serve(peer.accept()));
    let (emit, rx) = listen();
    let _attempt = SignIn::start(env.clone(), 3, ID.into(), false, emit).unwrap();
    let last = until(&rx, |u| matches!(u, Update::SignedIn(..))).pop();
    let Some(Update::SignedIn(3, result)) = last else { panic!() };
    server.join().unwrap();
    (result, env, store)
}

#[test]
fn a_first_sign_in_stores_the_token() {
    let seen = Arc::new(Mutex::new(vec![]));
    let challenge = Arc::new(Mutex::new(String::new()));
    let sent = challenge.clone();
    let (result, env, _store) = sign_in("agree", answers(200, new_pair(), seen.clone()), move |mut peer| {
        peer.greet();
        let ask = peer.expect("AUTHORIZE");
        assert_eq!(ask["args"]["scopes"], json!(&SCOPES[..3]));
        assert_eq!(ask["args"]["code_challenge_method"], "S256");
        *sent.lock().unwrap() = ask["args"]["code_challenge"].as_str().unwrap().into();
        peer.reply(&ask, json!({ "code": "the-code" }));
        let auth = peer.expect("AUTHENTICATE");
        assert_eq!(auth["args"]["access_token"], "new-access");
        peer.reply(&auth, json!({ "user": { "username": "me" } }));
    });
    assert_eq!(result, Ok("me".into()));
    assert_eq!(load(&env, ID).unwrap().access, "new-access");
    let body = seen.lock().unwrap().join("|");
    let verifier = form_value(&body, "code_verifier").unwrap();
    assert_eq!(base64url_encode(&sha256(verifier.as_bytes()).unwrap()), *challenge.lock().unwrap());
    assert_eq!(form_value(&body, "code").as_deref(), Some("the-code"));
    assert_eq!(form_value(&body, "redirect_uri").as_deref(), Some("http%3A%2F%2F127.0.0.1"));
    assert!(!body.contains("client_secret"));
}

#[test]
fn each_failed_sign_in_names_its_reason_and_stores_nothing() {
    let refuse = |code: u32, text: &'static str| {
        move |mut peer: Peer| {
            peer.greet();
            let ask = peer.expect("AUTHORIZE");
            peer.refuse(&ask, code, text);
        }
    };
    let (result, env, store) = sign_in("denied", offline(), refuse(5000, "OAuth2 Error: access_denied: The resource owner denied"));
    assert_eq!((result, load(&env, ID)), (Err(Fault::Refused), None));
    drop(store);
    let (result, _, store) = sign_in("redirect", offline(), refuse(5000, "OAuth2 Error: invalid_request: Missing \"redirect_uri\""));
    assert_eq!(result, Err(Fault::AppSetup));
    drop(store);
    // What an account gets that is neither the owner of the app nor a tester.
    for (code, text, fault) in [
        (5000, "OAuth2 Error", Fault::NoAccess),
        (4006, "Not authenticated or invalid scope", Fault::NoAccess),
        (5012, "Unauthorized", Fault::NoAccess),
        (5011, "Rate limited", Fault::TooMany),
        (1001, "Service unavailable", Fault::Code(1001)),
    ] {
        let (result, _, store) = sign_in(&format!("refused-{code}"), offline(), refuse(code, text));
        assert_eq!(result, Err(fault), "{code}");
        drop(store);
    }
    let hang_up = |frame: Vec<u8>| {
        move |mut peer: Peer| {
            peer.read().unwrap();
            peer.0.write_all(&frame).unwrap();
        }
    };
    for (code, fault) in [(4000, Fault::BadClientId), (4002, Fault::TooMany), (4003, Fault::Code(4003))] {
        let said = json!({ "code": code, "message": "" }).to_string();
        let (result, _, store) = sign_in(&format!("closed-{code}"), offline(), hang_up(frame(2, said.as_bytes())));
        assert_eq!(result, Err(fault), "{code}");
        drop(store);
    }
    let (result, _, store) = sign_in("gone", offline(), |mut peer| {
        peer.greet();
        peer.expect("AUTHORIZE");
    });
    assert_eq!(result, Err(Fault::Closed));
    drop(store);
    let agree = |mut peer: Peer| {
        peer.greet();
        let ask = peer.expect("AUTHORIZE");
        peer.reply(&ask, json!({ "code": "x" }));
    };
    let private = answers(401, json!({ "error": "invalid_client" }), Arc::default());
    let (result, env, store) = sign_in("private", private, agree);
    assert_eq!((result, load(&env, ID)), (Err(Fault::AppSetup), None));
    drop(store);
    let (result, ..) = sign_in("no-net", offline(), agree);
    assert_eq!(result, Err(Fault::Offline));
}

#[test]
fn the_sign_in_says_which_account_discord_is_open_with() {
    let (env, _store) = setup("who", offline());
    let peer = Peer::new(&env.pipes[0]);
    let (emit, rx) = listen();
    let _attempt = SignIn::start(env, 7, ID.into(), false, emit).unwrap();
    let mut peer = peer.accept();
    peer.greet();
    assert_eq!(rx.recv_timeout(LONG), Ok(Update::Greeted(7, "Minh".into())), "before anyone pressed Authorize");
}

#[test]
fn a_cancelled_sign_in_ends_at_once_and_says_nothing_more() {
    let (env, _store) = setup("cancel", offline());
    let peer = Peer::new(&env.pipes[0]);
    let (emit, rx) = listen();
    let mut attempt = SignIn::start(env.clone(), 1, ID.into(), false, emit).unwrap();
    let mut peer = peer.accept();
    peer.greet();
    peer.expect("AUTHORIZE");
    assert!(matches!(rx.try_recv(), Ok(Update::Greeted(..))));
    let thread = attempt.thread.take().unwrap();
    let start = Instant::now();
    drop(attempt);
    thread.join().unwrap();
    assert!(start.elapsed() < SOON);
    assert!(rx.try_recv().is_err());
    assert_eq!(load(&env, ID), None);
}

#[test]
fn forgetting_deletes_first_and_then_tells_discord() {
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    let http: Http = Arc::new(move |url, form| {
        log.lock().unwrap().push(format!("{url} {}", form.unwrap()));
        Ok((204, vec![]))
    });
    let (env, _store) = setup("forget", http);
    assert!(save(&env, ID, &token(100)));
    assert_eq!(forget(&env, ID), Ok(true));
    assert_eq!(load(&env, ID), None);
    let seen = seen.lock().unwrap();
    assert!(seen.len() == 1 && seen[0].starts_with(REVOKE_URL) && seen[0].contains("token=old-refresh"));
}

#[test]
fn a_token_never_shows_in_debug_text() {
    let text = format!("{:?}", token(1));
    assert!(!text.contains("old-"), "{text}");
}

#[test]
fn failed_leave_and_subscription_require_resync() {
    let mut p = Play::new();
    let leave = sent(&p.s.command(p.now, Ask::Leave)).remove(0);
    let out = p.error(&leave);
    assert!(out.contains(&Out::Emit(Update::Failed(Fault::Leave))));
    assert_eq!(names(&out), ["GET_SELECTED_VOICE_CHANNEL "]);
    let sub = sent(&p.s.room_events(p.now, "SUBSCRIBE", "x")).remove(0);
    assert_eq!(p.error(&sub), [Out::Emit(Update::Failed(Fault::Subscribe)), Out::Lost]);
}

#[test]
fn failed_rotation_and_local_only_disconnect_are_reported() {
    let (mut env, _store) = setup("storage", answers(200, new_pair(), Default::default()));
    let old = token(30);
    assert!(save(&env, ID, &old));
    env.write = Arc::new(|_, _| false);
    assert_eq!(refresh(&env, ID, &old), Err(TokenFault::Storage));
    assert_eq!(forget(&env, ID), Err(Fault::Storage));
    let (env, _store) = setup("offline", offline());
    assert!(save(&env, ID, &old));
    assert_eq!(forget(&env, ID), Ok(false));
    assert!(load(&env, ID).is_none());
}

#[test]
fn same_name_without_trusted_publisher_is_rejected() {
    let (mut env, _store) = setup("publisher", offline());
    env.publisher = |_| false;
    let mut peer = Peer::new(&env.pipes[0]);
    assert!(Pipe::first(&env).is_none());
    assert_eq!(peer.read(), None);
}
