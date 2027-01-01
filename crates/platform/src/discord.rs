//! Discord voice channel over the local pipe of the Discord app. One thread, and only while the feature is on.
//! Nothing here is logged: names, ids, codes and tokens stay in memory, the tokens also in Credential Manager.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pilune_core::data::Pic;
use pilune_core::discord::{Ask, Fault, Link, Person, Room, Update, Voice};
use pilune_core::msg::{Emit, Event as Msg};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows::Win32::Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OVERLAPPED, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::google::{base64url_encode, sha256};
use crate::http::{self, Redirects};
use crate::oauth::{form, random};
use crate::{procs, secrets};

const TOKEN_URL: &str = "https://discord.com/api/oauth2/token";
const REVOKE_URL: &str = "https://discord.com/api/oauth2/token/revoke";
/// Must be registered in the user's app on the Discord site. Nothing listens there.
const REDIRECT: &str = "http://127.0.0.1";
const SCOPES: [&str; 4] = ["identify", "rpc", "rpc.voice.read", WRITE_SCOPE];
const WRITE_SCOPE: &str = "rpc.voice.write";
const ROOM_EVENTS: [&str; 5] =
    ["VOICE_STATE_CREATE", "VOICE_STATE_UPDATE", "VOICE_STATE_DELETE", "SPEAKING_START", "SPEAKING_STOP"];

const MAX_FRAME: usize = 1024 * 1024;
const MAX_PICTURE: usize = 256 * 1024;
const MAX_PICTURES: usize = 50;
const PICTURE_PX: u32 = 64;
const REPLY_WAIT: Duration = Duration::from_secs(10);
/// Long enough to find the Discord window and read what it asks.
const AGREE_WAIT: Duration = Duration::from_secs(300);
const WRITE_WAIT: Duration = Duration::from_secs(5);
const SLIDER_GAP: Duration = Duration::from_millis(100);
const RETRY_SECS: [u64; 4] = [5, 10, 20, 30];
const DAY_SECS: u64 = 86_400;

/// Address and form body (`None` is GET) to status and body.
type Http = Arc<dyn Fn(&str, Option<&str>) -> io::Result<(u16, Vec<u8>)> + Send + Sync>;

type TokenReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
type TokenWriter = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// Everything outside this file that a test replaces.
#[derive(Clone)]
pub struct Env {
    pipes: Vec<String>,
    exes: Vec<String>,
    publisher: fn(&str) -> bool,
    read: TokenReader,
    write: TokenWriter,
    http: Http,
    retry: Vec<Duration>,
}

impl Env {
    pub fn real() -> Self {
        Self {
            pipes: (0..10).map(|n| format!(r"\\?\pipe\discord-ipc-{n}")).collect(),
            exes: ["Discord.exe", "DiscordPTB.exe", "DiscordCanary.exe", "DiscordDevelopment.exe"]
                .map(String::from)
                .into(),
            publisher: discord_publisher,
            read: Arc::new(|id| secrets::get(pilune_core::settings::DISCORD, id)),
            write: Arc::new(|id, value| secrets::set(pilune_core::settings::DISCORD, id, value).is_ok()),
            http: Arc::new(|url, body| {
                let r = match body {
                    Some(b) => http::send(
                        "POST",
                        url,
                        &[("Content-Type", "application/x-www-form-urlencoded")],
                        Some(b.as_bytes()),
                        64 * 1024,
                        Duration::from_secs(15),
                        Redirects::Never,
                    )?,
                    None => {
                        http::send("GET", url, &[], None, MAX_PICTURE, Duration::from_secs(15), Redirects::Never)?
                    }
                };
                Ok((r.status, r.body))
            }),
            retry: RETRY_SECS.map(Duration::from_secs).into(),
        }
    }
}

// ---- Tokens ----

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Token {
    access: String,
    refresh: String,
    /// Unix seconds.
    expires_at: u64,
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(hidden)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenFault {
    Storage,
    Offline,
    /// Discord no longer accepts this code or refresh token.
    Grant,
    /// The app on the Discord site is not set up as the guide says.
    Setup,
}

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn load(env: &Env, client_id: &str) -> Option<Token> {
    serde_json::from_str(&(env.read)(client_id)?).ok()
}

fn save(env: &Env, client_id: &str, token: &Token) -> bool {
    serde_json::to_string(token).is_ok_and(|raw| (env.write)(client_id, &raw))
}

fn ask_token(env: &Env, fields: &[(&str, &str)]) -> Result<Token, TokenFault> {
    let (status, body) = (env.http)(TOKEN_URL, Some(&form(fields))).map_err(|_| TokenFault::Offline)?;
    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(match v["error"].as_str() {
            _ if status == 429 || status >= 500 => TokenFault::Offline,
            Some("invalid_grant") => TokenFault::Grant,
            _ => TokenFault::Setup,
        });
    }
    let text = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(String::from);
    let (Some(access), Some(refresh)) = (text("access_token"), text("refresh_token")) else {
        return Err(TokenFault::Offline);
    };
    Ok(Token { access, refresh, expires_at: unix().saturating_add(v["expires_in"].as_u64().unwrap_or(0)) })
}

/// The old refresh token stops working once it is used, so the new pair is stored before anyone uses it.
fn refresh(env: &Env, client_id: &str, old: &Token) -> Result<Token, TokenFault> {
    let new = ask_token(
        env,
        &[("client_id", client_id), ("grant_type", "refresh_token"), ("refresh_token", &old.refresh)],
    );
    match &new {
        Ok(token) => {
            if !save(env, client_id, token) { return Err(TokenFault::Storage); }
        }
        Err(TokenFault::Grant) => {
            if !(env.write)(client_id, "") { return Err(TokenFault::Storage); }
        }
        // No network, or a wrong setting on the site: the token may still be good later.
        Err(_) => {}
    }
    new
}

/// Deletes the sign-in from this PC, then asks Discord to end it. Blocks on the network.
pub fn forget(env: &Env, client_id: &str) -> Result<bool, Fault> {
    let token = load(env, client_id);
    if !(env.write)(client_id, "") { return Err(Fault::Storage); }
    if let Some(t) = token {
        let fields = [("client_id", client_id), ("token", t.refresh.as_str()), ("token_type_hint", "refresh_token")];
        return Ok(matches!((env.http)(REVOKE_URL, Some(&form(&fields))), Ok((200..=299, _))));
    }
    Ok(false)
}

// ---- Frames ----

/// Discord writes a byte stream: a read may hold half a frame or several.
#[derive(Default)]
struct Frames(Vec<u8>);

impl Frames {
    fn next(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        let Some((head, rest)) = self.0.split_first_chunk::<8>() else { return Ok(None) };
        let [a, b, c, d, e, f, g, h] = *head;
        let (op, len) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]) as usize);
        if len > MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(body) = rest.get(..len).map(<[u8]>::to_vec) else { return Ok(None) };
        self.0.drain(..8 + len);
        Ok(Some((op, body)))
    }
}

// ---- Session: what to send and what the messages mean, without any input or output ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    SignIn,
    Channel,
    Settings,
    SetVoice,
    SetPerson,
    Subscribe,
    Leave,
}

#[derive(Clone, Debug, PartialEq)]
enum Out {
    Send(Value),
    Emit(Update),
    Picture(String, String),
    /// Discord does not accept the token.
    Refused,
    /// No answer to something the session cannot go on without.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slider {
    Input,
    Output,
    Person,
}

#[derive(Default)]
struct Session {
    read_only: bool,
    count: u64,
    waiting: HashMap<String, (Kind, Instant)>,
    channel: Option<String>,
    name: String,
    /// The list of this channel has arrived. Before that, events may still belong to the old one.
    listed: bool,
    people: Vec<Person>,
    voice: Option<Voice>,
    pictures: HashSet<(String, String)>,
    sliders: Vec<Ask>,
    sliders_at: Option<Instant>,
}

fn slider(ask: &Ask) -> Option<(Slider, &str)> {
    match ask {
        Ask::Input(_) => Some((Slider::Input, "")),
        Ask::Output(_) => Some((Slider::Output, "")),
        Ask::Person { id, volume: Some(_), mute: None } => Some((Slider::Person, id)),
        _ => None,
    }
}

/// Discord sends volumes as fractions such as 74.99.
fn level(v: &Value, max: f64) -> Option<u16> {
    v.as_f64().map(|n| n.clamp(0., max).round() as u16)
}

impl Session {
    fn send(&mut self, now: Instant, kind: Kind, cmd: &str, args: Value, evt: Option<&str>) -> Out {
        self.count += 1;
        let nonce = self.count.to_string();
        let mut frame = json!({ "cmd": cmd, "args": args, "nonce": nonce });
        if let Some(evt) = evt {
            frame["evt"] = evt.into();
        }
        self.waiting.insert(nonce, (kind, now));
        Out::Send(frame)
    }

    fn sign_in(&mut self, now: Instant, access: &str) -> Out {
        self.send(now, Kind::SignIn, "AUTHENTICATE", json!({ "access_token": access }), None)
    }

    fn read_channel(&mut self, now: Instant) -> Out {
        self.send(now, Kind::Channel, "GET_SELECTED_VOICE_CHANNEL", json!({}), None)
    }

    fn room_events(&mut self, now: Instant, cmd: &str, channel: &str) -> Vec<Out> {
        ROOM_EVENTS.map(|evt| self.send(now, Kind::Subscribe, cmd, json!({ "channel_id": channel }), Some(evt))).into()
    }

    /// Forgets the old channel, then listens to the new one before reading who is in it, so nobody is missed.
    fn move_to(&mut self, now: Instant, channel: Option<&str>) -> Vec<Out> {
        let mut out = vec![];
        if let Some(old) = self.channel.take() {
            out.extend(self.room_events(now, "UNSUBSCRIBE", &old));
        }
        self.listed = false;
        self.people.clear();
        self.pictures.clear();
        self.sliders.retain(|a| !matches!(a, Ask::Person { .. }));
        out.push(Out::Emit(Update::Room(None)));
        if let Some(new) = channel {
            self.channel = Some(new.into());
            out.extend(self.room_events(now, "SUBSCRIBE", new));
            out.push(self.read_channel(now));
        }
        out
    }

    fn room(&self) -> Out {
        Out::Emit(Update::Room(self.channel.as_ref().map(|id| Room {
            id: id.clone(),
            channel: self.name.clone(),
            people: self.people.clone(),
        })))
    }

    fn on_channel(&mut self, now: Instant, data: &Value) -> Vec<Out> {
        let id = data["id"].as_str();
        if id != self.channel.as_deref() {
            return self.move_to(now, id);
        }
        if id.is_none() {
            return vec![Out::Emit(Update::Room(None))];
        }
        self.listed = true;
        self.name = data["name"].as_str().unwrap_or_default().into();
        let states = data["voice_states"].as_array().map_or(&[][..], Vec::as_slice);
        self.people = states.iter().filter_map(person).collect();
        let mut out = vec![self.room()];
        out.extend(states.iter().filter_map(|s| self.picture(s)));
        out
    }

    fn picture(&mut self, state: &Value) -> Option<Out> {
        let user = &state["user"];
        let id = user["id"].as_str()?;
        let url = picture_url(id, user["avatar"].as_str())?;
        let key = (id.to_string(), url);
        (self.pictures.len() < MAX_PICTURES && self.pictures.insert(key.clone())).then_some(Out::Picture(key.0, key.1))
    }

    fn on_event(&mut self, now: Instant, evt: &str, data: &Value) -> Vec<Out> {
        match evt {
            "VOICE_CHANNEL_SELECT" => {
                let id = data["channel_id"].as_str();
                if id == self.channel.as_deref() { vec![] } else { self.move_to(now, id) }
            }
            "VOICE_SETTINGS_UPDATE" => self.on_settings(data),
            _ if !self.listed => vec![],
            "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE" => {
                let Some(new) = person(data) else { return vec![] };
                match self.people.iter_mut().find(|p| p.id == new.id) {
                    Some(p) => *p = new,
                    None => self.people.push(new),
                }
                let mut out = vec![self.room()];
                out.extend(self.picture(data));
                out
            }
            "VOICE_STATE_DELETE" => {
                let Some(id) = data["user"]["id"].as_str() else { return vec![] };
                self.people.retain(|p| p.id != id);
                self.pictures.retain(|(who, _)| who != id);
                vec![self.room()]
            }
            "SPEAKING_START" | "SPEAKING_STOP" => match data["user_id"].as_str() {
                Some(id) => vec![Out::Emit(Update::Speaking(id.into(), evt == "SPEAKING_START"))],
                None => vec![],
            },
            _ => vec![],
        }
    }

    /// The reply and the event carry the same fields, and any of them may be missing.
    fn on_settings(&mut self, data: &Value) -> Vec<Out> {
        let mut v = self.voice.clone().unwrap_or_default();
        v.mute = data["mute"].as_bool().unwrap_or(v.mute);
        v.deaf = data["deaf"].as_bool().unwrap_or(v.deaf);
        v.input = level(&data["input"]["volume"], 100.).map_or(v.input, |n| n as u8);
        v.output = level(&data["output"]["volume"], 200.).unwrap_or(v.output);
        self.voice = Some(v.clone());
        vec![Out::Emit(Update::Voice(v))]
    }

    /// Puts what Discord really has back on the screen after a change it did not take.
    fn undo(&self, kind: Kind) -> Vec<Out> {
        let mut out = vec![Out::Emit(Update::Failed(Fault::Other))];
        match kind {
            Kind::SetVoice => out.extend(self.voice.clone().map(|v| Out::Emit(Update::Voice(v)))),
            _ => out.push(self.room()),
        }
        out
    }

    fn on_message(&mut self, now: Instant, v: &Value) -> Vec<Out> {
        let data = &v["data"];
        if v["cmd"] == "DISPATCH" {
            return self.on_event(now, v["evt"].as_str().unwrap_or_default(), data);
        }
        let Some((kind, _)) = v["nonce"].as_str().and_then(|n| self.waiting.remove(n)) else { return vec![] };
        if v["evt"] == "ERROR" {
            return match kind {
                Kind::SignIn => vec![Out::Refused],
                Kind::Channel => vec![Out::Lost],
                Kind::SetVoice | Kind::SetPerson => self.undo(kind),
                Kind::Settings => vec![],
                Kind::Leave => vec![Out::Emit(Update::Failed(Fault::Leave)), self.read_channel(now)],
                Kind::Subscribe => vec![Out::Emit(Update::Failed(Fault::Subscribe)), Out::Lost],
            };
        }
        match kind {
            Kind::SignIn => {
                self.read_only = !data["scopes"].as_array().is_some_and(|s| s.iter().any(|s| s == WRITE_SCOPE));
                let user = &data["user"];
                let name = user["global_name"].as_str().or(user["username"].as_str()).unwrap_or_default();
                let link = Link::Ready { id: user["id"].as_str().unwrap_or_default().into(), account: name.into() };
                let mut out = vec![
                    Out::Emit(Update::Link(link)),
                    Out::Emit(Update::ReadOnly(self.read_only)),
                    self.send(now, Kind::Subscribe, "SUBSCRIBE", json!({}), Some("VOICE_CHANNEL_SELECT")),
                ];
                if !self.read_only {
                    out.push(self.send(now, Kind::Subscribe, "SUBSCRIBE", json!({}), Some("VOICE_SETTINGS_UPDATE")));
                    out.push(self.send(now, Kind::Settings, "GET_VOICE_SETTINGS", json!({}), None));
                }
                out.push(self.read_channel(now));
                out
            }
            Kind::Channel => self.on_channel(now, data),
            Kind::Settings | Kind::SetVoice => self.on_settings(data),
            Kind::SetPerson => {
                let Some(p) = self.people.iter_mut().find(|p| data["user_id"] == p.id.as_str()) else { return vec![] };
                p.volume = level(&data["volume"], 200.).unwrap_or(p.volume);
                p.muted_by_me = data["mute"].as_bool().unwrap_or(p.muted_by_me);
                vec![self.room()]
            }
            Kind::Subscribe => vec![],
            Kind::Leave => vec![self.read_channel(now)],
        }
    }

    fn command(&mut self, now: Instant, ask: Ask) -> Vec<Out> {
        if self.read_only { return vec![]; }
        let Some(which) = slider(&ask).map(|(s, id)| (s, id.to_string())) else { return self.change(now, ask) };
        self.sliders.retain(|old| slider(old).is_none_or(|(s, id)| (s, id) != (which.0, which.1.as_str())));
        self.sliders.push(ask);
        self.tick(now)
    }

    fn change(&mut self, now: Instant, ask: Ask) -> Vec<Out> {
        let mut voice = |args| vec![self.send(now, Kind::SetVoice, "SET_VOICE_SETTINGS", args, None)];
        match ask {
            Ask::Mute(on) => voice(json!({ "mute": on })),
            Ask::Deafen(on) => voice(json!({ "deaf": on })),
            Ask::Input(n) => voice(json!({ "input": { "volume": n.min(100) } })),
            Ask::Output(n) => voice(json!({ "output": { "volume": n.min(200) } })),
            Ask::Person { id, volume, mute } => {
                let mut args = json!({ "user_id": id });
                if let Some(n) = volume {
                    args["volume"] = n.min(200).into();
                }
                if let Some(on) = mute {
                    args["mute"] = on.into();
                }
                vec![self.send(now, Kind::SetPerson, "SET_USER_VOICE_SETTINGS", args, None)]
            }
            Ask::Leave => {
                let args = json!({ "channel_id": null, "force": true });
                vec![self.send(now, Kind::Leave, "SELECT_VOICE_CHANNEL", args, None)]
            }
            Ask::Retry => vec![],
        }
    }

    /// Sends the slider values that are due and gives up on requests without a reply.
    fn tick(&mut self, now: Instant) -> Vec<Out> {
        let mut out = vec![];
        if !self.sliders.is_empty() && self.sliders_at.is_none_or(|at| now >= at) {
            self.sliders_at = Some(now + SLIDER_GAP);
            for ask in std::mem::take(&mut self.sliders) {
                out.extend(self.change(now, ask));
            }
        }
        let mut late = vec![];
        self.waiting.retain(|_, (kind, at)| {
            let keep = now.duration_since(*at) < REPLY_WAIT;
            if !keep {
                late.push(*kind);
            }
            keep
        });
        for kind in late {
            match kind {
                Kind::SignIn | Kind::Channel => out.push(Out::Lost),
                Kind::SetVoice | Kind::SetPerson => out.extend(self.undo(kind)),
                Kind::Settings => {}
                Kind::Leave => out.extend([Out::Emit(Update::Failed(Fault::Leave)), self.read_channel(now)]),
                Kind::Subscribe => out.extend([Out::Emit(Update::Failed(Fault::Subscribe)), Out::Lost]),
            }
        }
        out
    }

    /// When [`Session::tick`] has something to do. `None` lets the thread sleep until Discord or the user acts.
    fn due(&self) -> Option<Instant> {
        let reply = self.waiting.values().map(|(_, at)| *at + REPLY_WAIT).min();
        let slide = if self.sliders.is_empty() { None } else { self.sliders_at };
        [reply, slide].into_iter().flatten().min()
    }
}

fn person(state: &Value) -> Option<Person> {
    let (user, voice) = (&state["user"], &state["voice_state"]);
    let name = [&state["nick"], &user["global_name"], &user["username"]]
        .into_iter()
        .find_map(|v| v.as_str().filter(|s| !s.is_empty()));
    let on = |key: &str| voice[key].as_bool().unwrap_or(false);
    Some(Person {
        id: user["id"].as_str()?.into(),
        name: name.unwrap_or_default().into(),
        pic: None,
        speaking: false,
        muted: on("mute") || on("self_mute") || on("suppress"),
        deafened: on("deaf") || on("self_deaf"),
        volume: level(&state["volume"], 200.).unwrap_or(100),
        muted_by_me: state["mute"].as_bool().unwrap_or(false),
    })
}

/// `None` when Discord sent something that does not belong in an address.
fn picture_url(id: &str, hash: Option<&str>) -> Option<String> {
    let number: u64 = id.parse().ok().filter(|_| id.bytes().all(|b| b.is_ascii_digit()))?;
    match hash {
        None => Some(format!("https://cdn.discordapp.com/embed/avatars/{}.png", (number >> 22) % 6)),
        Some(h) => (!h.is_empty() && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
            .then(|| format!("https://cdn.discordapp.com/avatars/{id}/{h}.png?size=64")),
    }
}

// ---- Pipe ----

struct Signal(OwnedHandle);

impl Signal {
    fn new() -> io::Result<Self> {
        // SAFETY: A new unnamed event that resets itself after one wait. Its only owner is the OwnedHandle.
        unsafe { Ok(Self(OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0))) }
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn set(&self) {
        // SAFETY: The event lives as long as `self`.
        let _ = unsafe { SetEvent(self.handle()) };
    }
}

fn millis(until: Option<Instant>) -> u32 {
    // Rounded up, so the wait never ends just before the moment and spins.
    until.map_or(INFINITE, |t| (t.saturating_duration_since(Instant::now()).as_millis() as u32).saturating_add(1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Woke {
    Signal,
    Data,
    Time,
}

/// Memory Windows writes to while a read is running, so it must not move or be freed before the read has ended.
struct Reading {
    over: OVERLAPPED,
    buf: [u8; 16 * 1024],
}

struct Pipe {
    file: File,
    done: Signal,
    written: Signal,
    /// A raw pointer from `Box::into_raw`: a `Box` or a reference would claim memory that Windows still writes to.
    reading: *mut Reading,
    busy: bool,
    frames: Frames,
}

/// Check the organization of the leaf from the very chain accepted by WinVerifyTrust.
fn discord_publisher(path: &str) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Security::{Cryptography::*, WinTrust::*};
    use windows::core::PCWSTR;
    let Ok(file) = File::options().read(true).share_mode(1).open(path) else { return false };
    let wide: Vec<_> = path.encode_utf16().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: The locked file and path outlive both calls. Chain pointers are
    // borrowed only while the verification state is open, and checked before use.
    unsafe {
        let ok = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) == 0;
        let trusted = ok && !data.hWVTStateData.is_invalid() && (|| {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if provider.is_null() { return false; }
            let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
            if signer.is_null() { return false; }
            let Some(cert) = WTHelperGetProvCertFromChain(signer, 0).as_ref() else { return false };
            if cert.pCert.is_null() { return false; }
            let mut name = [0u16; 128];
            let n = CertGetNameStringW(cert.pCert, CERT_NAME_ATTR_TYPE, 0,
                Some(szOID_ORGANIZATION_NAME.as_ptr().cast()), Some(&mut name)) as usize;
            n > 1 && n < name.len() && matches!(String::from_utf16(&name[..n-1]).as_deref(), Ok("Discord Inc." | "Discord, Inc."))
        })();
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
        trusted
    }
}

impl Pipe {
    /// Only a pipe that Discord itself serves in this Windows session is used, since the token goes through it.
    fn open(path: &str, env: &Env) -> io::Result<Self> {
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0)
            .open(path)?;
        let (mut pid, mut theirs, mut ours) = (0, 0, 0);
        // SAFETY: The pipe is open, and Windows only writes the three numbers.
        unsafe {
            GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut pid)?;
            ProcessIdToSessionId(pid, &mut theirs)?;
            ProcessIdToSessionId(std::process::id(), &mut ours)?;
        }
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let process = procs::open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid).ok_or_else(denied)?;
        let handle = HANDLE(process.as_raw_handle());
        let exe = procs::handle_exe_path(handle).ok_or_else(denied)?;
        let name = exe.rsplit('\\').next().unwrap_or_default();
        if pid == 0 || theirs != ours || !env.exes.iter().any(|e| e.eq_ignore_ascii_case(name))
            || !(env.publisher)(&exe)
        {
            return Err(denied());
        }
        let mut current = 0;
        // SAFETY: Both handles remain open while checking the server after signature verification.
        unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut current)? };
        if current != pid || procs::handle_exe_path(handle).as_ref() != Some(&exe) {
            return Err(denied());
        }
        let (done, written) = (Signal::new()?, Signal::new()?);
        let reading = Box::into_raw(Box::new(Reading { over: OVERLAPPED::default(), buf: [0; 16 * 1024] }));
        Ok(Self { file, done, written, reading, busy: false, frames: Frames::default() })
    }

    fn first(env: &Env) -> Option<Self> {
        env.pipes.iter().find_map(|path| Self::open(path, env).ok())
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.file.as_raw_handle())
    }

    /// Sleeps until `wake` is set, something was read, or `until` has come.
    fn wait(&mut self, wake: &Signal, until: Option<Instant>) -> io::Result<Woke> {
        if !self.busy {
            // SAFETY: `reading` stays allocated and untouched until the read ends, here or in `drop`.
            let started = unsafe {
                let r = &mut *self.reading;
                r.over = OVERLAPPED { hEvent: self.done.handle(), ..Default::default() };
                ReadFile(self.handle(), Some(&mut r.buf), None, Some(&mut r.over))
            };
            if let Err(e) = started
                && e.code() != ERROR_IO_PENDING.to_hresult()
            {
                return Err(e.into());
            }
            self.busy = true;
        }
        // SAFETY: Both events outlive the wait.
        let woke = unsafe { WaitForMultipleObjects(&[wake.handle(), self.done.handle()], false, millis(until)) };
        if woke == WAIT_OBJECT_0 {
            return Ok(Woke::Signal);
        }
        if woke == WAIT_TIMEOUT {
            return Ok(Woke::Time);
        }
        self.busy = false;
        let mut n = 0;
        // SAFETY: The read has ended, so its memory is ours again.
        unsafe {
            GetOverlappedResult(self.handle(), &(*self.reading).over, &mut n, true)?;
            let buf = &(*self.reading).buf;
            self.frames.0.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
        }
        if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(Woke::Data) }
    }

    fn send(&mut self, op: u32, body: &[u8]) -> io::Result<()> {
        let mut frame = op.to_le_bytes().to_vec();
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(body);
        let mut rest = &frame[..];
        while !rest.is_empty() {
            let mut over = OVERLAPPED { hEvent: self.written.handle(), ..Default::default() };
            let mut n = 0;
            // SAFETY: `frame` and `over` stay in place until GetOverlappedResult has seen the end of the write.
            unsafe {
                if let Err(e) = WriteFile(self.handle(), Some(rest), None, Some(&mut over))
                    && e.code() != ERROR_IO_PENDING.to_hresult()
                {
                    return Err(e.into());
                }
                if WaitForSingleObject(self.written.handle(), WRITE_WAIT.as_millis() as u32) != WAIT_OBJECT_0 {
                    let _ = CancelIoEx(self.handle(), Some(&over));
                }
                GetOverlappedResult(self.handle(), &over, &mut n, true)?;
            }
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            rest = &rest[(n as usize).min(rest.len())..];
        }
        Ok(())
    }

    /// The next message from Discord. Pings are answered here, a close is an error with Discord's code.
    fn message(&mut self) -> Result<Option<Value>, End> {
        while let Some((op, body)) = self.frames.next()? {
            match op {
                1 => return Ok(serde_json::from_slice(&body).ok()),
                2 => {
                    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                    return Err(match v["code"].as_u64() {
                        Some(4000) => End::Fault(Fault::BadClientId),
                        Some(code) => End::Closed(code as u32),
                        None => End::Lost,
                    });
                }
                3 => self.send(4, &body)?,
                _ => {}
            }
        }
        Ok(None)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: The read is cancelled and has ended before its memory is freed. `reading` came from Box::into_raw.
        unsafe {
            if self.busy {
                let over = &raw const (*self.reading).over;
                let _ = CancelIoEx(self.handle(), Some(over));
                let mut n = 0;
                let _ = GetOverlappedResult(self.handle(), over, &mut n, true);
            }
            drop(Box::from_raw(self.reading));
        }
    }
}

// ---- Thread ----

/// Why a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Stopped,
    /// Gone without a word. Worth another try later, like the next two.
    Lost,
    /// Discord gave this code and hung up.
    Closed(u32),
    /// No answer in time.
    Silent,
    /// Only the user can go on, by signing in.
    SignIn,
    Fault(Fault),
}

impl From<io::Error> for End {
    fn from(_: io::Error) -> Self {
        Self::Lost
    }
}

struct Control {
    stop: AtomicBool,
    wake: Signal,
}

impl Control {
    fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self { stop: AtomicBool::new(false), wake: Signal::new()? }))
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn end(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake.set();
    }
}

/// Opens the pipe and waits until Discord is ready for commands. Also gives the name of the account it is signed in to.
fn greet(env: &Env, client_id: &str, control: &Control) -> Result<(Pipe, String), End> {
    let mut pipe = Pipe::first(env).ok_or(End::Fault(Fault::NotRunning))?;
    pipe.send(0, json!({ "v": 1, "client_id": client_id }).to_string().as_bytes())?;
    let until = Instant::now() + REPLY_WAIT;
    loop {
        while let Some(v) = pipe.message()? {
            if v["evt"] == "READY" {
                return Ok((pipe, name(&v["data"]["user"])));
            }
        }
        let woke = pipe.wait(&control.wake, Some(until))?;
        if control.stopped() {
            return Err(End::Stopped);
        }
        if woke == Woke::Time {
            return Err(End::Silent);
        }
    }
}

pub struct Discord {
    control: Arc<Control>,
    asks: Sender<Ask>,
    thread: Option<JoinHandle<()>>,
}

impl Discord {
    /// `None` when Windows cannot start the thread.
    pub fn start(env: Env, client_id: String, decode: fn(&[u8], u32) -> Option<Pic>, emit: Emit) -> Option<Self> {
        let control = Control::new().ok()?;
        let (asks, rx) = mpsc::channel();
        let shared = control.clone();
        let thread = thread::Builder::new()
            .name("discord".into())
            .spawn(move || Host { env, client_id, decode, emit, asks: rx, control: shared }.run())
            .ok()?;
        Some(Self { control, asks, thread: Some(thread) })
    }

    /// Called on the disconnect worker so an in-flight refresh cannot recreate a removed login.
    pub fn stop_and_wait(mut self) {
        self.control.end();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.asks.send(ask);
        self.control.wake.set();
    }
}

impl Drop for Discord {
    /// Does not wait: the thread may be in a request to Discord's site. It sends nothing more to the app.
    fn drop(&mut self) {
        self.control.end();
    }
}

struct Host {
    env: Env,
    client_id: String,
    decode: fn(&[u8], u32) -> Option<Pic>,
    emit: Emit,
    asks: Receiver<Ask>,
    control: Arc<Control>,
}

impl Host {
    fn tell(&self, update: Update) {
        if !self.control.stopped() {
            (self.emit)(Msg::Discord(update));
        }
    }

    fn run(self) {
        let mut tries = 0;
        while !self.control.stopped() {
            let mut ready = false;
            let end = self.connect(&mut ready).unwrap_or_else(|end| end);
            if ready {
                tries = 0;
            }
            let wait = match end {
                End::Stopped => return,
                End::SignIn => {
                    self.tell(Update::Link(Link::NeedsSignIn));
                    None
                }
                End::Lost | End::Closed(_) | End::Silent | End::Fault(Fault::NotRunning) => {
                    self.tell(Update::Link(Link::WaitingForDiscord));
                    let wait = self.env.retry.get(tries).or(self.env.retry.last()).copied();
                    tries += 1;
                    wait
                }
                End::Fault(fault) => {
                    self.tell(Update::Link(Link::Failed(fault)));
                    None
                }
            };
            self.pause(wait);
        }
    }

    /// Sleeps until the time is over (`None` is for ever), the user signed in again, or the feature is turned off.
    fn pause(&self, wait: Option<Duration>) {
        let until = wait.map(|w| Instant::now() + w);
        while !self.control.stopped() && until.is_none_or(|t| Instant::now() < t) {
            // SAFETY: The event lives as long as `control`.
            unsafe { WaitForSingleObject(self.control.wake.handle(), millis(until)) };
            if self.asks.try_iter().any(|a| a == Ask::Retry) {
                return;
            }
        }
    }

    fn renew(&self, token: &Token) -> Result<Token, End> {
        refresh(&self.env, &self.client_id, token).map_err(|e| match e {
            TokenFault::Storage => End::Fault(Fault::Storage),
            TokenFault::Offline => End::Lost,
            TokenFault::Grant => End::SignIn,
            TokenFault::Setup => End::Fault(Fault::AppSetup),
        })
    }

    fn connect(&self, ready: &mut bool) -> Result<End, End> {
        let mut token = load(&self.env, &self.client_id).ok_or(End::SignIn)?;
        let (mut pipe, _) = greet(&self.env, &self.client_id, &self.control)?;
        self.tell(Update::Link(Link::Connecting));
        let mut renewed = false;
        if token.expires_at < unix().saturating_add(DAY_SECS) {
            match self.renew(&token) {
                Ok(new) => (token, renewed) = (new, true),
                // Offline, but the old one is still good for some hours.
                Err(End::Lost) if token.expires_at > unix() => {}
                Err(end) => return Err(end),
            }
        }
        let pictures = self.pictures();
        let mut session = Session::default();
        let mut out = vec![session.sign_in(Instant::now(), &token.access)];
        loop {
            for o in std::mem::take(&mut out) {
                match o {
                    Out::Send(v) => pipe.send(1, v.to_string().as_bytes())?,
                    Out::Emit(update) => {
                        *ready |= matches!(update, Update::Link(Link::Ready { .. }));
                        self.tell(update);
                    }
                    Out::Picture(id, url) => {
                        let _ = pictures.send((id, url));
                    }
                    Out::Refused if renewed => return Err(End::SignIn),
                    Out::Refused => {
                        (token, renewed) = (self.renew(&token)?, true);
                        out.push(session.sign_in(Instant::now(), &token.access));
                    }
                    Out::Lost => return Err(End::Lost),
                }
            }
            if !out.is_empty() {
                continue;
            }
            pipe.wait(&self.control.wake, session.due())?;
            if self.control.stopped() {
                return Err(End::Stopped);
            }
            while let Some(v) = pipe.message()? {
                out.extend(session.on_message(Instant::now(), &v));
            }
            for ask in self.asks.try_iter() {
                out.extend(session.command(Instant::now(), ask));
            }
            out.extend(session.tick(Instant::now()));
        }
    }

    /// Loads pictures one after another beside the pipe. The thread ends when the connection does.
    fn pictures(&self) -> Sender<(String, String)> {
        let (tx, rx) = mpsc::channel::<(String, String)>();
        let (http, decode, emit, control) = (self.env.http.clone(), self.decode, self.emit.clone(), self.control.clone());
        let _ = thread::Builder::new().name("discord-pictures".into()).spawn(move || {
            for (id, url) in rx {
                if control.stopped() {
                    return;
                }
                if let Ok((200, body)) = http(&url, None)
                    && let Some(pic) = decode(&body, PICTURE_PX)
                    && !control.stopped()
                {
                    emit(Msg::Discord(Update::Pic(id, pic)));
                }
            }
        });
        tx
    }
}

// ---- Sign-in ----

/// One attempt, started by the user. Dropping it cancels: nothing is reported any more.
pub struct SignIn {
    pub attempt: u64,
    control: Arc<Control>,
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests wait for the end of the thread"))]
    thread: Option<JoinHandle<()>>,
}

impl SignIn {
    pub fn start(env: Env, attempt: u64, client_id: String, controls: bool, emit: Emit) -> Option<Self> {
        let control = Control::new().ok()?;
        let shared = control.clone();
        let thread = thread::Builder::new()
            .name("discord-sign-in".into())
            .spawn(move || {
                let tell = |update| {
                    if !shared.stopped() {
                        emit(Msg::Discord(update));
                    }
                };
                let result = agree(&env, &client_id, controls, &shared, |name| tell(Update::Greeted(attempt, name)));
                tell(Update::SignedIn(attempt, result));
            })
            .ok()?;
        Some(Self { attempt, control, thread: Some(thread) })
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.control.end();
    }
}

fn agree(env: &Env, client_id: &str, controls: bool, control: &Control, greeted: impl Fn(String)) -> Result<String, Fault> {
    let fault = |end| match end {
        End::Fault(f) => f,
        End::Silent => Fault::NoAnswer,
        End::Closed(code) => coded(code),
        End::Lost => Fault::Closed,
        End::Stopped | End::SignIn => Fault::Other,
    };
    let (mut pipe, account) = greet(env, client_id, control).map_err(fault)?;
    greeted(account);
    let verifier = random().map_err(|_| Fault::Other)?;
    let challenge = base64url_encode(&sha256(verifier.as_bytes()).ok_or(Fault::Other)?);
    let scopes = if controls { &SCOPES[..] } else { &SCOPES[..3] };
    let ask = json!({ "cmd": "AUTHORIZE", "nonce": "agree", "args": {
        "client_id": client_id, "scopes": scopes, "code_challenge": challenge, "code_challenge_method": "S256",
    }});
    pipe.send(1, ask.to_string().as_bytes()).map_err(|_| Fault::Closed)?;
    let reply = await_reply(&mut pipe, control, AGREE_WAIT, |v| v["nonce"] == "agree").map_err(fault)?;
    if reply["evt"] == "ERROR" {
        return Err(refusal(&reply["data"]));
    }
    let code = reply["data"]["code"].as_str().ok_or(Fault::Other)?;
    let token = ask_token(
        env,
        &[
            ("client_id", client_id),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &verifier),
            ("redirect_uri", REDIRECT),
        ],
    )
    .map_err(|e| if e == TokenFault::Offline { Fault::Offline } else { Fault::AppSetup })?;
    let auth = json!({ "cmd": "AUTHENTICATE", "nonce": "auth", "args": { "access_token": token.access } });
    pipe.send(1, auth.to_string().as_bytes()).map_err(|_| Fault::Closed)?;
    let reply = await_reply(&mut pipe, control, REPLY_WAIT, |v| v["nonce"] == "auth").map_err(fault)?;
    if reply["evt"] == "ERROR" {
        return Err(Fault::NoAccess);
    }
    if control.stopped() { return Err(Fault::Other); }
    if !save(env, client_id, &token) { return Err(Fault::Storage); }
    Ok(name(&reply["data"]["user"]))
}

fn name(user: &Value) -> String {
    user["global_name"].as_str().or(user["username"].as_str()).unwrap_or_default().into()
}

fn await_reply(pipe: &mut Pipe, control: &Control, wait: Duration, is: impl Fn(&Value) -> bool) -> Result<Value, End> {
    let until = Instant::now() + wait;
    loop {
        while let Some(v) = pipe.message()? {
            if is(&v) {
                return Ok(v);
            }
        }
        let woke = pipe.wait(&control.wake, Some(until))?;
        if control.stopped() {
            return Err(End::Stopped);
        }
        if woke == Woke::Time {
            return Err(End::Silent);
        }
    }
}

/// The numbers Discord's documents give for errors and for hanging up.
fn coded(code: u32) -> Fault {
    match code {
        4002 | 5011 => Fault::TooMany,
        4006 | 5012 => Fault::NoAccess,
        code => Fault::Code(code),
    }
}

/// Discord uses few codes here and puts the OAuth2 reason into the text.
fn refusal(data: &Value) -> Fault {
    let text = data["message"].as_str().unwrap_or_default().to_ascii_lowercase();
    if text.contains("redirect") {
        Fault::AppSetup
    } else if text.contains("access_denied") || text.contains("access denied") || text.contains("cancel") {
        Fault::Refused
    } else if text.contains("scope") || text == "oauth2 error" {
        // The bare text is all there is for an account that is neither the owner of the app nor a tester.
        Fault::NoAccess
    } else {
        data["code"].as_u64().map_or(Fault::Other, |code| coded(code as u32))
    }
}

#[cfg(test)]
mod tests;
