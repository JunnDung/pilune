//! Discord on the Pill page: the switch, the state of the connection, and the guide that sets it up.
use super::*;
use pilune_core::config::DiscordConfig;
use pilune_core::discord::{Fault, Link};
use pilune_core::msg::{Nav, Sys};
use pilune_core::settings::discord::Do as Discord;

const PORTAL: &str = "https://discord.com/developers/applications";
/// Opens the dialog that makes the app right away.
const NEW_APP: &str = "https://discord.com/developers/applications?new_application=true";
const REDIRECT: &str = "http://127.0.0.1";

fn action(what: Discord) -> Action {
    act(Do::Discord(what))
}

fn warning(msg: &str) -> N {
    let style = TextStyle { lines: 4, ..TextStyle::new(13.0, 500) };
    line(vec![icon("f-warning", 16.0).color(WARN), Node::new(Kind::Text(msg.into(), style)).color(WARN).grow()])
}

pub(super) fn rows(cx: &Cx) -> Vec<N> {
    let on = cx.app.config.discord.enabled;
    let title = (spec(214).title)();
    let about = t!(
        "Hiện avatar trên thanh, rê vào để chỉnh mic và âm lượng",
        "Avatars on the bar. Point at them for voice controls"
    );
    let mut rows = vec![setting(title, about, onoff(cx, title, on, action(Discord::Toggle(!on))))];
    rows.push(card_note(t!("Chỉ chủ ứng dụng và người thử nghiệm được mời mới có thể đăng nhập. Discord có thể từ chối quyền RPC.", "Only the app owner and invited testers can sign in. Discord may deny RPC access.")));
    if !on {
        return rows;
    }
    let guide = |label| button(label, action(Discord::ShowGuide));
    let leave = button(t!("Ngắt kết nối", "Disconnect"), action(Discord::Disconnect));
    let state = match &cx.app.discord.link {
        Link::Ready { account, .. } => setting(account, if cx.app.discord.read_only { t!("Chỉ xem", "View only") } else { t!("Đã kết nối", "Connected") }, leave),
        Link::NeedsSignIn => setting(
            t!("Cần đăng nhập", "Sign-in needed"),
            t!("Discord không còn nhận lần đăng nhập trước", "Discord no longer accepts the last sign-in"),
            guide(t!("Đăng nhập", "Sign in")),
        ),
        Link::Failed(fault) => {
            rows.push(warning(&fault.text()));
            line(vec![space(), guide(t!("Mở hướng dẫn", "Open the guide"))]).h(Len::Px(44.0))
        }
        Link::WaitingForDiscord => {
            setting(t!("Đang chờ Discord", "Waiting for Discord"), t!("Mở Discord là tự kết nối", "Connects once Discord is open"), leave)
        }
        Link::Connecting | Link::Off => setting(t!("Đang kết nối…", "Connecting…"), "", leave),
    };
    rows.push(state);
    rows
}

fn step(num: &str, title: &str, detail: &str, right: Option<N>) -> N {
    let badge = row([text(num, 13.0, 600)]).center().size(24.0, 24.0).radius(12.0).bg(CHIP);
    let mut kids = vec![badge, words(title, detail)];
    kids.extend(right);
    line(kids).h(Len::Px(56.0))
}

fn open(label: &str, url: String) -> N {
    row([text(label, 13.0, 600), icon("f-open", 14.0)])
        .gap(7.0)
        .center()
        .pad(11.0, 0.0, 11.0, 0.0)
        .h(Len::Px(32.0))
        .radius(9.0)
        .bg(CHIP)
        .hover(CHIP_HOVER)
        .button(label, Action::Url(url))
}

fn id_field(s: &Settings) -> N {
    let input = Node::new(Kind::Input {
        hint: t!("Dán Application ID, chỉ có chữ số", "Paste the Application ID, digits only").into(),
        style: TextStyle::new(14.0, 500),
        secret: false,
        make: |_| action(Discord::Connect),
        live: Some(Live {
            value: s.discord.client_id.clone(),
            turn: s.turn,
            typed: |v| action(Discord::ClientId(v)),
            nav: |key| matches!(key, Nav::Enter { .. }).then(|| action(Discord::Connect)),
        }),
    })
    .grow()
    .key(Key::of("discord-id"), Motion::Jump);
    let boxed = row([input]).grow().h(Len::Px(36.0)).pad(12.0, 0.0, 12.0, 0.0).bg(BLACK.alpha(0.35)).radius(9.0);
    line(vec![Node::new(Kind::Space).size(24.0, 1.0), boxed]).h(Len::Px(50.0))
}

pub(super) fn guide(cx: &Cx, s: &Settings) -> Vec<N> {
    let w = &s.discord;
    let busy = w.pending.is_some();
    let id = w.client_id.trim();
    let valid = DiscordConfig::valid_client_id(id);
    let back = if busy { t!("Huỷ", "Cancel") } else { t!("Quay lại", "Back") };
    let header = row([icon("f-chevron-left", 13.0), text(back, 14.0, 600)])
        .gap(8.0)
        .center()
        .pad(9.0, 0.0, 10.0, 0.0)
        .h(Len::Px(34.0))
        .radius(9.0)
        .hover(CHIP)
        .button(back, act(Do::Escape));

    let mut rows = vec![
        step(
            "1",
            t!("Tạo app Discord", "Create a Discord app"),
            t!("Đặt tên Pilune. Dùng đúng tài khoản đang mở trong Discord", "Name it Pilune. Use the account that is open in Discord"),
            Some(open(t!("Mở trang Discord", "Open Discord site"), NEW_APP.into())),
        ),
        step(
            "2",
            t!("Chép Application ID", "Copy the Application ID"),
            t!("Ở trang General Information. Chép xong quay lại đây là tự điền", "On General Information. Come back after copying and it fills in"),
            None,
        ),
        id_field(s),
    ];
    if !id.is_empty() && !valid || w.error == Some(Fault::BadClientId) {
        rows.push(warning(t!("Application ID gồm 17 đến 20 chữ số. Chép lại ở bước 2.", "An Application ID has 17 to 20 digits. Copy it again in step 2.")));
    }
    let page = t!("Mở trang OAuth2", "Open OAuth2 page");
    // Without the id there is no page to open yet.
    let page = if valid {
        open(page, format!("{PORTAL}/{id}/oauth2"))
    } else {
        open(page, String::new()).inert().opacity(0.4)
    };
    rows.extend([
        step(
            "3",
            t!("Bật Public Client", "Turn on Public Client"),
            t!("Ở trang OAuth2 của app", "On the OAuth2 page of the app"),
            Some(page),
        ),
        step(
            "4",
            t!("Thêm địa chỉ này vào Redirects, rồi lưu", "Add this address under Redirects, then save"),
            REDIRECT,
            Some(button(t!("Chép", "Copy"), Action::Copy(REDIRECT.into()))),
        ),
    ]);
    if !busy {
        let title = t!("Cho phép điều khiển thoại", "Allow voice controls");
        rows.push(setting(title, "rpc.voice.write", onoff(cx, title, w.controls, action(Discord::Controls(!w.controls)))));
    }
    let (detail, right) = if busy {
        let detail = if w.account.is_empty() {
            t!("Bấm Authorize trong cửa sổ Discord", "Choose Authorize in the Discord window").into()
        } else {
            tf!("Bấm Authorize trong Discord của {}", "Choose Authorize in Discord, open as {}", w.account)
        };
        let show = button(t!("Hiện Discord", "Show Discord"), Action::Sys(Sys::Discord));
        (detail, row([show, button(t!("Huỷ", "Cancel"), action(Discord::CancelAttempt))]).gap(8.0))
    } else {
        let label = t!("Kết nối", "Connect");
        let main = row([text(label, 14.0, 600).color(BLACK)])
            .center()
            .h(Len::Px(36.0))
            .pad(16.0, 0.0, 16.0, 0.0)
            .bg(cx.theme().accent)
            .radius(10.0);
        let main = if valid { main.button(label, action(Discord::Connect)) } else { main.opacity(0.4) };
        (t!("Discord phải đang mở trên máy này", "Discord must be open on this PC").into(), main)
    };
    rows.push(step("5", t!("Kết nối và đồng ý trong Discord", "Connect and agree in Discord"), &detail, Some(right)));
    if let Some(fault) = w.error.filter(|f| *f != Fault::BadClientId) {
        if fault == Fault::NoAccess {
            if w.account.is_empty() {
                rows.push(warning(&fault.text()));
            } else {
                let who = tf!("Discord đang mở tài khoản {}.", "Discord is open as {}.", w.account);
                rows.push(warning(&format!("{who} {}", fault.text())));
            }
            let page = open(t!("Mở trang app", "Open the app's page"), format!("{PORTAL}/{id}/information"));
            rows.push(line(vec![space(), page]).h(Len::Px(44.0)));
        } else {
            rows.push(warning(&fault.text()));
        }
    }
    vec![
        row([header]).h(Len::Px(52.0)),
        group("Discord", rows),
        note(t!("Pilune không cần Client Secret. Đừng dán nó vào đâu cả.", "Pilune does not need the Client Secret. Do not paste it anywhere."))
            .pad(4.0, 0.0, 4.0, 20.0),
    ]
}
