//! Release metadata lookup against the GitHub Releases API.
//!
//! The lookup is a plain HTTPS GET through WinHTTP and runs on a background
//! thread. It only resolves the newest release and its downloadable Windows
//! archive; downloading and installing live in `platform::updater`.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::cmp::Ordering;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_OPTION_URL,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpQueryOption, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/bg20255/QQSpeedKeyVision/releases/latest";
const MAX_BODY_BYTES: usize = 256 * 1024;
const ARCHIVE_PREFIX: &str = "QSpeedKeyVision";
const REPO_SLUG: &str = "bg20255/QQSpeedKeyVision";
const RELEASES_PAGE_PATH: &str = "/bg20255/QQSpeedKeyVision/releases/latest";
const FEED_ENV: &str = "QSPEED_UPDATE_FEED";
const FEED_DIR_NAME: &str = "update-feed";
const FEED_MANIFEST: &str = "latest.json";
const HTTP_HEADERS: &str = "Accept: application/vnd.github+json\r\nUser-Agent: QSpeedKeyVision\r\nX-GitHub-Api-Version: 2022-11-28\r\n";

/// Downloadable release information resolved from the GitHub API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Version without the leading `v`, e.g. `1.0.2`.
    pub version: String,
    /// Release tag as published, e.g. `v1.0.2`.
    pub tag: String,
    /// Release page opened in the browser as a fallback.
    pub html_url: String,
    /// Direct download URL of the Windows zip archive, when published.
    pub asset_url: Option<String>,
    /// Local archive path when the update came from a local feed directory.
    pub local_archive: Option<PathBuf>,
    /// Expected archive size in bytes.
    pub asset_size: Option<u64>,
    /// Expected lowercase hex SHA-256 of the archive (GitHub asset digest).
    pub asset_sha256: Option<String>,
}

/// Outcome of a release check, delivered to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    /// A newer release is published.
    Newer(UpdateInfo),
    /// The running build is the latest published release.
    UpToDate,
    /// The check could not complete (network, HTTP or response errors).
    Failed(String),
}

/// Resolve a local update feed directory: the `QSPEED_UPDATE_FEED`
/// environment variable, or an `update-feed` folder beside the executable.
pub fn local_feed_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(FEED_ENV) {
        let path = PathBuf::from(dir);
        if path.join(FEED_MANIFEST).is_file() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.join(FEED_DIR_NAME);
    if dir.join(FEED_MANIFEST).is_file() {
        Some(dir)
    } else {
        None
    }
}

/// Query the latest published release and compare it with `current_version`.
/// A local feed (if present) takes precedence over the GitHub API.
pub fn check_for_update(current_version: &str) -> UpdateStatus {
    if let Some(dir) = local_feed_dir() {
        log::info!("using local update feed {}", dir.display());
        return check_local_feed(&dir, current_version);
    }
    let api_error = match latest_release_body() {
        Ok(body) => match parse_release(&body, current_version) {
            UpdateStatus::Failed(reason) => reason,
            status => return status,
        },
        Err(err) => format!("{err:#}"),
    };
    match latest_release_via_redirect(current_version) {
        Ok(status) => status,
        Err(err) => UpdateStatus::Failed(format!("{api_error}; fallback failed: {err:#}")),
    }
}

/// Fallback for API rate limits: resolve the tag from the
/// `releases/latest` redirect and derive the deterministic asset URL.
fn latest_release_via_redirect(current_version: &str) -> Result<UpdateStatus> {
    let agent = wide(&format!("QSpeedKeyVision/{}", env!("CARGO_PKG_VERSION")));
    let host = wide("github.com");
    let verb = wide("GET");
    let path = wide(RELEASES_PAGE_PATH);
    let headers: Vec<u16> = format!(
        "User-Agent: QSpeedKeyVision/{}\r\n",
        env!("CARGO_PKG_VERSION")
    )
    .encode_utf16()
    .collect();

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
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
    unsafe {
        let _ = WinHttpSetOption(
            Some(request.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_le_bytes()),
        );
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)
            .map_err(|_| last_error("WinHttpSendRequest"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|_| last_error("WinHttpReceiveResponse"))?;
    }
    let status = query_status(request.0)?;
    if status != 200 {
        bail!("releases/latest returned HTTP {status}");
    }
    let mut url_buffer = vec![0u16; 1024];
    let mut url_bytes = (url_buffer.len() * 2) as u32;
    unsafe {
        WinHttpQueryOption(
            request.0,
            WINHTTP_OPTION_URL,
            Some(url_buffer.as_mut_ptr() as *mut c_void),
            &mut url_bytes,
        )
        .map_err(|_| last_error("WinHttpQueryOption"))?;
    }
    let mut end = (url_bytes as usize / 2).min(url_buffer.len());
    while end > 0 && url_buffer[end - 1] == 0 {
        end -= 1;
    }
    let final_url = String::from_utf16_lossy(&url_buffer[..end]);
    let tag = tag_from_release_url(&final_url)
        .context("unexpected redirect target for releases/latest")?;
    match compare_versions(tag, current_version) {
        Some(Ordering::Greater) => {}
        Some(_) => return Ok(UpdateStatus::UpToDate),
        None => bail!("unrecognised release tag: {tag}"),
    }
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    Ok(UpdateStatus::Newer(UpdateInfo {
        version,
        tag: tag.to_owned(),
        html_url: format!("https://github.com/{REPO_SLUG}/releases/tag/{tag}"),
        asset_url: Some(format!(
            "https://github.com/{REPO_SLUG}/releases/download/{tag}/{ARCHIVE_PREFIX}-{tag}-win64.zip"
        )),
        local_archive: None,
        asset_size: None,
        asset_sha256: None,
    }))
}

fn tag_from_release_url(url: &str) -> Option<&str> {
    let rest = url.split_once("/releases/tag/")?.1;
    let tag = rest.split(['/', '?', '#']).next()?;
    if tag.is_empty() { None } else { Some(tag) }
}

/// Parse the GitHub `releases/latest` JSON document and compare its tag with
/// the running build.
fn parse_release(body: &[u8], current_version: &str) -> UpdateStatus {
    let release: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(err) => {
            return UpdateStatus::Failed(format!("release response is not valid JSON: {err}"));
        }
    };
    let Some(tag) = release.get("tag_name").and_then(Value::as_str) else {
        return UpdateStatus::Failed("release response has no tag_name".to_owned());
    };
    let Some(html_url) = release.get("html_url").and_then(Value::as_str) else {
        return UpdateStatus::Failed("release response has no html_url".to_owned());
    };
    match compare_versions(tag, current_version) {
        Some(Ordering::Greater) => {}
        Some(_) => return UpdateStatus::UpToDate,
        None => return UpdateStatus::Failed(format!("unrecognised release tag: {tag}")),
    }
    let version = tag.trim_start_matches(['v', 'V']).to_owned();
    let asset = select_archive(&release, &version);
    UpdateStatus::Newer(UpdateInfo {
        version,
        tag: tag.to_owned(),
        html_url: html_url.to_owned(),
        asset_url: asset.as_ref().map(|a| a.url.clone()),
        local_archive: None,
        asset_size: asset.as_ref().and_then(|a| a.size),
        asset_sha256: asset.and_then(|a| a.sha256),
    })
}

struct Archive {
    url: String,
    size: Option<u64>,
    sha256: Option<String>,
}

fn select_archive(release: &Value, version: &str) -> Option<Archive> {
    let assets = release.get("assets")?.as_array()?;
    let expected = format!("{ARCHIVE_PREFIX}-v{version}-win64.zip");
    let name = |asset: &&Value| asset.get("name").and_then(Value::as_str).map(str::to_owned);
    let chosen = assets
        .iter()
        .find(|asset| name(asset).as_deref() == Some(expected.as_str()))
        .or_else(|| {
            assets
                .iter()
                .find(|asset| name(asset).is_some_and(|n| n.ends_with(".zip")))
        })?;
    let url = chosen
        .get("browser_download_url")
        .and_then(Value::as_str)?
        .to_owned();
    let size = chosen.get("size").and_then(Value::as_u64);
    let sha256 = chosen
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    Some(Archive { url, size, sha256 })
}

fn check_local_feed(dir: &Path, current_version: &str) -> UpdateStatus {
    let manifest = dir.join(FEED_MANIFEST);
    let body = match std::fs::read(&manifest) {
        Ok(body) => body,
        Err(err) => {
            return UpdateStatus::Failed(format!("cannot read {}: {err}", manifest.display()));
        }
    };
    match parse_release(&body, current_version) {
        UpdateStatus::Newer(mut info) => {
            let Some(url) = info.asset_url.take() else {
                return UpdateStatus::Failed("local update feed has no archive name".to_owned());
            };
            let candidate = PathBuf::from(&url);
            let archive = if candidate.is_absolute() {
                candidate
            } else {
                dir.join(candidate)
            };
            if !archive.is_file() {
                return UpdateStatus::Failed(format!(
                    "local update archive is missing: {}",
                    archive.display()
                ));
            }
            info.local_archive = Some(archive);
            UpdateStatus::Newer(info)
        }
        other => other,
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

fn query_status(request: *mut c_void) -> Result<u32> {
    let mut status: u32 = 0;
    let mut length = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut length,
            std::ptr::null_mut(),
        )
        .map_err(|_| last_error("WinHttpQueryHeaders"))?;
    }
    Ok(status)
}

fn latest_release_body() -> Result<Vec<u8>> {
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
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
    unsafe {
        let _ = WinHttpSetOption(
            Some(request.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_le_bytes()),
        );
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
    Ok(body)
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

    const SAMPLE: &[u8] = br#"{
        "tag_name": "v1.0.2",
        "html_url": "https://github.com/bg20255/QQSpeedKeyVision/releases/tag/v1.0.2",
        "assets": [
            {"name": "QSpeedKeyVision-v1.0.2-win64.zip", "size": 1234,
             "browser_download_url": "https://example.invalid/q.zip",
             "digest": "sha256:ABCDEF"},
            {"name": "notes.txt", "size": 10,
             "browser_download_url": "https://example.invalid/notes.txt"}
        ]
    }"#;

    #[test]
    fn release_payload_resolves_archive_url_size_and_digest() {
        let UpdateStatus::Newer(info) = parse_release(SAMPLE, "1.0.1") else {
            panic!("expected newer release info");
        };
        assert_eq!(info.version, "1.0.2");
        assert_eq!(info.tag, "v1.0.2");
        assert_eq!(
            info.asset_url.as_deref(),
            Some("https://example.invalid/q.zip")
        );
        assert_eq!(info.asset_size, Some(1234));
        assert_eq!(info.asset_sha256.as_deref(), Some("abcdef"));
    }

    #[test]
    fn same_or_older_release_is_up_to_date() {
        assert_eq!(parse_release(SAMPLE, "1.0.2"), UpdateStatus::UpToDate);
        assert_eq!(parse_release(SAMPLE, "1.0.3"), UpdateStatus::UpToDate);
    }

    #[test]
    fn release_without_archive_still_offers_the_page() {
        let body = br#"{"tag_name":"v1.0.2","html_url":"https://example.invalid/r","assets":[]}"#;
        let UpdateStatus::Newer(info) = parse_release(body, "1.0.1") else {
            panic!("expected release info");
        };
        assert_eq!(info.asset_url, None);
        assert_eq!(info.asset_size, None);
        assert_eq!(info.asset_sha256, None);
    }

    #[test]
    fn release_tag_is_extracted_from_redirect_url() {
        assert_eq!(
            tag_from_release_url("https://github.com/bg20255/QQSpeedKeyVision/releases/tag/v1.2.3"),
            Some("v1.2.3")
        );
        assert_eq!(
            tag_from_release_url(
                "https://github.com/bg20255/QQSpeedKeyVision/releases/tag/v1.2.3?x=1"
            ),
            Some("v1.2.3")
        );
        assert_eq!(
            tag_from_release_url("https://github.com/bg20255/QQSpeedKeyVision/releases"),
            None
        );
    }

    #[test]
    fn local_feed_resolves_relative_archive_beside_manifest() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("qskv-feed-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("feed dir");
        std::fs::write(
            dir.join("latest.json"),
            br#"{
                "tag_name": "v9.9.9",
                "html_url": "https://example.invalid/releases/tag/v9.9.9",
                "assets": [{
                    "name": "QSpeedKeyVision-v9.9.9-win64.zip",
                    "size": 42,
                    "browser_download_url": "QSpeedKeyVision-v9.9.9-win64.zip",
                    "digest": "sha256:AABB"
                }]
            }"#,
        )
        .expect("manifest");
        std::fs::write(dir.join("QSpeedKeyVision-v9.9.9-win64.zip"), b"x").expect("archive");
        let status = check_local_feed(&dir, "1.0.2");
        let UpdateStatus::Newer(info) = status else {
            panic!("expected newer release, got {status:?}");
        };
        assert_eq!(info.version, "9.9.9");
        assert_eq!(
            info.local_archive.as_deref(),
            Some(dir.join("QSpeedKeyVision-v9.9.9-win64.zip").as_path())
        );
        assert_eq!(info.asset_size, Some(42));
        assert_eq!(info.asset_sha256.as_deref(), Some("aabb"));
        assert_eq!(check_local_feed(&dir, "9.9.9"), UpdateStatus::UpToDate);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_payloads_are_rejected() {
        assert!(matches!(
            parse_release(b"{}", "1.0.0"),
            UpdateStatus::Failed(_)
        ));
        assert!(matches!(
            parse_release(b"not json", "1.0.0"),
            UpdateStatus::Failed(_)
        ));
        assert!(matches!(
            parse_release(br#"{"tag_name":"nightly","html_url":"https://x"}"#, "1.0.0"),
            UpdateStatus::Failed(_)
        ));
    }
}
