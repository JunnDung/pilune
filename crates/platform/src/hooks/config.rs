//! Chỉ sửa các đoạn thuộc Pilune. Vị trí RawValue tính trên bản che ghi chú cùng số byte.
use super::EVENTS;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

type Object<'a> = BTreeMap<String, &'a RawValue>;
const BAD: io::ErrorKind = io::ErrorKind::InvalidData;

fn masked(s: &str) -> io::Result<String> {
    let mut b = s.as_bytes().to_vec();
    let mut i = 0;
    let mut quoted = false;
    while i < b.len() {
        match b[i] {
            b'"' => quoted = !quoted,
            b'\\' if quoted => i += 1,
            b'/' if !quoted => {
                let start = i;
                match b.get(i + 1) {
                    Some(b'/') => {
                        while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
                            i += 1;
                        }
                    }
                    Some(b'*') => {
                        i += 2;
                        while b.get(i..i + 2) != Some(b"*/") {
                            if i >= b.len() {
                                return Err(BAD.into());
                            }
                            i += 1;
                        }
                        i += 2;
                    }
                    _ => return Err(BAD.into()),
                }
                b[start..i].fill(b' ');
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    String::from_utf8(b).map_err(|_| BAD.into())
}

// Codex may pass the same command to cmd /C or to PowerShell -Command.
// Only simple absolute paths are safe as bare words in both shells.
const CODEX_ARGS: &str = " --hook codex";
const PS_ARGS: &str = " -NoProfile -NonInteractive -EncodedCommand ";
const SCRIPT_START: &str = "$ProgressPreference='SilentlyContinue'; & ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('";
const SCRIPT_END: &str = " | Out-String -Stream; exit $LASTEXITCODE";

fn bare_path(exe: &str) -> bool {
    Path::new(exe).is_absolute()
        && exe
            .chars()
            .all(|c| c.is_alphanumeric() || ":\\/._-~".contains(c))
}

fn system_dir() -> io::Result<String> {
    let mut buf = [0u16; 260];
    // SAFETY: Windows receives the length of the writable UTF-16 buffer.
    let n =
        unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) }
            as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    let dir = String::from_utf16(&buf[..n]).map_err(|_| BAD)?;
    if !bare_path(&dir) {
        return Err(BAD.into());
    }
    Ok(dir)
}

fn shell_command(tool: &str, exe: &str) -> io::Result<String> {
    if tool == "claude" && bare_path(exe) {
        return Ok(format!("{} --hook claude", exe.replace('\\', "/")));
    }
    let system = system_dir()?;
    // A console launcher waits for Pilune (a GUI executable) in PowerShell.
    if bare_path(exe) {
        return Ok(format!(r"{system}\cmd.exe /d /c {exe}{CODEX_ARGS}"));
    }
    // cmd /C preserves one quoted executable with spaces and no metacharacters.
    // PowerShell also re-quotes the spaced argument for the native launcher.
    if tool == "codex" && exe.contains(' ') && bare_path(&exe.replace(' ', "_")) {
        return Ok(format!(r#"{system}\cmd.exe /d /c "{exe}"{CODEX_ARGS}"#));
    }
    let line = encoded_command(&system, exe, tool);
    Ok(if tool == "claude" {
        line.replace('\\', "/")
    } else {
        line
    })
}

fn encoded_command(system: &str, exe: &str, tool: &str) -> String {
    // Keep path data (including PowerShell smart quotes) out of script syntax.
    let script = format!(
        "{SCRIPT_START}{}'))) --hook {tool}{SCRIPT_END}",
        STANDARD.encode(exe)
    );
    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        r"{system}\WindowsPowerShell\v1.0\powershell.exe{PS_ARGS}{}",
        STANDARD.encode(bytes)
    )
}

fn shell_exe(cmd: &str, tool: &str) -> Option<String> {
    if tool == "claude"
        && let Some(path) = cmd.strip_suffix(" --hook claude")
    {
        return Some(path.to_owned());
    }
    if let Some(path) = cmd.strip_suffix(CODEX_ARGS) {
        let path = path.split_once(" /d /c ")?.1;
        return Some(path.trim_matches('"').to_owned());
    }
    let (_, encoded) = cmd.split_once(PS_ARGS)?;
    let bytes = STANDARD.decode(encoded).ok()?;
    let (pairs, []) = bytes.as_chunks::<2>() else {
        return None;
    };
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    let script = String::from_utf16(&units).ok()?;
    let path = script
        .strip_prefix(SCRIPT_START)?
        .strip_suffix(SCRIPT_END)?
        .strip_suffix(&format!("'))) --hook {tool}"))?;
    String::from_utf8(STANDARD.decode(path).ok()?).ok()
}

fn handler(tool: &str, exe: &str, legacy_claude: bool) -> io::Result<String> {
    let command = if tool == "claude" && !legacy_claude {
        json!({"type":"command","command":exe,"args":["--hook",tool]})
    } else {
        json!({"type":"command","command":shell_command(tool, exe)?})
    };
    Ok(json!({"hooks":[command]}).to_string())
}

fn ours(raw: &str, tool: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let Some(cmd) = v["hooks"][0]["command"].as_str() else {
        return false;
    };
    let exec_form = tool == "claude" && v["hooks"][0].get("args").is_some();
    let (exe, legacy) = if exec_form {
        (cmd.to_owned(), false)
    } else if tool == "codex"
        && let Some(path) = cmd
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix("\" --hook codex"))
    {
        (path.to_owned(), true)
    } else if let Some(path) = shell_exe(cmd, tool) {
        (path, false)
    } else {
        return false;
    };
    if exe.contains('"')
        || !Path::new(&exe)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("pilune.exe"))
    {
        return false;
    }
    if legacy
        || (tool == "codex"
            && cmd.contains(PS_ARGS)
            && system_dir().is_ok_and(|system| encoded_command(&system, &exe, tool) == cmd))
    {
        return v == json!({"hooks":[{"type":"command","command":cmd}]});
    }
    let Ok(expected) = handler(tool, &exe, !exec_form) else {
        return false;
    };
    v == serde_json::from_str::<Value>(&expected).unwrap()
}

// Dấu cách và tab sau dấu hai chấm nhận biết khoá do Pilune tạo khi gỡ mục cuối.
fn member(key: &str) -> String {
    format!("\"{key}\": \t")
}

fn edit(
    s: &mut String,
    key: &str,
    tool: &str,
    command: &str,
    on: Option<bool>,
) -> io::Result<bool> {
    let clean = masked(s)?;
    let root: Object = serde_json::from_str(&clean)?;
    let Some(hooks) = root.get("hooks") else {
        if on == Some(true) {
            let pos = clean.find('{').ok_or(BAD)? + 1;
            s.insert_str(
                pos,
                &format!(
                    "{}{{}}{}",
                    member("hooks"),
                    if root.is_empty() { "" } else { "," }
                ),
            );
            return edit(s, key, tool, command, on);
        }
        return Ok(false);
    };
    let offset = |v: &RawValue| v.get().as_ptr() as usize - clean.as_ptr() as usize;
    let fields: Object = serde_json::from_str(hooks.get())?;
    let mut remove = None;
    if let Some(array) = fields.get(key) {
        let list: Vec<&RawValue> = serde_json::from_str(array.get())?;
        let mut matches = list.iter().filter(|v| ours(v.get(), tool));
        let found = matches.next();
        // Remove duplicates from the end so earlier byte offsets stay valid.
        let mut removed = false;
        for duplicate in matches.rev() {
            let pos = offset(duplicate);
            cut(s, &masked(s)?, pos, pos + duplicate.get().len());
            removed = true;
        }
        if removed {
            return edit(s, key, tool, command, on);
        }
        if let Some(v) = found {
            let pos = offset(v);
            if on != Some(false) {
                if serde_json::from_str::<Value>(v.get())?
                    != serde_json::from_str::<Value>(command)?
                {
                    s.replace_range(pos..pos + v.get().len(), command);
                }
                return Ok(true);
            }
            remove = Some((pos, pos + v.get().len()));
        } else if on == Some(true) {
            s.insert_str(
                offset(array) + 1,
                &format!("{command}{}", if list.is_empty() { "" } else { "," }),
            );
            return Ok(true);
        }
        let prefix = member(key);
        if remove.is_some()
            && list.len() == 1
            && s[..offset(array)].ends_with(&prefix)
            && array.get().len() == list[0].get().len() + 2
        {
            remove = Some((
                offset(array) - prefix.len(),
                offset(array) + array.get().len(),
            ));
        }
    } else if on == Some(true) {
        s.insert_str(
            offset(hooks) + 1,
            &format!(
                "{}[{command}]{}",
                member(key),
                if fields.is_empty() { "" } else { "," }
            ),
        );
        return Ok(true);
    }
    if let Some((start, end)) = remove {
        cut(s, &clean, start, end);
    }
    Ok(false)
}

fn cut(s: &mut String, clean: &str, start: usize, end: usize) {
    let next = clean.len() - clean[end..].trim_start().len();
    let prev = clean[..start].trim_end().len();
    if clean[next..].starts_with(',') {
        s.remove(next);
    }
    s.replace_range(start..end, "");
    if !clean[next..].starts_with(',') && clean[..prev].ends_with(',') {
        s.remove(prev - 1);
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn update(path: &Path, tool: &str, exe: &str, on: Option<bool>) -> io::Result<bool> {
    let legacy = tool == "claude" && on != Some(false) && super::legacy_claude();
    update_with(path, tool, exe, on, legacy)
}

pub(super) fn update_with(
    path: &Path,
    tool: &str,
    exe: &str,
    on: Option<bool>,
    legacy: bool,
) -> io::Result<bool> {
    let old = read(path)?;
    let backup = path.with_extension("json.pilune-old");
    let mut s = old.clone().unwrap_or_default();
    if s.trim().is_empty() {
        if on != Some(true) {
            return Ok(false);
        }
        s.push_str("{}");
    }
    let command = if on == Some(false) {
        String::new()
    } else {
        handler(tool, exe, legacy)?
    };
    let (mut all, mut any) = (true, false);
    for key in EVENTS {
        let has = edit(&mut s, key, tool, &command, on)?;
        (all, any) = (all && has, any || has);
    }
    // Chỉ đọc: còn một dòng của Pilune là công cụ vẫn đang gửi tin, nên coi là đang bật.
    let all = if on.is_none() { any } else { all };
    // Đánh dấu tệp mới ngay sau khoá do Pilune chèn. Không dựa vào việc
    // bản sao còn tồn tại để quyết định có được xoá tệp hay không.
    const CREATED: &str = "{\"hooks\": \t\t";
    if old.is_none() {
        s.insert(1 + member("hooks").len(), '\t');
    }
    let created = s.starts_with(CREATED);
    let clean = masked(&s)?;
    let root: Object = serde_json::from_str(&clean)?;
    if on == Some(false)
        && old.as_deref() != Some(&s)
        && let Some(h) = root.get("hooks")
    {
        let pos = h.get().as_ptr() as usize - clean.as_ptr() as usize;
        let prefix = if created {
            CREATED[1..].to_owned()
        } else {
            member("hooks")
        };
        if h.get() == "{}" && s[..pos].ends_with(&prefix) {
            cut(&mut s, &clean, pos - prefix.len(), pos + 2);
        }
    }
    if old.as_deref() == Some(&s) {
        return Ok(all);
    }
    let delete = created && s == "{}";
    if on == Some(false)
        && s.trim() == "{}"
        && !delete
        && let Some(original) = read(&backup)?
        && original.trim().is_empty()
        && s == format!("{original}{{}}")
    {
        s = original;
    }
    if !s.trim().is_empty() {
        serde_json::from_str::<Object>(&masked(&s)?)?;
    }
    fs::create_dir_all(path.parent().ok_or(BAD)?)?;
    if let Some(original) = &old
        && !created
        && !backup.try_exists()?
    {
        let mut file = fs::File::create_new(&backup)?;
        file.write_all(original.as_bytes())?;
        file.sync_all()?;
    }
    if read(path)? != old {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    if delete {
        fs::remove_file(path)?;
    } else {
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&tmp)?;
        let result = (|| {
            f.write_all(s.as_bytes())?;
            f.sync_all()?;
            drop(f);
            if read(path)? != old {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
    }
    Ok(all)
}
