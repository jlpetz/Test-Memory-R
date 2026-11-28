//! Read only the published version. Checking never runs an installer or follows a URL from the response.
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tmr::language::Phrase;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};

pub const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");

#[derive(Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Current,
    Available(String),
    Offline,
}

impl Status {
    pub fn label(&self) -> Option<Phrase> {
        Some(match self {
            Self::Idle => return None,
            Self::Checking => Phrase::Checking,
            Self::Current => Phrase::Current,
            Self::Available(_) => Phrase::Outdated,
            Self::Offline => Phrase::Offline,
        })
    }
}

fn version(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.');
    let mut out = [0; 3];
    for number in &mut out {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn compare(current: &str, redirect: &[u8]) -> Option<Status> {
    let tag = std::str::from_utf8(redirect).ok()?.strip_prefix(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/tag/"))?;
    let latest = tag.strip_prefix('v').unwrap_or(tag);
    Some(if version(latest)? > version(current)? { Status::Available(latest.to_owned()) } else { Status::Current })
}

pub fn check() -> Status {
    let fetch = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut dir = [0u16; 512];
        // SAFETY: Windows writes at most the passed slice's length. A truncated path is never executed.
        let len = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
        if len == 0 || len >= dir.len() {
            return None;
        }
        let curl = PathBuf::from(OsString::from_wide(&dir[..len])).join("curl.exe");
        let mut child = Command::new(curl)
            .creation_flags(CREATE_NO_WINDOW.0)
            .args([
                "--disable", "--proto", "=https", "--head", "--fail", "--silent", "--max-time", "4", "--output", "NUL", "--write-out",
                "%{redirect_url}", "--user-agent", "TMR", RELEASES,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        // SAFETY: the Child owns this live process handle throughout the wait, which runs on a background thread.
        if unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), remaining) } != WAIT_OBJECT_0 {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        let output = child.wait_with_output().ok()?;
        output.status.success().then(|| compare(env!("CARGO_PKG_VERSION"), &output.stdout)).flatten()
    };
    fetch().unwrap_or(Status::Offline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_is_compared_numerically_and_an_unusable_reply_has_no_verdict() {
        let data = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/tag/v0.1.10").as_bytes();
        assert!(matches!(compare("0.1.2", data), Some(Status::Available(v)) if v=="0.1.10"));
        assert!(matches!(compare("0.1.10", data), Some(Status::Current)));
        assert!(matches!(compare("0.2.0", data), Some(Status::Current)));
        for body in [
            b"offline".as_slice(),
            concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/tag/v1.0.0-rc1").as_bytes(),
            b"https://example.com/releases/tag/v2.0.0",
        ] {
            assert!(compare("0.1.2", body).is_none());
        }
    }
}
