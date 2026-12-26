//! Release update check against the GitHub Releases API.
//!
//! The check is a plain HTTPS GET through WinHTTP and runs on a background
//! thread. It only reports whether a newer release exists and where to get
//! it; installing an update is a manual file replacement by the user.

use anyhow::{Context, Result, bail};
use std::cmp::Ordering;
use std::ffi::c_void;
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/bg20255/QSpeedKeyVision/releases/latest";
const MAX_BODY_BYTES: usize = 256 * 1024;
const HTTP_HEADERS: &str = "Accept: application/vnd.github+json\r\nUser-Agent: QSpeedKeyVision\r\nX-GitHub-Api-Version: 2022-11-28\r\n";

/// Outcome of a release check, delivered to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    /// A release newer than the running build is published at `url`.
    Newer { version: String, url: String },
    /// The running build is the latest published release.
    UpToDate,
    /// The check could not complete (network, HTTP or response errors).
    Failed(String),
}

/// Query the latest published release and compare it with `current_version`.
pub fn check_for_update(current_version: &str) -> UpdateStatus {
    let (tag, url) = match latest_release() {
        Ok(release) => release,
        Err(err) => return UpdateStatus::Failed(format!("{err:#}")),
    };
    match compare_versions(&tag, current_version) {
        Some(Ordering::Greater) => UpdateStatus::Newer {
            version: tag.trim_start_matches(['v', 'V']).to_owned(),
            url,
        },
        Some(_) => UpdateStatus::UpToDate,
        None => UpdateStatus::Failed(format!("unrecognised release tag: {tag}")),
    }
}

/// Compare a release tag (with or without a leading `v`) against the local
/// version. Returns `None` when either side is not a numeric `x.y[.z]` value.
pub fn compare_versions(remote: &str, local: &str) -> Option<Ordering> {
    Some(parse_version(remote)?.cmp(&parse_version(local)?))
}

fn parse_version(text: &str) -> Option<[u64; 3]> {
    let trimmed = text.trim().trim_start_matches(['v', 'V']);
    let mut out = [0u64; 3];
    let mut count = 0usize;
    for part in trimmed.split('.') {
        if count == 3 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out[count] = part.parse().ok()?;
        count += 1;
    }
    if count < 2 {
        return None;
    }
    Some(out)
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error(context: &str) -> anyhow::Error {
    anyhow::anyhow!("{context}: {}", std::io::Error::last_os_error())
}

fn latest_release() -> Result<(String, String)> {
    let agent = wide(&format!("QSpeedKeyVision/{}", env!("CARGO_PKG_VERSION")));
    let host = wide(API_HOST);
    let verb = wide("GET");
    let path = wide(API_PATH);
    let headers: Vec<u16> = HTTP_HEADERS.encode_utf16().collect();

    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(last_error("WinHttpOpen"));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 4_000, 4_000, 4_000, 6_000)
            .map_err(|_| last_error("WinHttpSetTimeouts"))?;
    }

    let connect = WinHttpHandle(unsafe {
        WinHttpConnect(
            session.0,
            PCWSTR(host.as_ptr()),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        )
    });
    if connect.0.is_null() {
        return Err(last_error("WinHttpConnect"));
    }

    let request = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err(last_error("WinHttpOpenRequest"));
    }

    unsafe {
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|_| last_error("WinHttpSendRequest"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|_| last_error("WinHttpReceiveResponse"))?;
    }

    let mut status: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|_| last_error("WinHttpQueryHeaders"))?;
    }
    if status != 200 {
        bail!("GitHub API returned HTTP {status}");
    }

    let mut body = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let mut read: u32 = 0;
        unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut read,
            )
            .map_err(|_| last_error("WinHttpReadData"))?;
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read as usize]);
        if body.len() > MAX_BODY_BYTES {
            bail!("release response exceeds {MAX_BODY_BYTES} bytes");
        }
    }

    let release: serde_json::Value =
        serde_json::from_slice(&body).context("release response is not valid JSON")?;
    let tag = release
        .get("tag_name")
        .and_then(|value| value.as_str())
        .context("release response has no tag_name")?;
    let url = release
        .get("html_url")
        .and_then(|value| value.as_str())
        .context("release response has no html_url")?;
    Ok((tag.to_owned(), url.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_patch_minor_and_major_versions_compare_greater() {
        assert_eq!(compare_versions("v1.0.1", "1.0.0"), Some(Ordering::Greater));
        assert_eq!(compare_versions("1.1.0", "1.0.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("v2.0", "1.9.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("1.10.0", "1.9.9"), Some(Ordering::Greater));
    }

    #[test]
    fn equal_and_older_versions_are_not_newer() {
        assert_eq!(compare_versions("v1.0.1", "1.0.1"), Some(Ordering::Equal));
        assert_eq!(compare_versions("1.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("v1.0.0", "1.0.1"), Some(Ordering::Less));
    }

    #[test]
    fn non_numeric_tags_are_rejected() {
        assert_eq!(compare_versions("latest", "1.0.0"), None);
        assert_eq!(compare_versions("v1.0.0-beta", "1.0.0"), None);
        assert_eq!(compare_versions("1", "1.0.0"), None);
        assert_eq!(compare_versions("1.0.0.1", "1.0.0"), None);
    }
}
