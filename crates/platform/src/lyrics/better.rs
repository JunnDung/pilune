use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pilune_core::lyrics::{LyricLine, Lyrics, Provider, TrackKey};
use roxmltree::{Document, Node, ParsingOptions};
use serde::Deserialize;

use super::{MAX_BODY, Redirects, Trust, http, percent_encode};

pub(super) struct Source {
    base_url: String,
    retry_at: Mutex<Option<Instant>>,
}

impl Default for Source {
    fn default() -> Self {
        Self { base_url: "https://api.betterlyrics.org".into(), retry_at: Mutex::new(None) }
    }
}

#[derive(Deserialize)]
struct Response {
    ttml: String,
    score: Option<f64>,
}

impl Source {
    #[cfg(test)]
    pub(super) fn with_base(base_url: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), ..Self::default() }
    }

    pub(super) fn fetch(&self, key: &TrackKey) -> io::Result<Option<(Lyrics, Trust)>> {
        if key.artist.is_empty() || key.duration_s == 0 {
            return Ok(None);
        }
        if self.retry_at.lock().unwrap().is_some_and(|t| t > Instant::now()) {
            return Err(io::Error::other("Better Lyrics rate limit"));
        }
        let url = format!(
            "{}/getLyrics?s={}&a={}&al={}&d={}",
            self.base_url.trim_end_matches('/'),
            percent_encode(super::clean(&key.title)),
            percent_encode(super::clean(&key.artist)),
            percent_encode(&key.album),
            key.duration_s
        );
        let reply = http::send(
            "GET",
            &url,
            &[("User-Agent", "Pilune")],
            None,
            MAX_BODY,
            Duration::from_millis(1500),
            Redirects::Never,
        );
        if reply.is_err() || reply.as_ref().is_ok_and(|r| r.status >= 500) {
            *self.retry_at.lock().unwrap() = Some(Instant::now() + Duration::from_secs(30));
        }
        let reply = reply?;
        match reply.status {
            200 => {
                let response: Response = serde_json::from_slice(&reply.body)?;
                if response.score.is_some_and(|score| score < 0.9) {
                    return Ok(None);
                }
                let duration = u64::from(key.duration_s) * 1000;
                let trust = if response.score.is_some() {
                    Trust::Scored
                } else if length(&response.ttml).is_some_and(|d| d.abs_diff(duration) <= 3000) {
                    Trust::Length
                } else {
                    Trust::Unknown
                };
                Ok(parse(&response.ttml, duration).map(|l| (l, trust)))
            }
            // Uncached tracks may require a key. Only use the public cache.
            401 | 404 | 422 => Ok(None),
            429 => {
                let secs = reply.retry_after.and_then(|s| s.parse().ok()).unwrap_or(1u64);
                let mut until = self.retry_at.lock().unwrap();
                *until = (*until).max(Some(Instant::now() + Duration::from_secs(secs.clamp(1, 86400))));
                Err(io::Error::other("Better Lyrics rate limit"))
            }
            _ => Err(io::Error::other("Better Lyrics")),
        }
    }
}

/// Track length written on the body.
fn length(xml: &str) -> Option<u64> {
    let tag = xml.split_once("<body")?.1.split_once('>')?.0;
    time(tag.split_once(" dur=\"")?.1.split_once('"')?.0)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == name).map(|a| a.value())
}

fn time(input: &str) -> Option<u64> {
    let input = input.trim();
    let number = |s: &str| {
        let n = s.parse::<f64>().ok()?;
        (n.is_finite() && n >= 0.).then_some(n)
    };
    let ms = if let Some((clock, seconds)) = input.rsplit_once(':') {
        let (hours, minutes) = clock.split_once(':').unwrap_or(("0", clock));
        let seconds = number(seconds)?;
        let minutes = minutes.parse::<u32>().ok()?;
        if seconds >= 60. || (clock.contains(':') && minutes >= 60) {
            return None;
        }
        (number(hours)? * 3600. + f64::from(minutes) * 60. + seconds) * 1000.
    } else {
        let (value, scale) = [("ms", 1.), ("s", 1000.), ("m", 60000.), ("h", 3600000.)]
            .into_iter()
            .find_map(|(unit, scale)| input.strip_suffix(unit).map(|s| (s, scale)))
            .unwrap_or((input, 1000.));
        number(value)? * scale
    };
    (ms <= f64::from(u32::MAX)).then(|| ms.round() as u64)
}

// Traverse text nodes once. Spaces between spans separate words, adjacent spans can be syllables.
fn content(node: Node<'_, '_>) -> (String, Vec<(u64, usize)>) {
    let mut text = String::new();
    let mut words = Vec::new();
    let mut chars = 0;
    let mut space = false;
    let mut end = None;
    for child in node.descendants().skip(1) {
        if child.has_tag_name("br") {
            space = true;
        } else if child.has_tag_name("span") {
            if let Some(at) = attr(child, "begin").and_then(time)
                && words.last().is_none_or(|&(prev, _)| at >= prev)
            {
                words.push((at, chars + usize::from(space)));
                end = attr(child, "end").and_then(time).filter(|&t| t > at);
            }
        } else if child.is_text() {
            for c in child.text().unwrap_or_default().chars() {
                if c.is_whitespace() {
                    space = chars > 0;
                    continue;
                }
                if space {
                    text.push(' ');
                    chars += 1;
                    space = false;
                }
                text.push(c);
                chars += 1;
            }
        }
    }
    words.retain(|&(_, i)| i < chars);
    if let Some(t) = end
        && !words.is_empty()
    {
        words.push((t, chars));
    }
    (text, words)
}

#[derive(Default)]
struct Extras {
    romanization: Option<String>,
    translation: Option<String>,
}

pub(super) fn parse(xml: &str, duration: u64) -> Option<Lyrics> {
    let options = || ParsingOptions { nodes_limit: 32768, ..Default::default() };
    let mut repaired;
    let doc = match Document::parse_with_options(xml, options()) {
        Ok(doc) => doc,
        // Some TTML producers omit the declarations on prefixed keys and vocal roles.
        Err(roxmltree::Error::UnknownNamespace(prefix, _)) if matches!(prefix.as_str(), "itunes" | "ttm") => {
            repaired = xml.to_owned();
            let start = repaired.find("<tt")? + 3;
            let tag = repaired[start..].split_once('>')?.0;
            let mut declarations = String::new();
            for name in ["itunes", "ttm"] {
                if !tag.contains(&format!("xmlns:{name}")) {
                    declarations.push_str(&format!(r#" xmlns:{name}="urn:ttml:{name}""#));
                }
            }
            repaired.insert_str(start, &declarations);
            Document::parse_with_options(&repaired, options()).ok()?
        }
        Err(_) => return None,
    };
    // Bound repeated work on malformed nested paragraphs or metadata.
    if doc.descendants().any(|node| node.ancestors().nth(32).is_some()) {
        return None;
    }
    let root = doc.root_element();
    if !root.has_tag_name("tt") {
        return None;
    }
    let body = root.children().find(|n| n.has_tag_name("body"))?;
    // Some files end with the last line, so allow a long outro but not a much shorter recording.
    if attr(body, "dur").and_then(time).is_some_and(|d| d + 30_000 < duration || d > duration + 30_000) {
        return None;
    }
    let mut extras = HashMap::<&str, Extras>::new();
    for item in root
        .children()
        .filter(|n| n.has_tag_name("head"))
        .flat_map(|head| head.descendants())
        .filter(|n| n.is_element())
    {
        let Some(id) = attr(item, "for") else { continue };
        let Some(track) =
            item.ancestors().find(|n| matches!(n.tag_name().name(), "translation" | "transliteration"))
        else {
            continue;
        };
        let lang =
            item.ancestors().take_while(|n| !n.has_tag_name("head")).find_map(|n| attr(n, "lang")).unwrap_or("");
        let entry = extras.entry(id.trim_start_matches('#')).or_default();
        let slot = if track.has_tag_name("translation") && lang.split('-').next()?.eq_ignore_ascii_case("en") {
            &mut entry.translation
        } else if track.has_tag_name("transliteration")
            && (lang.is_empty() || lang.split('-').any(|s| s.eq_ignore_ascii_case("Latn")))
        {
            &mut entry.romanization
        } else {
            continue;
        };
        let (text, _) = content(item);
        if !text.is_empty() {
            slot.get_or_insert(text);
        }
    }

    let mut lines = Vec::new();
    let mut budget = MAX_BODY;
    for p in body.descendants().filter(|n| n.has_tag_name("p")) {
        let (text, words) = content(p);
        if text.chars().all(|c| "♪♫♬♩ ".contains(c)) {
            continue;
        }
        let Some(at) = attr(p, "begin").and_then(time).or_else(|| words.first().map(|w| w.0)) else {
            continue;
        };
        if at > duration + 3000 || lines.len() >= 4096 {
            return None;
        }
        if attr(p, "end").and_then(time).is_some_and(|end| end > duration + 3000) {
            return None;
        }
        if words.iter().any(|&(t, _)| t > duration + 3000) { return None; }
        let extra = attr(p, "key").or_else(|| attr(p, "id")).and_then(|id| extras.get(id));
        let roman = extra.and_then(|e| e.romanization.as_deref()).filter(|&s| s != text);
        let english = extra.and_then(|e| e.translation.as_deref()).filter(|&s| s != text && Some(s) != roman);
        budget = budget.checked_sub(text.len() + roman.map_or(0, str::len) + english.map_or(0, str::len))?;
        lines.push(LyricLine {
            at,
            text,
            words,
            romanization: roman.map(str::to_owned),
            translation: english.map(str::to_owned),
        });
    }
    lines.sort_by_key(|line| line.at);
    if lines.is_empty() || (lines.len() > 1 && lines.first()?.at == lines.last()?.at) {
        return None;
    }
    Some(Lyrics::synced(lines, Provider::BetterLyrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_ttml_preserves_syllables_and_rejects_late_marks() {
        let xml = r#"<tt><head><transliteration><text for="a">River</text></transliteration></head>
            <body><p id="a" begin="1s"><span begin="1s">Ri</span><span begin="1500ms" end="2s">ver</span></p></body></tt>"#;
        let song = parse(xml, 5000).unwrap();
        assert_eq!(song.lines[0].words, [(1000, 0), (1500, 2), (2000, 5)]);
        assert_eq!(song.lines[0].romanization, None);
        assert!(parse(&xml.replace("2s", "20s"), 5000).is_none());
        assert!(parse("<tt><body/></tt>", 3000).is_none());
        assert!(time("NaN").is_none());
    }
}
