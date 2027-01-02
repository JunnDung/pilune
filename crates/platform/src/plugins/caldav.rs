// SPDX-License-Identifier: GPL-3.0-only
// Adapted from fursonek/Smooth by the Smooth contributors. Modified for Pilune in 2027.
//! Read-only CalDAV, adapted from fursonek/Smooth (GPL-3.0).
use super::{HTTP_LIMIT, HTTP_TIMEOUT, connection_error, mcp_error, service_error};
use crate::{
    http,
    widgets::calendar::{tz_local_to_unix, unix_to_local_host},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use pilune_core::{
    t,
    widget::{ics, time},
};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const D: &str = "DAV:";
const C: &str = "urn:ietf:params:xml:ns:caldav";
const DAYS: i64 = 7;

type Fields = BTreeMap<String, String>;

pub(super) fn owner(cfg: &Fields) -> Option<String> {
    let identity = json!(["CalDAV", cfg.get("server")?, cfg.get("user")?]);
    let hash = crate::google::sha256(identity.to_string().as_bytes())?;
    let tag: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("caldav~{tag}"))
}

fn validate_url(url: &str) -> Result<String, String> {
    if url.len() <= 8192 && url.starts_with("https://")
        && !url.contains(['#', '\\'])
        && !url.contains(char::is_whitespace)
        && !url.contains(char::is_control)
        && let Ok(parsed) = http::parse_url(url)
    {
        return Ok(format!("https://{}", parsed.host_display()));
    }
    Err(t!("địa chỉ không hợp lệ", "Invalid URL").into())
}

fn within(origin: &str, href: &str) -> Option<String> {
    if href.is_empty() || href.trim() != href { return None; }
    let url = if href.starts_with('/') && !href.starts_with("//") {
        format!("{origin}{href}")
    } else {
        href.to_owned()
    };
    validate_url(&url).ok()?.eq_ignore_ascii_case(origin).then_some(url)
}

const PROPERTIES: &str = r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop>
<d:current-user-principal/><c:calendar-home-set/><d:resourcetype/><d:displayname/><c:supported-calendar-component-set/>
</d:prop></d:propfind>"#;

fn query(today: i64) -> String {
    // Pad the UTC bounds for floating dates and time zones. The ICS reader trims to local days.
    let utc = |day| {
        let (y, m, d) = time::date_of(day);
        format!("{y:04}{m:02}{d:02}T000000Z")
    };
    format!(
        r#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
<d:prop><c:calendar-data/></d:prop>
<c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT">
<c:time-range start="{}" end="{}"/>
</c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        utc(today - ics::WINDOW_BEFORE_DAYS - 2),
        utc(today + ics::WINDOW_AFTER_DAYS + 2)
    )
}

fn parse(xml: &str) -> Result<Document<'_>, String> {
    let doc = Document::parse_with_options(
        xml.trim_start_matches('\u{feff}'),
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| mcp_error())?;
    let root = doc.root_element();
    if !root.has_tag_name((D, "multistatus")) || root.children().any(|n| n.is_element() && !n.has_tag_name((D, "response"))) {
        return Err(mcp_error().into());
    }
    Ok(doc)
}

fn props<'a>(response: Node<'a, 'a>) -> impl Iterator<Item = Node<'a, 'a>> {
    response.children().filter(|n| n.has_tag_name((D, "propstat"))).filter_map(|s| {
        let status = s.children().find(|n| n.has_tag_name((D, "status")))?.text()?;
        if status.split_whitespace().nth(1)? != "200" {
            return None;
        }
        s.children().find(|n| n.has_tag_name((D, "prop")))
    })
}

fn collection(url: String, response: Option<Node<'_, '_>>) -> (String, String) {
    let name = response
        .into_iter()
        .flat_map(props)
        .flat_map(|p| p.children())
        .find(|n| n.has_tag_name((D, "displayname")))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            url.split('?')
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("CalDAV")
        });
    let name = name.chars().filter(|c| !c.is_control()).take(120).collect();
    (url, name)
}

fn discover(url: &str, origin: &str, mut fetch: impl FnMut(&str, &str) -> Result<String, String>) -> Result<Vec<(String, String)>, String> {
    let mut at = url.to_owned();
    for _ in 0..2 {
        let xml = fetch(&at, "0")?;
        if xml.is_empty() {
            return Ok(vec![collection(url.to_owned(), None)]);
        }
        let doc = parse(&xml)?;
        let response = doc.root_element().first_element_child().ok_or_else(mcp_error)?;
        if props(response).any(|p| p.descendants().any(|n| n.has_tag_name((C, "calendar")))) {
            return Ok(vec![collection(at, Some(response))]);
        }
        let link = |tag: (&str, &str)| {
            props(response)
                .flat_map(|p| p.children())
                .filter(|n| n.has_tag_name(tag))
                .flat_map(|n| n.children())
                .filter(|h| h.has_tag_name((D, "href")))
                .find_map(|h| within(origin, h.text()?))
        };
        if let Some(home) = link((C, "calendar-home-set")) {
            at = home;
            break;
        }
        let Some(principal) = link((D, "current-user-principal")).filter(|p| *p != at) else {
            break;
        };
        at = principal;
    }
    let xml = fetch(&at, "1")?;
    if xml.is_empty() {
        return Ok(vec![collection(url.to_owned(), None)]);
    }
    let doc = parse(&xml)?;
    let mut calendars = Vec::new();
    for r in doc.root_element().children().filter(Node::is_element) {
        let fields = || props(r).flat_map(|p| p.children());
        if !fields().any(|p| p.has_tag_name((D, "resourcetype")) && p.children().any(|n| n.has_tag_name((C, "calendar")))) {
            continue;
        }
        if fields().any(|p| {
            p.has_tag_name((C, "supported-calendar-component-set")) && !p.children().any(|n| n.attribute("name") == Some("VEVENT"))
        }) {
            continue;
        }
        if let Some(href) = r.children().find(|n| n.has_tag_name((D, "href"))).and_then(|n| n.text())
            && let Some(link) = within(origin, href)
            && !calendars.iter().any(|(url, _)| url == &link)
        {
            if calendars.len() >= 128 { return Err(mcp_error().into()); }
            calendars.push(collection(link, Some(r)));
        }
    }
    Ok(calendars)
}

fn events(xml: &str, today: i64, source: &str) -> Result<Vec<ics::CalendarEvent>, String> {
    let doc = parse(xml)?;
    let mut items = Vec::new();
    for r in doc.root_element().children().filter(Node::is_element) {
        let data = props(r)
            .flat_map(|p| p.children())
            .find(|n| n.has_tag_name((C, "calendar-data")))
            .and_then(|n| n.text())
            .ok_or_else(mcp_error)?
            .trim();
        if !data.starts_with("BEGIN:VCALENDAR")
            || !data.contains("BEGIN:VEVENT")
            || !data.contains("END:VEVENT")
            || !data.ends_with("END:VCALENDAR")
        {
            return Err(mcp_error().into());
        }
        if data.len() > 512 * 1024 || data.matches("BEGIN:VEVENT").count() > 512 { return Err(mcp_error().into()); }
        items.extend(ics::parse_and_expand(data, source, today, &tz_local_to_unix, &unix_to_local_host));
        if items.len() > 10_000 { return Err(mcp_error().into()); }
    }
    Ok(items)
}

fn sync(
    cfg: &Fields,
    calendars: Vec<(String, String)>,
    today: i64,
    mut report: impl FnMut(&str) -> Result<String, String>,
) -> Result<Vec<time::DavCalendar>, String> {
    let account = owner(cfg).ok_or_else(mcp_error)?;
    let excluded = cfg.get("excluded").map_or("", String::as_str);
    calendars
        .into_iter()
        .map(|(url, name)| {
            let hash = crate::google::sha256(format!("{account}/{url}").as_bytes()).ok_or_else(mcp_error)?;
            let id: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
            let mut calendar = time::DavCalendar {
                id,
                name,
                events: Vec::new(),
                error: None,
            };
            if !excluded.split_whitespace().any(|s| s == calendar.id) {
                match report(&url).and_then(|xml| events(&xml, today, &calendar.name)) {
                    Ok(items) => calendar.events = items,
                    Err(reason) => calendar.error = Some(reason),
                }
            }
            Ok(calendar)
        })
        .collect()
}

pub(super) fn read(cfg: &Fields, secrets: &Fields, now: i64, snapshot: &mut Option<time::Data>) -> Result<Map<String, Value>, String> {
    let url = cfg.get("server").ok_or_else(mcp_error)?;
    let origin = validate_url(url)?;
    let user = cfg.get("user").ok_or_else(mcp_error)?;
    let password = secrets.get("password").ok_or_else(mcp_error)?;
    if owner(cfg).is_none()
        || user.is_empty()
        || user.contains(':')
        || user.contains(char::is_control)
        || password.is_empty()
        || password.contains(char::is_control)
    {
        return Err(service_error(401, &Value::Null));
    }
    let auth = format!("Basic {}", STANDARD.encode(format!("{user}:{password}")));
    let started = std::time::Instant::now();
    let mut budget = HTTP_LIMIT;
    let mut send = |method: &str, target: &str, depth: &str, body: &str| {
        let headers = [
            ("Authorization", auth.as_str()),
            ("Depth", depth),
            ("Content-Type", "application/xml; charset=utf-8"),
        ];
        if budget == 0 { return Err(mcp_error().into()); }
        let remaining = HTTP_TIMEOUT.checked_sub(started.elapsed()).ok_or_else(mcp_error)?;
        let reply = http::send(
            method,
            target,
            &headers,
            Some(body.as_bytes()),
            budget,
            remaining,
            http::Redirects::Never,
        )
        .map_err(connection_error)?;
        budget = budget.checked_sub(reply.body.len()).ok_or_else(mcp_error)?;
        if method == "PROPFIND" && matches!(reply.status, 405 | 501) {
            return Ok(String::new());
        }
        if reply.status != 207 {
            return Err(service_error(reply.status, &Value::Null));
        }
        String::from_utf8(reply.body).map_err(|_| mcp_error().to_owned())
    };
    let today = unix_to_local_host(now).0;
    let body = query(today);
    // Some collections only implement REPORT. Fall back only to the URL entered by the user.
    let mut calendars = discover(url, &origin, |at, depth| send("PROPFIND", at, depth, PROPERTIES))?;
    if calendars.is_empty() {
        calendars.push(collection(url.clone(), None));
    }
    let calendars = sync(cfg, calendars, today, |at| send("REPORT", at, "1", &body))?;
    if calendars.iter().all(|c| c.error.is_some())
        && let Some(reason) = calendars.first().and_then(|c| c.error.as_ref())
    {
        return Err(reason.clone());
    }
    let mut all: Vec<_> = calendars
        .iter()
        .flat_map(|c| &c.events)
        .filter(|e| {
            e.start_day < today + DAYS
                && if e.all_day {
                    e.end_day > today
                } else {
                    e.end_unix.max(e.start_unix) >= now
                }
        })
        .collect();
    all.sort_by_key(|e| e.start_unix);
    let rows = all
        .into_iter()
        .map(|e| {
            let (y, m, d) = time::date_of(e.start_day);
            let (hh, mm) = e.start_hm;
            let time = if e.all_day {
                t!("Cả ngày", "All day").into()
            } else {
                format!("{hh:02}:{mm:02}")
            };
            json!({"title":e.title, "date":format!("{d:02}.{m:02}.{y}"), "time":time})
        })
        .collect();
    *snapshot = Some(time::Data::CalDav(calendars));
    Ok(Map::from_iter([("events".into(), Value::Array(rows))]))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(href: &str, property: &str) -> String {
        format!(
            r#"<d:response><d:href>{href}</d:href><d:propstat><d:status>HTTP/1.1 200 OK</d:status><d:prop>{property}</d:prop></d:propstat></d:response>"#
        )
    }
    fn xml(s: &str) -> String {
        format!(r#"<d:multistatus xmlns:d="DAV:" xmlns:c="{C}">{s}</d:multistatus>"#)
    }
    #[test]
    fn discovery_keeps_the_authority_and_only_event_collections() {
        let origin = "https://cloud.example.org:443";
        let list = discover(origin, origin, |url, depth| {
            let item = "<d:resourcetype><c:calendar/></d:resourcetype>";
            Ok(xml(&match depth {
                "0" if url == origin => response("/", "<d:current-user-principal><d:href>/me/</d:href></d:current-user-principal>"),
                "0" => response("/me/", "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>"),
                _ => {
                    assert_eq!(url, "https://cloud.example.org:443/home/");
                    response("/events/", &format!("{item}<d:displayname>Work &amp; study</d:displayname>"))
                        + &response("https://other.invalid/", item)
                        + &response(
                            "/tasks/",
                            &format!(
                                "{item}<c:supported-calendar-component-set><c:comp name='VTODO'/></c:supported-calendar-component-set>"
                            ),
                        )
                }
            }))
        })
        .unwrap();
        assert_eq!(list, [("https://cloud.example.org:443/events/".into(), "Work & study".into())]);
        let mut cfg = Fields::from([("server".into(), origin.into()), ("user".into(), "alice".into())]);
        let mut both = list.clone();
        both.push((format!("{origin}/other/"), "Other".into()));
        let first = sync(&cfg, both, 0, |url| {
            if url.ends_with("/other/") {
                Err("offline".into())
            } else {
                Ok(xml(""))
            }
        })
        .unwrap();
        assert_eq!(first[0].error, None);
        assert_eq!(first[1].error.as_deref(), Some("offline"));
        cfg.insert("excluded".into(), first[0].id.clone());
        let next = sync(&cfg, list, 0, |_| panic!("excluded calendar fetched")).unwrap();
        assert_eq!(next[0].name, "Work & study");
        for bad in [
            "http://cloud.example.org:443/",
            "//other.invalid/",
            "/calendar/\r\n",
            "https://user@cloud.example.org:443/",
            "/a\\b",
            "https://cloud.example.org:123/",
        ] {
            assert!(within(origin, bad).is_none());
        }
    }
    #[test]
    fn scopes_password_to_account_and_url() {
        let mut cfg = Fields::from([("server".into(), "https://a.example/".into()), ("user".into(), "alice".into())]);
        let key = owner(&cfg).unwrap();
        cfg.insert("user".into(), "bob".into());
        assert_ne!(key, owner(&cfg).unwrap());
        cfg.insert("user".into(), "alice".into());
        cfg.insert("server".into(), "https://b.example/".into());
        assert_ne!(key, owner(&cfg).unwrap());
    }
    #[test]
    fn calendar_report_expands_recurrences_and_rejects_bad_data() {
        let today = time::day_number(2027, 1, 1);
        assert!(query(today).contains("20261129T000000Z"));
        let data = "<c:calendar-data>BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nSUMMARY:Call &amp; lunch\nDTSTART;VALUE=DATE:20270102\nRRULE:FREQ=DAILY;COUNT=2\nEND:VEVENT\nEND:VCALENDAR</c:calendar-data>";
        let good = xml(&response("/day", data));
        let result = events(&good, today, "Work").unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].source, "Work");
        assert_eq!(result[0].title, "Call & lunch");
        assert!(events(&good.replace("200 OK", "404 Not Found"), today, "Work").is_err());
        assert!(events(&format!("<!DOCTYPE x [<!ENTITY x 'test'>]>{good}"), today, "Work").is_err());
        assert!(events(&xml(""), today, "Work").unwrap().is_empty());
    }
}
