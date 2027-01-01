//! The variables that apps opened from the bar inherit.
//!
//! An app gets the variables of the process that opens it. Pilune stands in for the taskbar, so an app must see what
//! Explorer would give it, also when Pilune itself was started by an installer, a terminal or a coding agent.

use std::ffi::c_void;
use std::ptr;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock, SetEnvironmentStringsW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, Result};

/// Replaces the variables of this process with the ones Windows gives the user at sign-in.
/// On failure the current ones stay.
pub(crate) fn use_sign_in_variables() -> Result<()> {
    let mut token = HANDLE::default();
    // SAFETY: The pseudo handle needs no closing and `token` outlives the call.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token)? };
    let mut block: *mut c_void = ptr::null_mut();
    // SAFETY: The token is open until after the call and is closed once.
    let made = unsafe {
        let made = CreateEnvironmentBlock(&mut block, Some(token), false);
        let _ = CloseHandle(token);
        made
    };
    made?;
    // SAFETY: Windows made `block` as UTF-16 text with a double null at the end. It is copied before it is freed.
    unsafe {
        let set = SetEnvironmentStringsW(PCWSTR(block.cast())).ok();
        let _ = DestroyEnvironmentBlock(block);
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process::Command;

    const CHILD: &str = "PILUNE_TEST_LAUNCHER";

    #[test]
    fn apps_do_not_inherit_the_variables_of_the_launcher() {
        if env::var_os(CHILD).is_some() {
            use_sign_in_variables().unwrap();
            let shown = Command::new("cmd.exe").args(["/d", "/c", "set"]).output().unwrap();
            let shown = String::from_utf8_lossy(&shown.stdout).to_uppercase();
            let has = |name: &str| shown.lines().any(|line| line.starts_with(&format!("{name}=")));
            // No values in the messages, they can be private.
            assert!(!has("GIT_CONFIG_COUNT") && !has(CHILD), "a variable of the launcher was inherited");
            for name in ["PATH", "USERPROFILE", "LOCALAPPDATA", "SYSTEMROOT", "TEMP"] {
                assert!(has(name), "{name} is missing");
            }
            return;
        }
        let done = Command::new(env::current_exe().unwrap())
            .args(["environment::tests::apps_do_not_inherit_the_variables_of_the_launcher", "--exact"])
            .env(CHILD, "1")
            .env("GIT_CONFIG_COUNT", "1")
            .status()
            .unwrap();
        assert!(done.success());
    }
}
