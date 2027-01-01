//! Vietnamese and English are inline. Other languages are compiled from UTF-8 catalogs.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

include!(concat!(env!("OUT_DIR"), "/languages.rs"));

static ACTIVE: AtomicU8 = AtomicU8::new(0);

pub fn set_english(on: bool) {
    ACTIVE.store(u8::from(on), Relaxed);
}

/// `windows` lists the languages of Windows, such as `pt-BR`, the preferred one first.
pub fn select(language: crate::config::Language, windows: impl FnOnce() -> Vec<String>) {
    use crate::config::Language;
    match language {
        Language::Auto => ACTIVE.store(of_windows(&windows()), Relaxed),
        Language::Vi => set_english(false),
        Language::En => set_english(true),
        Language::Other(i) => ACTIVE.store(i, Relaxed),
    }
}

/// Vietnamese wins wherever it is in the list: many people keep Windows in English and add Vietnamese below it.
fn of_windows(tags: &[String]) -> u8 {
    let tags: Vec<String> = tags.iter().map(|t| t.to_ascii_lowercase()).collect();
    let speaks = |tag: &str, base: &str| tag.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'));
    if tags.iter().any(|t| speaks(t, "vi")) {
        return 0;
    }
    let extra = |code: &str| LANGUAGES.iter().position(|l| l.0 == code).map(|i| i as u8 + 2);
    tags.iter().find_map(|tag| {
        if speaks(tag, "en") {
            return Some(1);
        }
        if speaks(tag, "zh") {
            let traditional = tag.split('-').any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"));
            return extra(if traditional { "zh-tw" } else { "zh-cn" });
        }
        let base = tag.split('-').next()?;
        extra(tag).or_else(|| extra(base)).or_else(|| {
            LANGUAGES.iter().position(|l| l.0.split('-').next() == Some(base)).map(|i| i as u8 + 2)
        })
    }).unwrap_or(1)
}

/// Code of the language in use, such as `vi` or `zh-tw`.
pub fn code() -> &'static str {
    match active() {
        0 => "vi",
        i => usize::from(i).checked_sub(2).and_then(|i| LANGUAGES.get(i)).map_or("en", |l| l.0),
    }
}

/// Whether the language in use writes 1,5 and not 1.5.
fn comma() -> bool {
    matches!(code(), "vi" | "tr" | "es" | "pt-br" | "fr" | "de" | "it" | "ru" | "pl" | "id")
}

pub fn decimal() -> &'static str {
    if comma() { "," } else { "." }
}

/// Goes between groups of three digits.
pub fn thousands() -> &'static str {
    match code() {
        "fr" | "ru" | "pl" => "\u{a0}",
        _ if comma() => ".",
        _ => ",",
    }
}

/// Every language as its code and its own name, in the order of [`active`].
pub fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    [("vi", "Tiếng Việt"), ("en", "English")].into_iter().chain(LANGUAGES.iter().copied())
}

/// Switch to the language with this code from [`all`].
pub fn set(code: &str) {
    if let Some(i) = all().position(|l| l.0 == code) { ACTIVE.store(i as u8, Relaxed); }
}

#[inline]
pub fn active() -> u8 {
    ACTIVE.load(Relaxed)
}

/// Use English conventions for non-text values. Dates are in [`crate::fmt`], numbers in [`decimal`].
#[inline]
pub fn english() -> bool {
    active() != 0
}

#[inline]
pub fn label(vi: &'static str, en: &'static str) -> &'static str {
    match active() {
        0 => vi,
        i if cfg!(test) || !LANGUAGES.is_empty() => lookup(i, en),
        _ => en,
    }
}

#[inline]
fn lookup(i: u8, en: &'static str) -> &'static str {
    if i == 1 { return en; }
    contextual(i, en, en)
}

pub fn contextual(i: u8, key: &'static str, en: &'static str) -> &'static str {
    let pairs = texts(i);
    pairs.binary_search_by_key(&key, |pair| pair.0).map_or(en, |at| pairs[at].1)
}

// Static tables can contain nested promoted arrays. Resolve their labels at compile time.
#[allow(dead_code)] // Used only when compiling extra tables.
pub(crate) const fn table_text(index: u8, en: &'static str) -> &'static str {
    let entries = texts(index);
    let (mut start, mut end) = (0, entries.len());
    while start < end {
        let mid = start + (end - start) / 2;
        let key = entries[mid].0.as_bytes();
        let target = en.as_bytes();
        let mut i = 0;
        while i < key.len() && i < target.len() && key[i] == target[i] { i += 1; }
        if i == key.len() && i == target.len() { return entries[mid].1; }
        if i == key.len() || (i < target.len() && key[i] < target[i]) {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    en
}

// Autoref selects the string implementation only for string literals.
pub struct Literal<T>(pub T);
pub trait Translate<T> {
    fn translate(self, index: u8) -> T;
}
impl<T: Copy> Translate<T> for &Literal<T> {
    fn translate(self, _: u8) -> T { self.0 }
}
impl Translate<&'static str> for &&Literal<&'static str> {
    fn translate(self, index: u8) -> &'static str { lookup(index, self.0) }
}

pub const HAS_EXTRA: bool = cfg!(test) || !LANGUAGES.is_empty();

/// Add an optional third literal to disambiguate a key, e.g. t!("Mở", "Open", "verb").
#[macro_export]
macro_rules! t {
    ($vi:expr, $en:literal, $context:literal $(,)?) => {{
        match $crate::lang::active() {
            0 => $vi,
            1 => $en,
            i => $crate::lang::contextual(i, concat!($en, " [", $context, "]"), $en),
        }
    }};
    ($vi:expr, $en:literal $(,)?) => {{
        match $crate::lang::active() {
            0 => $vi,
            1 => $en,
            i if $crate::lang::HAS_EXTRA => {
                use $crate::lang::Translate as _;
                (&&$crate::lang::Literal($en)).translate(i)
            }
            _ => $en,
        }
    }};
    ($vi:expr, $en:expr $(,)?) => {
        if $crate::lang::english() { $en } else { $vi }
    };
}

/// Keep the English literal as a token tree so the generated macro can match it.
/// Formatting runs only for the selected language, using Rust's own format specs.
#[macro_export]
macro_rules! tf {
    // Keep the plural as the catalog key. Only English needs this alternate format.
    ($vi:literal, $en:tt | $one:literal if $singular:expr $(, $($arg:tt)*)?) => {{
        if $crate::lang::active() == 1 && $singular {
            format!($one $(, $($arg)*)?)
        } else {
            $crate::tf!($vi, $en $(, $($arg)*)?)
        }
    }};
    ($vi:literal, $en:tt $(, $($arg:tt)*)?) => {{
        match $crate::lang::active() {
            0 => format!($vi $(, $($arg)*)?),
            index if $crate::lang::HAS_EXTRA && index > 1 => {
                #[allow(unused_macros)]
                macro_rules! translated {
                    ($pattern:literal) => { format!($pattern $(, $($arg)*)?) };
                }
                $crate::lang::translated_format!($en, index, format!($en $(, $($arg)*)?))
            }
            _ => format!($en $(, $($arg)*)?),
        }
    }};
}

/// Static tables share order and identifiers. Reading the current slice never allocates.
pub struct Table<T: 'static> {
    pub(crate) vi: &'static [T],
    pub(crate) en: &'static [T],
    pub(crate) extra: [&'static [T]; LANGUAGES.len() + cfg!(test) as usize],
}

impl<T> Table<T> {
    #[inline]
    fn current(&self) -> &'static [T] {
        if !HAS_EXTRA { return crate::t!(self.vi, self.en); }
        match active() {
            0 => self.vi,
            1 => self.en,
            #[cfg(test)]
            255 => self.extra.last().unwrap(),
            i => self.extra.get(usize::from(i - 2)).copied().unwrap_or(self.en),
        }
    }
}

impl<T> std::ops::Deref for Table<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.current()
    }
}

impl<T: Copy> IntoIterator for Table<T> {
    type Item = T;
    type IntoIter = std::iter::Copied<std::slice::Iter<'static, T>>;
    fn into_iter(self) -> Self::IntoIter {
        self.current().iter().copied()
    }
}

impl<'a, T> IntoIterator for &'a Table<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

// Declare items once so that all languages share the same structure.
macro_rules! table {
    ($label:ident, $items:expr) => {
        $crate::lang::Table {
            extra: $crate::lang::extra_tables!($label, $items),
            vi: {
                const fn $label(vi: &'static str, _: &'static str) -> &'static str { vi }
                &$items
            },
            en: {
                const fn $label(_: &'static str, en: &'static str) -> &'static str { en }
                &$items
            },
        }
    };
}
pub(crate) use table;

#[test]
fn auto_follows_the_languages_of_windows() {
    let pick = |tags: &[&str]| match of_windows(&tags.iter().map(|t| t.to_string()).collect::<Vec<_>>()) {
        0 => "vi",
        1 => "en",
        i => LANGUAGES[usize::from(i) - 2].0,
    };
    assert_eq!(pick(&["en-US", "vi-VN"]), "vi");
    assert_eq!(pick(&["en-GB", "tr-TR"]), "en");
    assert_eq!(pick(&["tr-TR", "en-US"]), "tr");
    assert_eq!(pick(&["zh-Hans-CN"]), "zh-cn");
    assert_eq!(pick(&["xx-XX", "tr"]), "tr");
    assert_eq!(pick(&["vix"]), "en");
    assert_eq!(pick(&[]), "en");
    let has = |code: &str| LANGUAGES.iter().any(|l| l.0 == code);
    for (tag, code) in [("zh-Hant-TW", "zh-tw"), ("zh-HK", "zh-tw"), ("pt-PT", "pt-br"), ("es-MX", "es")] {
        if has(code) { assert_eq!(pick(&[tag]), code); }
    }
}

#[test]
fn both_languages_side_by_side() {
    let n = 5;
    let read = || (t!("Đang tải", "Loading"), tf!("Còn {n} phút", "{n} min left"), tf!("{} trên {}", "{1} of {0}", 1, 2));
    assert_eq!(read(), ("Đang tải", "Còn 5 phút".into(), "1 trên 2".into()));
}

#[test]
fn switch_language_and_search() {
    // Cờ dùng chung, chạy riêng để không đổi ngôn ngữ của các bài khác.
    if std::env::var_os("PILUNE_LANG_TEST").is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lang::switch_language_and_search"])
            .env("PILUNE_LANG_TEST", "1")
            .status().unwrap();
        assert!(result.success());
        return;
    }
    use crate::{data::Clock, fmt, settings, widget};
    ACTIVE.store(255, Relaxed);
    let name = "A";
    assert_eq!(t!("Đang tải", "Loading"), "Ŀöáđïñğáéí");
    assert_eq!(t!("Thiếu", "Missing"), "Missing");
    assert_eq!(t!("Đang tải", "Loading", "cargo"), "Çáŕğöáéíöü");
    assert_eq!(t!("Đang tải", "Loading", "other"), "Loading");
    assert_eq!(t!(1, 2), 2);
    assert_eq!(t!(',', '.'), '.');
    assert_eq!(tf!("{name}: {:.1}", "{name}: {:.1}", 1.25), "Ļöñğ 1.2 · A");
    assert_eq!(tf!("Còn {name}", "Left {name}"), "Left A");
    assert_eq!(widget::find("clipboard").unwrap().name, "Çļïþƀöáŕđáéíó");
    assert_eq!(fmt::group_thousands("1234567"), "1,234,567");
    assert!(settings::search("Çļïþƀöáŕđáéíó").iter().any(|i| i.id == "clipboard"));
    let day = Clock { weekday: 5, year: 2026, month: 12, day: 26, ..Default::default() };
    for (code, date, number) in [
        ("de", "Sa, 26. Dez.", "1.234.567"), ("fr", "sam. 26 déc.", "1\u{a0}234\u{a0}567"),
        ("ja", "12月26日（土）", "1,234,567"), ("ko", "12월 26일(토)", "1,234,567"), ("es", "sáb, 26 dic", "1.234.567"),
    ] {
        set(code);
        assert_eq!((fmt::date(&day).as_str(), fmt::group_thousands("1234567").as_str()), (date, number), "{code}");
    }
    for english in [true, false] {
        set_english(english);
        assert_eq!(widget::find("clipboard").unwrap().name, if english { "Clipboard" } else { "Kho tạm" });
        for q in ["Clipboard", "Kho tạm"] {
            assert!(settings::search(q).iter().any(|i| i.id == "clipboard"));
        }
        let clock = Clock { weekday: 0, month: 12, day: 26, ..Default::default() };
        let src = crate::search::Source {
            apps: &[], repos: &[], pinned: &[], hidden: &[], uses: &[], plugins: &[], now: 0, clock,
        };
        use crate::search::{Found, Setting, find};
        for q in ["Clipboard", "kho tam"] {
            assert!(find(q, &src).contains(&Found::Widget("clipboard")));
        }
        for q in ["Free up RAM", "Dọn RAM"] {
            assert!(find(q, &src).contains(&Found::Setting(Setting::CleanRam)));
        }
        let page = &crate::windows_pages::PAGES[0];
        assert_eq!(page.name(), if english { page.en } else { page.vi });
        for q in [page.name(), page.alternate_name()] {
            assert!(find(q, &src).contains(&Found::WindowsPage(0)));
        }
        for q in ["Nhật Bản", "Japan"] {
            assert!(widget::zones::search(q, &[]).iter().any(|city| city.name == "Tokyo"));
        }
        let mut app = crate::app::App::new(Default::default(), Default::default());
        app.clock = clock;
        app.config.clock.weekday = true;
        app.config.clock.date = crate::config::DateStyle::Text;
        assert_eq!(app.bar_date(), if english { "Mon, Dec 26" } else { "T2 26 thg 12" });
        assert_eq!(fmt::group_thousands("1234567"), if english { "1,234,567" } else { "1.234.567" });
        let amount = if english { "1.234" } else { "1,234" };
        assert_eq!(widget::online::money::parse_amount(amount), Some(1.234));
        assert_eq!(widget::online::money::fmt_amount(1.234), amount);
        assert_eq!(fmt::date(&clock), if english { "Mon, Dec 26" } else { "Thứ 2, 26 tháng 12" });
        assert_eq!(fmt::bytes(3 << 29), if english { "1.5 GB" } else { "1,5 GB" });
    }
}
