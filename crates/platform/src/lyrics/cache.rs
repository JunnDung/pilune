//! A bounded local cache. Each slot holds at most one verified track.
use pilune_core::lyrics::{LyricLine, Lyrics, Provider, TrackKey};
use std::{fs, path::{Path, PathBuf}, time::Duration};

const LIMIT: usize = 512 * 1024;
const SLOTS: u64 = 64;

fn slot(dir: &Path, key: &TrackKey) -> PathBuf {
    dir.join(format!("{}.json", key.id() % SLOTS))
}

type Entry = (TrackKey, Option<(Provider, bool, Vec<LyricLine>)>);

pub(super) fn read(dir: &Path, key: &TrackKey) -> Option<Option<Lyrics>> {
    use std::io::Read;
    let file = fs::File::open(slot(dir, key)).ok()?;
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT { return None; }
    let (saved, value): Entry = serde_json::from_slice(&bytes).ok()?;
    if &saved != key { return None; }
    let Some((provider, plain, lines)) = value else {
        return (age < Duration::from_secs(900)).then_some(None);
    };
    if age >= Duration::from_secs(7 * 86400) || lines.is_empty() || lines.len() > 4096
        || !lines.is_sorted_by_key(|line| line.at)
        || lines.iter().any(|l| !l.words.is_sorted_by_key(|w| w.0)
            || !l.words.is_sorted_by_key(|w| w.1)
            || l.words.last().is_some_and(|w| w.1 > l.text.chars().count()))
    {
        return None;
    }
    let mut song = Lyrics::synced(lines, provider);
    song.plain = plain;
    Some(Some(song))
}

pub(super) fn save(dir: &Path, key: &TrackKey, value: Option<&Lyrics>) {
    let entry = (key, value.map(|l| (l.provider, l.plain, &l.lines)));
    if let Ok(bytes) = serde_json::to_vec(&entry)
        && bytes.len() <= LIMIT && fs::create_dir_all(dir).is_ok()
    {
        let _ = crate::files::write_atomic(&slot(dir, key), &bytes);
    }
}

#[test]
fn hit_miss_collision_and_damage() {
    let d = std::env::temp_dir().join(format!("pilune-lyrics-test-{}", std::process::id()));
    fs::create_dir(&d).unwrap();
    let mut key = TrackKey { title: "Test".into(), artist: "A".into(), duration_s: 60, album: String::new() };
    let file = slot(&d, &key);
    save(&d, &key, None);
    assert_eq!(read(&d, &key), Some(None));
    let song = pilune_core::lyrics::parse_lrc("[00:02]Paper moon");
    save(&d, &key, Some(&song));
    assert_eq!(read(&d, &key), Some(Some(song.clone())));
    let mut damaged = song;
    for marks in [vec![(2000, 0), (2100, 99), (2200, 4)], vec![(2000, 3), (2100, 1)]] {
        damaged.lines[0].words = marks;
        save(&d, &key, Some(&damaged));
        assert!(read(&d, &key).is_none(), "invalid word offsets were accepted");
    }
    loop {
        key.duration_s += 1;
        if file == slot(&d, &key) { break; }
    }
    assert!(read(&d, &key).is_none());
    fs::write(&file, b"{").unwrap();
    assert!(read(&d, &key).is_none());
    fs::remove_file(file).unwrap();
    fs::remove_dir(d).unwrap();
}

#[test]
#[ignore = "Compare parsing a synthetic LRC response with reading a disk hit"]
fn lyrics_cache_cost() {
    use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
    let d = std::env::temp_dir().join(format!("pilune-lyrics-bench-{}", std::process::id()));
    fs::create_dir(&d).unwrap();
    let key = TrackKey { title: "Test".into(), artist: "A".into(), duration_s: 300, album: String::new() };
    let lrc = (0..150).map(|i| format!("[{:02}:{:02}]Paper boats and evening clouds\n", i / 30, i % 30 * 2)).collect::<String>();
    save(&d, &key, Some(&pilune_core::lyrics::parse_lrc(&lrc)));
    let cycles = || {
        let mut n = 0;
        // SAFETY: Query only the test thread.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
        n
    };
    for cached in [false, true, false, true, false, true] {
        let start = cycles();
        for _ in 0..100 {
            let song = if cached { read(&d, &key).unwrap().unwrap() } else { pilune_core::lyrics::parse_lrc(&lrc) };
            std::hint::black_box(song);
        }
        eprintln!("cached={cached} cycles={} private={}", (cycles()-start)/100, crate::snap::process_memory_bytes().0);
    }
    fs::remove_file(slot(&d, &key)).unwrap();
    fs::remove_dir(d).unwrap();
}
