//! Trình thêm hòm thư. Giữ bản nhập khi kiểm tra thất bại, bỏ khi rời trang.
use super::{Ask, Effect, Settings};
use crate::config::MailConfig;
use crate::data::Secret;
use crate::t;
use crate::widget::mail::{self, ParseBox, Security};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Gmail,
    Outlook,
    ICloud,
    Yahoo,
    Other,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook / Hotmail",
            Self::ICloud => "iCloud",
            Self::Yahoo => "Yahoo",
            Self::Other => t!("Khác", "Other"),
        }
    }

    pub fn server(self) -> Option<&'static str> {
        match self {
            Self::Gmail => Some("imap.gmail.com"),
            Self::ICloud => Some("imap.mail.me.com"),
            Self::Yahoo => Some("imap.mail.yahoo.com"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    List,
    Choose,
    Web(Provider),
    Form(Provider),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wizard {
    pub step: Step,
    pub email: String,
    pub password: Secret,
    pub host: Option<String>,
    pub port: String,
    pub security: Security,
    pub login: String,
    pub original: Option<String>,
    pub pending: Option<u64>,
    pub error: Option<&'static str>,
    pub reveal_list: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Accounts,
    Add,
    Choose(Provider),
    Retry(String),
    Remove(String),
    Fallback,
    Manual,
    Email(String),
    Password(Secret),
    Host(String),
    Port(String),
    Security(Security),
    Login(String),
    Submit,
    Done(u64, Result<(), Failure>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Host,
    Message(&'static str),
}

impl From<&'static str> for Failure {
    fn from(message: &'static str) -> Self {
        Self::Message(message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Web(Provider, Option<String>),
    Imap { email: String, password: Secret, server: Option<String>, replace: Option<String> },
    Remove(String),
}

fn preset_form(spec: &mail::BoxSpec) -> Option<Provider> {
    if mail::is_manual_server(spec) {
        return None;
    }
    match spec.host.as_str() {
        mail::GOOGLE => Some(Provider::Gmail),
        "imap.gmail.com" => Some(Provider::Gmail),
        "imap.mail.me.com" => Some(Provider::ICloud),
        "imap.mail.yahoo.com" => Some(Provider::Yahoo),
        _ => None,
    }
}

fn fill_manual_from_spec(wizard: &mut Wizard, spec: &mail::BoxSpec) {
    let (name, port) = spec.endpoint().unwrap_or((spec.host.as_str(), spec.security.default_port()));
    wizard.host = Some(name.to_string());
    wizard.port = if port == spec.security.default_port() {
        String::new()
    } else {
        port.to_string()
    };
    wizard.security = spec.security;
    wizard.login = spec.login.clone().unwrap_or_default();
}

impl Settings {
    pub(super) fn cancel_mail(&mut self, fx: &mut Vec<Effect>) {
        if let Some(id) = self.mail.pending.take() {
            fx.push(Effect::Settings(Ask::CancelMail(id)));
        }
    }

    pub(super) fn mail_back(&mut self, config: &MailConfig, fx: &mut Vec<Effect>) {
        if self.mail.pending.is_some() {
            self.cancel_mail(fx);
            return;
        }
        self.back = true;
        let m = &mut self.mail;
        if m.step == Step::Form(Provider::Other) && m.host.is_some() && m.original.is_none() {
            m.host = None;
            m.port.clear();
            m.security = Security::Tls;
            m.login.clear();
            m.error = None;
        } else if m.step == Step::Form(Provider::Gmail)
            && config.google().is_some()
            && m.original.as_deref().is_none_or(|e| e.ends_with(mail::GOOGLE))
        {
            m.step = Step::Web(Provider::Gmail);
            m.password = Secret::default();
            m.error = None;
        } else {
            let step = if m.step == Step::Choose || m.original.is_some() { Step::List } else { Step::Choose };
            *m = Wizard { step, reveal_list: step == Step::List, ..Wizard::default() };
        }
        self.turn = self.turn.wrapping_add(1);
    }

    pub(super) fn mail_do(&mut self, config: &MailConfig, what: Do, fx: &mut Vec<Effect>) {
        let m = &mut self.mail;
        if let Do::Done(id, result) = what {
            if m.pending != Some(id) {
                return;
            }
            m.pending = None;
            match result {
                Ok(()) => {
                    self.back = m.step != Step::List;
                    *m = Wizard { reveal_list: true, ..Wizard::default() };
                }
                Err(Failure::Host) => {
                    m.host = Some(String::new());
                    m.error = Some(t!(
                        "Chưa tìm được máy chủ. Hãy nhập tên máy chủ thư.",
                        "Enter your mail server name to continue."
                    ));
                }
                Err(Failure::Message(msg)) => m.error = Some(msg),
            }
            self.turn = self.turn.wrapping_add(1);
            return;
        }
        if m.pending.is_some() {
            return;
        }
        m.error = None;
        m.reveal_list = false;
        let job = match what {
            Do::Accounts => {
                *m = Wizard { reveal_list: true, ..Wizard::default() };
                None
            }
            Do::Add => {
                self.editing = None;
                self.text.clear();
                self.find.clear();
                *m = Wizard { step: Step::Choose, ..Wizard::default() };
                None
            }
            Do::Choose(p) => {
                m.step = if p == Provider::Outlook || (p == Provider::Gmail && config.google().is_some()) {
                    Step::Web(p)
                } else {
                    Step::Form(p)
                };
                None
            }
            Do::Retry(entry) => {
                self.editing = None;
                self.text.clear();
                let mut wizard = Wizard { email: mail::email_of_entry(&entry), ..Wizard::default() };
                wizard.step = match mail::parse_box(&entry) {
                    ParseBox::Ok(spec) if spec.host == mail::MICROSOFT => Step::Web(Provider::Outlook),
                    ParseBox::Ok(spec) if spec.host == mail::GOOGLE && config.google().is_some() => Step::Web(Provider::Gmail),
                    ParseBox::Ok(spec) => {
                        if let Some(p) = preset_form(&spec) {
                            Step::Form(p)
                        } else {
                            fill_manual_from_spec(&mut wizard, &spec);
                            Step::Form(Provider::Other)
                        }
                    }
                    ParseBox::Unsupported { .. } => Step::Web(Provider::Outlook),
                    _ => Step::Form(Provider::Other),
                };
                wizard.original = Some(entry);
                *m = wizard;
                None
            }
            Do::Fallback => {
                m.step = Step::Form(Provider::Gmail);
                None
            }
            Do::Manual => {
                m.host = Some(String::new());
                m.port.clear();
                m.security = Security::Tls;
                m.login.clear();
                self.turn = self.turn.wrapping_add(1);
                return;
            }
            Do::Email(value) => {
                m.email = value;
                return;
            }
            Do::Host(value) => {
                m.host = Some(value);
                return;
            }
            Do::Port(value) => {
                m.port = value;
                return;
            }
            Do::Security(value) => {
                m.security = value;
                self.turn = self.turn.wrapping_add(1);
                return;
            }
            Do::Login(value) => {
                m.login = value;
                return;
            }
            Do::Password(value) => {
                m.password = value;
                return;
            }
            Do::Remove(entry) => Some(Job::Remove(entry)),
            Do::Submit => match m.step {
                Step::Web(Provider::Gmail) if config.google().is_none() => {
                    m.step = Step::Form(Provider::Gmail);
                    None
                }
                Step::Web(Provider::Outlook) if config.microsoft().is_none() => None,
                Step::Web(p) => Some(Job::Web(p, m.original.as_deref().map(mail::email_of_entry))),
                Step::Form(p) => {
                    let email = m.email.trim();
                    if !mail::is_valid_email(email)
                        || m.original.as_deref().is_some_and(|e| !email.eq_ignore_ascii_case(&mail::email_of_entry(e)))
                    {
                        m.error = Some(t!("Kiểm tra lại địa chỉ email.", "Check the email address."));
                        return;
                    }
                    let server = if p == Provider::Other && m.host.is_some() {
                        let host_raw = m.host.as_deref().unwrap_or("").trim();
                        if host_raw.is_empty()
                            || host_raw.chars().any(|c| c.is_whitespace() || c.is_control())
                            || matches!(host_raw, mail::GOOGLE | mail::MICROSOFT)
                        {
                            m.error = Some(t!("Kiểm tra lại tên máy chủ.", "Check the server name."));
                            return;
                        }
                        let (host_name, host_inline_port) = match host_raw.split_once(':') {
                            Some((h, p)) => (h.to_ascii_lowercase(), Some(p)),
                            None => (host_raw.to_ascii_lowercase(), None),
                        };
                        if !m.port.trim().is_empty() && host_inline_port.is_some() {
                            m.error = Some(t!("Chỉ nhập cổng ở một chỗ.", "Enter the port in one place only."));
                            return;
                        }
                        if host_inline_port == Some("") {
                            m.error = Some(t!("Cổng phải từ 1 đến 65535.", "The port must be from 1 to 65535."));
                            return;
                        }
                        let port_str = if m.port.trim().is_empty() {
                            host_inline_port.unwrap_or_default()
                        } else {
                            m.port.trim()
                        };
                        let port = if port_str.is_empty() {
                            None
                        } else {
                            let Some(port) = port_str.parse::<u16>().ok().filter(|port| *port != 0) else {
                                m.error = Some(t!("Cổng phải từ 1 đến 65535.", "The port must be from 1 to 65535."));
                                return;
                            };
                            Some(port)
                        };
                        let login_trim = m.login.trim();
                        if login_trim.chars().any(char::is_whitespace) {
                            m.error = Some(t!(
                                "Tên đăng nhập không được có dấu cách.",
                                "The sign-in name cannot contain spaces."
                            ));
                            return;
                        }
                        if login_trim.len() > 254 || login_trim.chars().any(char::is_control) {
                            m.error = Some(t!("Kiểm tra lại tên đăng nhập.", "Check the sign-in name."));
                            return;
                        }
                        let login = (!login_trim.is_empty()).then(|| login_trim.to_string());
                        let tail = mail::server_tail(&host_name, port, m.security, login.as_deref());
                        let probe = format!("{email} {tail}");
                        if !matches!(mail::parse_box(&probe), ParseBox::Ok(_)) {
                            m.error = Some(t!("Kiểm tra lại tên máy chủ.", "Check the server name."));
                            return;
                        }
                        Some(tail)
                    } else {
                        let host =
                            p.server().map(String::from).or_else(|| m.host.as_deref().map(|h| h.trim().to_lowercase()));
                        if host.as_deref().is_some_and(|h| mail::imap_endpoint(h).is_none()) {
                            m.error = Some(t!("Kiểm tra lại tên máy chủ.", "Check the server name."));
                            return;
                        }
                        host
                    };
                    let mut password = m.password.clone();
                    if p != Provider::Other
                        || (server.is_none()
                            && matches!(mail::parse_box(email), ParseBox::Ok(spec) if matches!(spec.provider.as_str(), "Gmail" | "Yahoo" | "iCloud")))
                    {
                        password.0.retain(|c| !c.is_whitespace());
                    }
                    if password.0.is_empty() || password.0.len() > 4096 {
                        m.error = Some(t!("Hãy nhập mật khẩu.", "Enter a password."));
                        return;
                    }
                    Some(Job::Imap { email: email.into(), password, server, replace: m.original.clone() })
                }
                _ => return,
            },
            Do::Done(..) => unreachable!(),
        };
        self.turn = self.turn.wrapping_add(1);
        self.back = false;
        if let Some(job) = job {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            m.pending = Some(id);
            fx.push(Effect::Settings(Ask::Mail(id, job)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Secret;
    use crate::msg::{Action, Effect, Msg};
    use crate::settings::{Ask, Do as SettingsDo, Tab};
    use crate::app::App;

    fn run_mail(app: &mut App, action: Do) -> Vec<Effect> {
        if app.settings.is_none() {
            app.on(0, Msg::Do(0, Action::Settings(SettingsDo::Open(Tab::Clock))));
        }
        app.on(0, Msg::Do(0, Action::Settings(SettingsDo::Mail(action))))
    }

    #[test]
    fn manual_submit_builds_exact_job_tail_and_rejects_bad_port() {
        let mut app = App::new(crate::config::Config::default(), crate::data::Saved::default());
        run_mail(&mut app, Do::Add);
        run_mail(&mut app, Do::Choose(Provider::Other));
        run_mail(&mut app, Do::Manual);
        run_mail(&mut app, Do::Email("u@corp.example".into()));
        run_mail(&mut app, Do::Host("mail.corp.example".into()));
        run_mail(&mut app, Do::Security(Security::StartTls));
        run_mail(&mut app, Do::Login("bill".into()));
        run_mail(&mut app, Do::Password(Secret("pw".into())));
        let fx = run_mail(&mut app, Do::Submit);
        let [Effect::Settings(Ask::Mail(_, Job::Imap { server, .. }))] = &fx[..] else { panic!() };
        assert_eq!(server.as_deref(), Some("mail.corp.example starttls user=bill"));

        app.settings.as_mut().unwrap().mail.pending = None;
        for port in ["99999", "0", "abc"] {
            run_mail(&mut app, Do::Port(port.into()));
            assert!(run_mail(&mut app, Do::Submit).is_empty());
            assert!(app.settings.as_ref().unwrap().mail.error.is_some(), "{port}");
        }

        // Trailing colon without port in host field must fail rather than silently using default port.
        run_mail(&mut app, Do::Port(String::new()));
        run_mail(&mut app, Do::Host("mail.corp.example:".into()));
        assert!(run_mail(&mut app, Do::Submit).is_empty());
        assert!(app.settings.as_ref().unwrap().mail.error.is_some());

        // Private and loopback IPv4 addresses entered by hand stay allowed.
        for (host, expected) in [("192.168.1.10", "192.168.1.10 starttls user=bill"), ("127.0.0.1:1143", "127.0.0.1:1143 starttls user=bill")] {
            app.settings.as_mut().unwrap().mail.pending = None;
            run_mail(&mut app, Do::Host(host.into()));
            let fx = run_mail(&mut app, Do::Submit);
            let [Effect::Settings(Ask::Mail(_, Job::Imap { server, .. }))] = &fx[..] else { panic!("{host}") };
            assert_eq!(server.as_deref(), Some(expected));
        }
    }

    #[test]
    fn retry_fills_manual_fields_from_entry() {
        let mut app = App::new(crate::config::Config::default(), crate::data::Saved::default());
        let entry = "u@corp.example nas:1143 plain user=bob";
        run_mail(&mut app, Do::Retry(entry.into()));
        let m = &app.settings.as_ref().unwrap().mail;
        assert_eq!(m.host.as_deref(), Some("nas"));
        assert_eq!(m.port, "1143");
        assert_eq!(m.security, Security::Plain);
        assert_eq!(m.login, "bob");
    }
}
