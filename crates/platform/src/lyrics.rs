//! Better Lyrics first, then LRCLIB for missing or unavailable tracks.

mod better;
mod cache;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use pilune_core::lyrics::{Lyrics, TrackKey, parse_lrc, parse_plain};
use pilune_core::msg::{Emit, Event};
use serde::Deserialize;

use crate::http::{self, Redirects, Reply, percent_encode};
use crate::worker;

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY: usize = 512 * 1024;
const MAX_DURATION_DIFF_SECS: f64 = 3.0;
const LRCLIB_GET_MAX_DURATION_SECS: u32 = 3600;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcReply {
    artist_name: String,
    track_name: String,
    plain_lyrics: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

pub struct LyricsSource {
    emit: Emit,
    seq: Arc<AtomicU64>,
    base_url: String,
    better: Option<Arc<better::Source>>,
    cache: Option<std::path::PathBuf>,
    retry: Option<TrackKey>,
}

impl LyricsSource {
    pub fn start(emit: Emit) -> Self {
        Self {
            better: Some(Arc::default()),
            cache: Some(crate::files::Files::local_dir().join("lyrics")),
            ..Self::with_base(emit, "https://lrclib.net")
        }
    }

    pub fn with_base(emit: Emit, base_url: impl Into<String>) -> Self {
        Self { emit, seq: Arc::new(AtomicU64::new(0)), base_url: base_url.into(), better: None, cache: None, retry: None }
    }

    pub fn cancel(&self) {
        self.seq.fetch_add(1, Ordering::Relaxed);
    }

    pub fn retry(&mut self, key: Option<TrackKey>) {
        self.retry = key;
    }

    pub fn fetch(&mut self, key: TrackKey) {
        let retry = self.retry.take().as_ref() == Some(&key);
        let ticket = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let seq = self.seq.clone();
        let emit = self.emit.clone();
        let base = self.base_url.clone();
        let better = self.better.clone();
        let dir = self.cache.clone();
        worker::aside(move || {
            let cancelled = || seq.load(Ordering::Relaxed) != ticket;
            if cancelled() { return; }
            let result = if !retry && let Some(hit) = dir.as_ref().and_then(|d| cache::read(d, &key)) {
                Ok(hit)
            } else if crate::artwork::is_metered_network() {
                Err(io::Error::other("Metered network"))
            } else {
                if cancelled() { return; }
                let first = better.map_or(Ok(None), |source| source.fetch(&key));
                if cancelled() { return; }
                let result = match first {
                    Ok(Some((l, Trust::Scored))) if word_timed(&l) => Ok(Some(l)),
                    first => choose(first, lookup(&base, &key, cancelled)),
                };
                if !cancelled() && let (Some(dir), Ok(value)) = (dir, &result) {
                    cache::save(&dir, &key, value.as_ref());
                }
                result
            };
            if !cancelled() {
                emit(match result {
                    Ok(lyrics) => Event::Lyrics(key, lyrics),
                    Err(_) => Event::LyricsFailed(key),
                });
            }
        });
    }
}

/// Tìm lời khớp nhất từ một địa chỉ gốc LRCLIB (dùng được với server giả trong test).
pub fn fetch_from(base: &str, key: &TrackKey, cancelled: impl Fn() -> bool) -> Option<Lyrics> {
    lookup(base, key, cancelled).ok().flatten()
}

/// How sure Better Lyrics is that its answer is the requested recording.
enum Trust {
    Scored,
    /// No score, but the track length is the same.
    Length,
    Unknown,
}

fn choose(first: io::Result<Option<(Lyrics, Trust)>>, second: io::Result<Option<Lyrics>>) -> io::Result<Option<Lyrics>> {
    match (first, second) {
        (_, Ok(Some(l))) if word_timed(&l) => Ok(Some(l)),
        (Ok(Some((b, Trust::Scored))), _) => Ok(Some(b)),
        // Cached answers carry no score. LRCLIB matched title, artist and length, so it decides.
        (Ok(Some((b, _))), Ok(Some(l))) => Ok(Some(if same_song(&b, &l) { b } else { l })),
        (Ok(Some((b, Trust::Length))), _) => Ok(Some(b)),
        (Err(e), Ok(None)) => Err(e),
        (_, second) => second,
    }
}

/// Compare the words only: both sources break lines, space and punctuate differently.
fn same_song(better: &Lyrics, other: &Lyrics) -> bool {
    use std::collections::HashSet;
    fn grams<'a>(lines: impl Iterator<Item = &'a str>) -> HashSet<[char; 5]> {
        let text: Vec<char> = lines
            .flat_map(|l| l.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase))
            .collect();
        text.array_windows().copied().collect()
    }
    let known = grams(other.lines.iter().map(|l| l.text.as_str()));
    let agrees = |part: HashSet<[char; 5]>| {
        let least = part.len().min(known.len());
        least > 0 && part.intersection(&known).count() * 5 >= least * 2
    };
    agrees(grams(better.lines.iter().map(|l| l.text.as_str())))
        || agrees(grams(better.lines.iter().filter_map(|l| l.romanization.as_deref())))
}

fn word_timed(song: &Lyrics) -> bool {
    song.lines.iter().any(|line| line.words.len() > 1)
}

fn clean(s: &str) -> &str {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let end = [
        " (official video)",
        " (official music video)",
        " [official video]",
        " - topic",
        " - youtube",
        " (official audio)",
        " [official music video]",
        " (lyrics)",
        " [lyrics]",
        " (official mv)",
        " [official mv]",
        " (feat.",
        " feat.",
        " ft.",
        " featuring ",
    ]
    .iter()
    .filter_map(|pat| lower.find(pat))
    .min()
    .unwrap_or(s.len());
    // Do not strip a recording qualifier after a guest artist or video label.
    let kinds = ["live", "remix", "acoustic", "remaster", "remastered", "cover", "instrumental", "karaoke", "sped", "slowed"];
    if lower[end..].split(|c: char| !c.is_alphanumeric()).any(|w| kinds.contains(&w)) {
        return s;
    }
    s[..end].trim()
}

// Keep the entire mix name when providers use different release punctuation.
fn recording_title(title: &str) -> String {
    let lower = clean(title).to_lowercase();
    for (open, close) in [(" (", ')'), (" [", ']')] {
        if let Some((name, mix)) = lower.strip_suffix(close).and_then(|s| s.rsplit_once(open))
            && (mix == "remix" || mix.ends_with(" remix"))
        {
            return format!("{name} - {mix}");
        }
    }
    lower
}

fn lookup(base: &str, key: &TrackKey, cancelled: impl Fn() -> bool) -> io::Result<Option<Lyrics>> {
    let base = base.trim_end_matches('/');
    let artist = clean(&key.artist);
    let title = clean(&key.title);
    if artist.is_empty() || title.is_empty() || cancelled() {
        return Ok(None);
    }
    let query = format!("artist_name={}&track_name={}", percent_encode(artist), percent_encode(title));
    let wanted_title = recording_title(title);
    let mut best = None;
    let mut consider = |item: LrcReply| {
        if clean(&item.artist_name).to_lowercase() != artist.to_lowercase()
            || recording_title(&item.track_name) != wanted_title
            || item.instrumental
        {
            return false;
        }
        let diff = if key.duration_s == 0 {
            0.
        } else {
            let Some(d) = item.duration else { return false };
            (d - f64::from(key.duration_s)).abs()
        };
        if diff > MAX_DURATION_DIFF_SECS {
            return false;
        }
        let Some(lyrics) = item
            .synced_lyrics
            .as_deref()
            .map(parse_lrc)
            .filter(|l| l.lines.iter().any(|line| !line.text.is_empty()))
            .or_else(|| item.plain_lyrics.as_deref().and_then(parse_plain))
        else {
            return false;
        };
        // Timing that runs past the end belongs to another recording.
        if key.duration_s > 0 && !lyrics.plain
            && lyrics.lines.last().is_some_and(|l| l.at > u64::from(key.duration_s) * 1000 + 3000)
        {
            return false;
        }
        let rank = (lyrics.plain, !word_timed(&lyrics), diff);
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, lyrics));
        }
        // /get có thể trả bản thu khác. Chỉ dừng sớm khi khớp tới giây làm tròn.
        !rank.0 && rank.2 <= 0.5
    };
    // /api/get rejects durations outside this range. Search still matches the real duration.
    if (1..=LRCLIB_GET_MAX_DURATION_SECS).contains(&key.duration_s) {
        let reply = http_get(&format!("{base}/api/get?{query}&duration={}", key.duration_s))?;
        match reply.status {
            200 => {
                let item: LrcReply = serde_json::from_slice(&reply.body)?;
                if item.instrumental {
                    return Ok(None);
                }
                if consider(item) {
                    return Ok(best.map(|(_, l)| l));
                }
            }
            404 => {}
            _ => return Err(io::Error::other("LRCLIB")),
        }
    }
    if cancelled() {
        return Ok(None);
    }
    let result = http_get(&format!("{base}/api/search?{query}")).and_then(|reply| match reply.status {
        200 => Ok(serde_json::from_slice::<Vec<LrcReply>>(&reply.body)?),
        404 => Ok(Vec::new()),
        _ => Err(io::Error::other("LRCLIB")),
    });
    match result {
        Ok(items) => {
            for item in items {
                consider(item);
            }
        }
        Err(e) if best.is_none() => return Err(e),
        Err(_) => {}
    }
    Ok(best.map(|(_, lyr)| lyr))
}

// A response over the size limit affects this track only.
fn needs_backoff(reply: &io::Result<Reply>) -> bool {
    match reply {
        Err(e) => e.kind() != io::ErrorKind::InvalidData,
        Ok(r) => r.status == 429 || r.status >= 500,
    }
}

fn http_get(url: &str) -> io::Result<Reply> {
    use std::{sync::Mutex, time::Instant};
    static RETRY: Mutex<Option<Instant>> = Mutex::new(None);
    let public = url.starts_with("https://lrclib.net/");
    if public && RETRY.lock().unwrap().is_some_and(|t| t > Instant::now()) {
        return Err(io::Error::other("LRCLIB backoff"));
    }
    let reply = http::send("GET", url, &[("User-Agent", "Pilune")], None, MAX_BODY, TIMEOUT, Redirects::Never);
    if public && needs_backoff(&reply) {
        let secs = reply.as_ref().ok().and_then(|r| r.retry_after.as_ref()?.parse().ok()).unwrap_or(30u64);
        *RETRY.lock().unwrap() = Some(Instant::now() + Duration::from_secs(secs.clamp(1, 86400)));
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn start_mock(responses: Vec<(u16, String)>) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for (status, body) in responses {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let reply = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    /// Soi một bài thật: đặt `PILUNE_SONG` là `ca sĩ|tên bài|số giây`.
    #[test]
    #[ignore = "gọi lrclib.net thật"]
    fn real_song_reads_cleanly() {
        let song = std::env::var("PILUNE_SONG").unwrap();
        let part: Vec<_> = song.split('|').collect();
        let key = TrackKey { album: String::new(), artist: part[0].into(), title: part[1].into(), duration_s: part[2].parse().unwrap() };
        let l = fetch_from("https://lrclib.net", &key, || false).expect("có lời");
        let long = l.lines.iter().map(|l| l.text.chars().count()).max().unwrap();
        println!("{} câu, dài nhất {long}, {} câu có mốc từng chữ, thường {}", l.lines.len(), l.lines.iter().filter(|l| !l.words.is_empty()).count(), l.plain);
        assert!(l.lines.iter().all(|l| !l.text.contains("{agent") && !l.text.contains("[0")) && long < 200);
    }

    #[test]
    fn lyrics_keep_recording_qualifiers() {
        assert_eq!(clean("Band - Topic"), "Band");
        assert_eq!(clean("Song [Official MV]"), "Song");
        assert_eq!(clean("Song feat. Guest (Live)"), "Song feat. Guest (Live)");
        assert_ne!(clean("Song (Remix)"), "Song");
    }

    #[test]
    fn track_specific_errors_and_mix_labels() {
        assert!(!needs_backoff(&Err(io::ErrorKind::InvalidData.into())));
        assert!(needs_backoff(&Err(io::ErrorKind::TimedOut.into())));
        let key = TrackKey { title: "Signal - West Remix".into(), artist: "Band".into(), album: String::new(), duration_s: 202 };
        let item = r#"{"artistName":"Band","trackName":"Signal (West Remix)","duration":203,"syncedLyrics":"[00:01]A"}"#;
        let (base, _rx) = start_mock(vec![(200, item.into()), (200, "[]".into())]);
        assert!(lookup(&base, &key, || false).unwrap().is_some());
        assert_eq!(recording_title("Signal [West Remix]"), recording_title(&key.title));
        for other in ["Signal", "Signal (East Remix)", "Signal (Live)"] {
            assert_ne!(recording_title(other), recording_title(&key.title));
        }
    }

    #[test]
    fn unscored_answers_need_the_same_words_or_length() {
        let timed = |text: &str, roman: Option<&str>| {
            let mut l = parse_lrc(&format!("[00:01.00] {text}"));
            l.lines[0].words = vec![(1000, 0), (1500, 1)];
            l.lines[0].romanization = roman.map(str::to_owned);
            l
        };
        let picked = |better: Lyrics, trust, other: Option<&str>| {
            choose(Ok(Some((better, trust))), Ok(other.map(parse_lrc))).unwrap().map(|l| word_timed(&l))
        };
        let song = || timed("Paper boats and evening clouds", None);
        let same = "[00:01.00] Paper boats,\n[00:03.00] and evening clouds!";
        let wrong = "[00:01.00] Silver mountain rain falling";
        assert_eq!(picked(song(), Trust::Unknown, Some(same)), Some(true));
        assert_eq!(picked(song(), Trust::Length, Some(wrong)), Some(false));
        assert_eq!(picked(song(), Trust::Scored, Some(wrong)), Some(true));
        assert_eq!(picked(song(), Trust::Length, None), Some(true));
        assert_eq!(picked(song(), Trust::Unknown, None), None);
        let korean = timed("종이배와 저녁 구름", Some("jongibaewa jeonyeok gureum"));
        assert_eq!(picked(korean, Trust::Unknown, Some("[00:01.00] Jongibaewa jeonyeok gureum")), Some(true));
    }

    #[test]
    fn rejects_unscored_wrong_matches_covers_and_mismatched_durations() {
        use pilune_core::lyrics::Provider;

        // Recording qualifiers like (Cover) after feat. must not be stripped, while artist names like Oliver still strip.
        assert_eq!(clean("Song feat. Guest (Cover)"), "Song feat. Guest (Cover)");
        assert_eq!(clean("Song feat. Oliver"), "Song");

        // TTML body duration far shorter than the playing track must be rejected.
        let short_ttml = r#"<tt><body dur="2:00"><p begin="10s" end="12s"><span begin="10s">Paper</span> <span begin="11s" end="12s">boats</span></p></body></tt>"#;
        assert!(better::parse(short_ttml, 200_000).is_none());

        // LRCLIB entries whose synced timestamps run past the track duration must be rejected.
        let late_lrc = r#"{"artistName":"Band","trackName":"Song","duration":200.0,"instrumental":false,"syncedLyrics":"[00:10.00] First line\n[04:30.00] Extended live outro"}"#;
        let (lrc_url, _) = start_mock(vec![(200, late_lrc.into()), (200, "[]".into())]);
        let key = TrackKey { album: String::new(), title: "Song".into(), artist: "Band".into(), duration_s: 200 };
        assert!(lookup(&lrc_url, &key, || false).unwrap().is_none());

        // Better Lyrics public cache hits omit `score`. When another artist shares the title and duration,
        // Pilune must not display the famous artist's cached TTML over the actual artist's lyrics.
        let cached_hit = r#"{"ttml":"<tt><body dur=\"3:20\"><p begin=\"10s\" end=\"14s\"><span begin=\"10s\">Golden</span> <span begin=\"11s\">harbor</span> <span begin=\"12s\" end=\"14s\">lights</span></p></body></tt>"}"#;
        let other_artist_lrc = r#"{"artistName":"Indie Duo","trackName":"Harbor","duration":200.0,"instrumental":false,"syncedLyrics":"[00:10.00] Silver mountain rain"}"#;
        let (bl_url, _) = start_mock(vec![(200, cached_hit.into())]);
        let (lr_url, _) = start_mock(vec![(200, other_artist_lrc.into())]);
        let (tx, rx) = mpsc::channel();
        let mut src = LyricsSource {
            better: Some(Arc::new(better::Source::with_base(bl_url))),
            ..LyricsSource::with_base(Arc::new(move |ev| { let _ = tx.send(ev); }), lr_url)
        };
        let indie = TrackKey { album: String::new(), title: "Harbor".into(), artist: "Indie Duo".into(), duration_s: 200 };
        src.fetch(indie.clone());
        match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            Event::Lyrics(k, Some(song)) => {
                assert_eq!(k, indie);
                assert_eq!(song.provider, Provider::Lrclib);
                assert_eq!(song.line_at(10_000), Some("Silver mountain rain"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn percent_encode_escapes_vietnamese_and_reserved_chars() {
        assert_eq!(percent_encode("A & B+C"), "A%20%26%20B%2BC");
        assert_eq!(percent_encode("Đêm"), "%C4%90%C3%AAm");
    }

    #[test]
    fn fetch_uses_pilune_ua_and_get_endpoint_first() {
        let body = r#"{"artistName":"Ca sĩ","trackName":"Bài hát","duration":200.0,"instrumental":false,"syncedLyrics":"[00:10.00] Xin chào"}"#.into();
        let (base, rx) = start_mock(vec![(200, body)]);
        let key = TrackKey { album: String::new(), title: "Bài hát".into(), artist: "Ca sĩ".into(), duration_s: 200 };

        let lyr = fetch_from(&base, &key, || false).expect("phải lấy được lời từ /api/get");
        assert_eq!(lyr.line_at(10_000), Some("Xin chào"));

        let req = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(req.starts_with("GET /api/get?"), "phải gọi /api/get trước: {req}");
        assert!(req.contains("duration=200"), "{req}");
        assert!(req.contains("User-Agent: Pilune\r\n"), "phải gửi User-Agent: Pilune: {req}");
    }

    #[test]
    fn fetch_falls_back_to_search_and_picks_synced_within_3_seconds() {
        let search_body = r#"[
            {"artistName":"Band","trackName":"Song","duration":205.0,"instrumental":false,"syncedLyrics":"[00:01.00] Lệch quá 3 giây"},
            {"artistName":"Band","trackName":"Song","duration":201.0,"instrumental":false,"syncedLyrics":null},
            {"artistName":"Band","trackName":"Song","duration":202.4,"instrumental":false,"syncedLyrics":"[00:05.00] Khớp gần đúng"},
            {"artistName":"Band","trackName":"Song","duration":200.5,"instrumental":false,"syncedLyrics":"[00:05.00] Khớp sát nhất"}
        ]"#.into();
        let (base, rx) = start_mock(vec![(404, "{}".into()), (200, search_body)]);
        let key = TrackKey { album: String::new(), title: "Song".into(), artist: "Band".into(), duration_s: 200 };

        let lyr = fetch_from(&base, &key, || false).expect("phải tìm được bản khớp từ /api/search");
        assert_eq!(lyr.line_at(5_000), Some("Khớp sát nhất"));

        let req1 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let req2 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(req1.starts_with("GET /api/get?"));
        assert!(req2.starts_with("GET /api/search?"));
        assert!(req2.contains("User-Agent: Pilune\r\n"));
    }

    #[test]
    fn approximate_get_does_not_hide_a_better_synced_version() {
        let key = TrackKey { album: String::new(), title: "Song".into(), artist: "Band".into(), duration_s: 200 };
        let near = r#"{"artistName":"Band","trackName":"Song","duration":202.5,"syncedLyrics":"[00:05]A"}"#;
        let exact = r#"[{"artistName":"Band","trackName":"Song","duration":200,"syncedLyrics":"[00:02]B"}]"#;
        let (url, _requests) = start_mock(vec![(200, near.into()), (200, exact.into())]);
        assert_eq!(fetch_from(&url, &key, || false).unwrap().line_at(2000), Some("B"));
    }

    #[test]
    fn strict_match_and_plain_fallback() {
        let key = TrackKey { album: String::new(), title: "Song (Official Video)".into(), artist: "Band - Topic".into(), duration_s: 200 };
        let bad = r#"{"artistName":"Other","trackName":"Song","duration":200,"syncedLyrics":"[00:01]Sai"}"#;
        let plain = r#"{"artistName":"Band","trackName":"Song","duration":200,"plainLyrics":"A\nB"}"#;
        let good = r#"{"artistName":"Band feat. B","trackName":"Song","duration":203,"syncedLyrics":"[00:01]Đúng"}"#;
        for (get, list, timed) in [(bad, format!("[{plain},{bad}]"), false), (plain, format!("[{good}]"), true)] {
            let (base, rx) = start_mock(vec![(200, get.into()), (200, list)]);
            let lyr = lookup(&base, &key, || false).unwrap().unwrap();
            assert_eq!(lyr.plain, !timed);
            assert_eq!(lyr.line_at(1000), timed.then_some("Đúng"));
            assert!(rx.recv().unwrap().contains("artist_name=Band&track_name=Song&"));
        }
    }

    #[test]
    fn exact_lookup_is_skipped_above_lrclib_duration_limit() {
        let mut key = TrackKey { album: String::new(), artist: "Band".into(), title: "Long recording".into(), duration_s: 3600 };
        let (base, requests) = start_mock(vec![(404, "{}".into()), (200, "[]".into())]);
        assert_eq!(lookup(&base, &key, || false).unwrap(), None);
        assert!(requests.recv_timeout(Duration::from_secs(2)).unwrap().contains("duration=3600"));
        assert!(requests.recv_timeout(Duration::from_secs(2)).unwrap().starts_with("GET /api/search?"));

        for duration_s in [3601, 9094] {
            key.duration_s = duration_s;
            let (base, requests) = start_mock(vec![(200, "[]".into())]);
            assert_eq!(lookup(&base, &key, || false).unwrap(), None);
            assert!(requests.recv_timeout(Duration::from_secs(2)).unwrap().starts_with("GET /api/search?"));
        }

        let (base, _) = start_mock(vec![(503, "{}".into())]);
        assert!(lookup(&base, &key, || false).is_err());
    }

    #[test]
    fn errors_are_not_empty_lyrics() {
        let key = TrackKey { album: String::new(), title: "M".into(), artist: "N".into(), duration_s: 180 };
        for status in [200, 429, 503] {
            let (base, _) = start_mock(vec![(status, "?!".into())]);
            assert!(lookup(&base, &key, || false).is_err());
        }
        let (base, _) = start_mock(vec![(404, "{}".into()), (404, "{}".into())]);
        assert_eq!(lookup(&base, &key, || false).unwrap(), None);
        assert!(lookup(&base, &key, || false).is_err());
    }
}
