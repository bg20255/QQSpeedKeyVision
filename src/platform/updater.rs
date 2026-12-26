//! Automatic update installation: download the release archive, verify its
//! SHA-256 digest, extract it, then hand off to a temporary helper executable
//! that waits for this process to exit, replaces the installed files and
//! launches the new build.
//!
//! The helper is a copy of the running executable started with
//! `--apply-update <staged> <target> <pid>`; `main` dispatches to
//! [`parse_apply_request`] / [`run_apply`] before any normal startup work.

use crate::platform::update::UpdateInfo;
use anyhow::{Context, Result, bail};
use std::ffi::{OsStr, OsString, c_void};
use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, NTSTATUS};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_FLAG_NUMBER64,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGetProperty, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::PCWSTR;

/// Command-line switch that turns the executable into the update helper.
pub const APPLY_FLAG: &str = "--apply-update";

const UPDATE_ROOT: &str = "QSpeedKeyVision-update";
const HELPER_NAME: &str = "QSpeedKeyVision-updater.exe";
const APP_EXE: &str = "QSpeedKeyVision.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// GitHub download mirrors tried before the original URL, in order. Each
/// entry is a prefix that is prepended to the original GitHub URL.
const MIRROR_PREFIXES: &[&str] = &[
    "https://ghm.078465.xyz/",
    "https://ghproxy.monkeyray.net/",
    "https://fastgit.cc/",
    "https://ghproxy.imciel.com/",
    "https://github.ednovas.xyz/",
    "https://shturl.cc/hL62A/",
    "https://shturl.cc/Ey/",
    "https://shturl.cc/9/",
    "https://shturl.cc/wtkRBr9T3/",
];

/// A verified, extracted update waiting to be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedUpdate {
    pub version: String,
    pub staged_dir: PathBuf,
}

/// Progress reported by [`prepare_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateProgress {
    Downloading { received: u64, total: Option<u64> },
    Verifying,
    Extracting,
}

/// Arguments of the helper process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    pub staged_dir: PathBuf,
    pub target_dir: PathBuf,
    pub wait_pid: u32,
}

/// Directory under `%TEMP%` holding the downloaded archive, staging tree and
/// the helper executable for the current update attempt.
pub fn update_root() -> PathBuf {
    std::env::temp_dir().join(UPDATE_ROOT)
}

/// Parse `--apply-update <staged> <target> <pid>`. Returns `None` for normal
/// application launches and for malformed helper arguments.
pub fn parse_apply_request(args: &[OsString]) -> Option<ApplyRequest> {
    if args.len() != 4 || args[0].as_os_str() != OsStr::new(APPLY_FLAG) {
        return None;
    }
    let wait_pid = args[3].to_str()?.parse::<u32>().ok()?;
    Some(ApplyRequest {
        staged_dir: PathBuf::from(&args[1]),
        target_dir: PathBuf::from(&args[2]),
        wait_pid,
    })
}

/// Download, verify and extract the release archive into the staging area.
///
/// Remote archives are attempted through each mirror prefix first and the
/// original GitHub URL last; a failed download, size mismatch, digest mismatch
/// or invalid package moves on to the next source. `report` is invoked from
/// the calling thread on notable progress and at a throttled rate during the
/// download. Returning an error (including a cancelled update) removes the
/// staging directory again.
pub fn prepare_update(
    info: &UpdateInfo,
    cancel: &AtomicBool,
    report: &dyn Fn(UpdateProgress),
) -> Result<PreparedUpdate> {
    ensure_not_cancelled(cancel)?;
    let sources = archive_sources(info);
    if sources.is_empty() {
        bail!("release has no downloadable zip archive");
    }
    let root = update_root();
    if root.exists() {
        // Clears stale archives, staging directories and an old helper copy.
        let _ = fs::remove_dir_all(&root);
    }
    let base = root.join(format!("v{}", info.version));
    let staged = base.join("staged");
    let archive = base.join(format!("QSpeedKeyVision-v{}-win64.zip", info.version));
    let mut last_error: Option<anyhow::Error> = None;

    for source in &sources {
        ensure_not_cancelled(cancel)?;
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_dir_all(&staged);
        let attempt = (|| -> Result<()> {
            fs::create_dir_all(&staged).with_context(|| format!("create {}", staged.display()))?;
            log::info!("update archive source: {}", source.label());
            match source {
                ArchiveSource::Local(path) => {
                    copy_local_archive(path, &archive, info.asset_size, cancel, report)?
                }
                ArchiveSource::Remote(url) => {
                    download_archive(url, &archive, info.asset_size, cancel, report)?
                }
            }
            ensure_not_cancelled(cancel)?;
            report(UpdateProgress::Verifying);
            if let Some(expected) = info.asset_sha256.as_deref() {
                let actual = sha256_file(&archive)?;
                if !actual.eq_ignore_ascii_case(expected) {
                    bail!("SHA-256 mismatch (expected {expected}, got {actual})");
                }
            }
            ensure_not_cancelled(cancel)?;
            report(UpdateProgress::Extracting);
            extract_archive(&archive, &staged)?;
            ensure_not_cancelled(cancel)?;
            validate_package(&staged)?;
            Ok(())
        })();
        match attempt {
            Ok(()) => {
                return Ok(PreparedUpdate {
                    version: info.version.clone(),
                    staged_dir: staged,
                });
            }
            Err(err) => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = fs::remove_dir_all(&base);
                    return Err(err);
                }
                log::warn!("update source {} failed: {err:#}", source.label());
                last_error = Some(err);
            }
        }
    }
    let _ = fs::remove_dir_all(&base);
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no update archive source succeeded")))
}

enum ArchiveSource {
    Local(PathBuf),
    Remote(String),
}

impl ArchiveSource {
    fn label(&self) -> String {
        match self {
            Self::Local(path) => format!("local:{}", path.display()),
            Self::Remote(url) => match url
                .split_once("://")
                .and_then(|(_, rest)| rest.split_once('/'))
            {
                Some((host, _)) => host.to_owned(),
                None => url.clone(),
            },
        }
    }
}

fn archive_sources(info: &UpdateInfo) -> Vec<ArchiveSource> {
    if let Some(local) = info.local_archive.as_deref() {
        return vec![ArchiveSource::Local(local.to_path_buf())];
    }
    let Some(original) = info.asset_url.as_deref() else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    if original.starts_with("https://") || original.starts_with("http://") {
        for prefix in MIRROR_PREFIXES {
            sources.push(ArchiveSource::Remote(format!("{prefix}{original}")));
        }
    }
    sources.push(ArchiveSource::Remote(original.to_owned()));
    sources
}

/// Copy the running executable to `%TEMP%` and start it as the update helper.
/// The caller must exit promptly afterwards so the helper can replace files.
pub fn spawn_apply_helper(prepared: &PreparedUpdate) -> Result<()> {
    let current = std::env::current_exe().context("resolve current executable")?;
    let target_dir = current
        .parent()
        .context("current executable has no parent directory")?
        .to_path_buf();
    let root = update_root();
    fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    let helper = root.join(HELPER_NAME);
    if helper.exists() {
        let _ = fs::remove_file(&helper);
    }
    fs::copy(&current, &helper).with_context(|| format!("copy helper to {}", helper.display()))?;
    Command::new(&helper)
        .arg(APPLY_FLAG)
        .arg(&prepared.staged_dir)
        .arg(&target_dir)
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start update helper {}", helper.display()))?;
    Ok(())
}

/// Entry point of the helper process; returns the process exit code.
pub fn run_apply(request: &ApplyRequest) -> i32 {
    let root = update_root();
    let log_path = root.join("apply.log");
    let result = (|| -> Result<()> {
        wait_for_pid(request.wait_pid, Duration::from_secs(30));
        wait_until_replaceable(&request.target_dir.join(APP_EXE), Duration::from_secs(15))?;
        apply_installed(&request.staged_dir, &request.target_dir)?;
        let exe = request.target_dir.join(APP_EXE);
        Command::new(&exe)
            .current_dir(&request.target_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("launch new version {}", exe.display()))?;
        Ok(())
    })();
    if let Some(base) = request.staged_dir.parent() {
        let _ = fs::remove_dir_all(base);
    }
    match result {
        Ok(()) => {
            let _ = fs::remove_file(&log_path);
            0
        }
        Err(err) => {
            let _ = fs::create_dir_all(&root);
            let _ = fs::write(&log_path, format!("{err:#}\n"));
            1
        }
    }
}

/// Copy staged files over the installation directory, replacing the
/// executable atomically after every other file succeeded. `data/` in the
/// target directory is never touched.
fn apply_installed(staged: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target).with_context(|| format!("create {}", target.display()))?;
    copy_tree(staged, staged, target, true)?;
    let new_exe = staged.join(APP_EXE);
    let target_exe = target.join(APP_EXE);
    let pending = target.join("QSpeedKeyVision.exe.new");
    fs::copy(&new_exe, &pending)
        .with_context(|| format!("stage new executable {}", pending.display()))?;
    let start = Instant::now();
    loop {
        match fs::rename(&pending, &target_exe) {
            Ok(()) => return Ok(()),
            Err(err) if start.elapsed() < Duration::from_secs(10) => {
                let _ = err;
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(err) => {
                let _ = fs::remove_file(&pending);
                return Err(err).with_context(|| format!("replace {}", target_exe.display()));
            }
        }
    }
}

fn copy_tree(root: &Path, dir: &Path, target_root: &Path, skip_exe: bool) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .context("entry outside staging root")?;
        if entry.file_type()?.is_dir() {
            if rel == Path::new("data") {
                continue;
            }
            fs::create_dir_all(target_root.join(rel))?;
            copy_tree(root, &path, target_root, skip_exe)?;
        } else if !(skip_exe && rel == Path::new(APP_EXE)) {
            let dest = target_root.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&path, &dest).with_context(|| format!("write {}", dest.display()))?;
        }
    }
    Ok(())
}

fn wait_for_pid(pid: u32, timeout: Duration) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
            let _ = WaitForSingleObject(handle, millis);
            let _ = CloseHandle(handle);
        }
    }
}

fn wait_until_replaceable(exe: &Path, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        match fs::OpenOptions::new().write(true).open(exe) {
            Ok(_) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(100)),
            Err(err) => {
                return Err(err).with_context(|| format!("{} is still in use", exe.display()));
            }
        }
    }
}

fn validate_package(staged: &Path) -> Result<()> {
    if !staged.join(APP_EXE).is_file() {
        bail!("update archive is missing {APP_EXE}");
    }
    let keys = staged.join("assets").join("keys");
    for required in ["atlas.json", "keys_atlas.bgra"] {
        if !keys.join(required).is_file() {
            bail!("update archive is missing assets/keys/{required}");
        }
    }
    Ok(())
}

fn ensure_not_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("update cancelled");
    }
    Ok(())
}

fn extract_archive(archive: &Path, dest: &Path) -> Result<()> {
    let tar = tar_executable();
    let output = Command::new(&tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("start {}", tar.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "extracting update archive failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }
    Ok(())
}

fn tar_executable() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("tar.exe"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("tar.exe"))
}

/// Copy a local update archive (local feed mode) while reporting the same
/// progress events as a network download.
fn copy_local_archive(
    src: &Path,
    dest: &Path,
    expected_size: Option<u64>,
    cancel: &AtomicBool,
    report: &dyn Fn(UpdateProgress),
) -> Result<()> {
    let total = expected_size.filter(|value| *value > 0).or_else(|| {
        fs::metadata(src)
            .ok()
            .map(|meta| meta.len())
            .filter(|len| *len > 0)
    });
    let mut input =
        fs::File::open(src).with_context(|| format!("open update archive {}", src.display()))?;
    let mut output =
        fs::File::create(dest).with_context(|| format!("create {}", dest.display()))?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut received: u64 = 0;
    report(UpdateProgress::Downloading { received: 0, total });
    loop {
        ensure_not_cancelled(cancel)?;
        let read = input.read(&mut buffer).context("read update archive")?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .context("write update archive")?;
        received += read as u64;
        report(UpdateProgress::Downloading { received, total });
    }
    output.flush().context("flush update archive")?;
    if received == 0 {
        bail!("update archive is empty");
    }
    if let Some(total) = total
        && received != total
    {
        bail!("update archive size mismatch (expected {total}, got {received})");
    }
    Ok(())
}

fn download_archive(
    url: &str,
    dest: &Path,
    expected_size: Option<u64>,
    cancel: &AtomicBool,
    report: &dyn Fn(UpdateProgress),
) -> Result<()> {
    let (host, path) = split_https_url(url)?;
    let agent = wide(&format!("QSpeedKeyVision/{}", env!("CARGO_PKG_VERSION")));
    let host_w = wide(host);
    let verb = wide("GET");
    let path_w = wide(path);
    let headers: Vec<u16> = format!(
        "User-Agent: QSpeedKeyVision/{}\r\nAccept: application/octet-stream\r\n",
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
        WinHttpSetTimeouts(session.0, 5_000, 8_000, 8_000, 30_000)
            .map_err(|_| last_error("WinHttpSetTimeouts"))?;
    }
    let connect = WinHttpHandle(unsafe {
        WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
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
            PCWSTR(path_w.as_ptr()),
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
    let status = http_status(request.0)?;
    if status != 200 {
        bail!("update download returned HTTP {status}");
    }

    let mut content_length: u64 = 0;
    let mut length_size = std::mem::size_of::<u64>() as u32;
    let server_length = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some(&mut content_length as *mut u64 as *mut c_void),
            &mut length_size,
            std::ptr::null_mut(),
        )
        .is_ok()
    }
    .then_some(content_length)
    .filter(|value| *value > 0);
    let total = server_length.or(expected_size).filter(|value| *value > 0);

    let mut file = fs::File::create(dest).with_context(|| format!("create {}", dest.display()))?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut received: u64 = 0;
    let mut last_report = Instant::now() - Duration::from_secs(1);
    let mut last_permille: i64 = -1;
    report(UpdateProgress::Downloading { received: 0, total });
    loop {
        ensure_not_cancelled(cancel)?;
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
        file.write_all(&buffer[..read as usize])
            .context("write update archive")?;
        received += u64::from(read);
        let permille = total
            .map(|total| ((received.min(total) as u128 * 1000) / u128::from(total)) as i64)
            .unwrap_or(-1);
        if last_report.elapsed() >= Duration::from_millis(80) || permille != last_permille {
            report(UpdateProgress::Downloading { received, total });
            last_report = Instant::now();
            last_permille = permille;
        }
    }
    file.flush().context("flush update archive")?;
    drop(file);
    if received == 0 {
        bail!("update archive is empty");
    }
    if let Some(total) = total
        && received != total
    {
        bail!("update archive size mismatch (expected {total}, got {received})");
    }
    report(UpdateProgress::Downloading {
        received,
        total: total.or(Some(received)),
    });
    Ok(())
}

fn split_https_url(url: &str) -> Result<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .context("update URL must use HTTPS")?;
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') {
        bail!("update URL has no valid host");
    }
    Ok((host, path))
}

fn http_status(request: *mut c_void) -> Result<u32> {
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

fn sha256_file(path: &Path) -> Result<String> {
    struct Algorithm(BCRYPT_ALG_HANDLE);
    impl Drop for Algorithm {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                unsafe {
                    let _ = BCryptCloseAlgorithmProvider(self.0, 0);
                }
            }
        }
    }
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                unsafe {
                    let _ = BCryptDestroyHash(self.0);
                }
            }
        }
    }
    fn check(status: NTSTATUS, what: &str) -> Result<()> {
        if status.0 < 0 {
            bail!("{what} failed: 0x{:08X}", status.0 as u32);
        }
        Ok(())
    }
    unsafe {
        let mut raw_alg = BCRYPT_ALG_HANDLE::default();
        check(
            BCryptOpenAlgorithmProvider(
                &mut raw_alg,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            ),
            "BCryptOpenAlgorithmProvider",
        )?;
        let alg = Algorithm(raw_alg);
        let mut object_len: u32 = 0;
        let mut result_len: u32 = 0;
        check(
            BCryptGetProperty(
                BCRYPT_HANDLE(alg.0.0),
                BCRYPT_OBJECT_LENGTH,
                Some(std::slice::from_raw_parts_mut(
                    &mut object_len as *mut u32 as *mut u8,
                    std::mem::size_of::<u32>(),
                )),
                &mut result_len,
                0,
            ),
            "BCryptGetProperty",
        )?;
        let mut object = vec![0u8; object_len as usize];
        let mut raw_hash = BCRYPT_HASH_HANDLE::default();
        check(
            BCryptCreateHash(alg.0, &mut raw_hash, Some(&mut object), None, 0),
            "BCryptCreateHash",
        )?;
        let hash = Hash(raw_hash);
        let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer).context("read update archive")?;
            if read == 0 {
                break;
            }
            check(BCryptHashData(hash.0, &buffer[..read], 0), "BCryptHashData")?;
        }
        let mut digest = [0u8; 32];
        check(BCryptFinishHash(hash.0, &mut digest, 0), "BCryptFinishHash")?;
        let mut text = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(text, "{byte:02x}");
        }
        Ok(text)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("qskv-test-{name}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn remote_archive_tries_mirrors_before_the_original_url() {
        let original = "https://github.com/bg20255/QQSpeedKeyVision/releases/download/v1.0.3/QSpeedKeyVision-v1.0.3-win64.zip";
        let info = UpdateInfo {
            version: "1.0.3".to_owned(),
            tag: "v1.0.3".to_owned(),
            html_url: "https://github.com/bg20255/QQSpeedKeyVision/releases/tag/v1.0.3".to_owned(),
            asset_url: Some(original.to_owned()),
            local_archive: None,
            asset_size: None,
            asset_sha256: None,
        };
        let sources = archive_sources(&info);
        assert_eq!(sources.len(), MIRROR_PREFIXES.len() + 1);
        for (prefix, source) in MIRROR_PREFIXES.iter().zip(&sources) {
            let ArchiveSource::Remote(url) = source else {
                panic!("mirror source should be remote");
            };
            assert_eq!(url, &format!("{prefix}{original}"));
        }
        let ArchiveSource::Remote(last) = sources.last().expect("fallback") else {
            panic!("fallback should be remote");
        };
        assert_eq!(last, original);
    }

    #[test]
    fn local_archive_is_the_only_source_when_present() {
        let info = UpdateInfo {
            version: "1.0.3".to_owned(),
            tag: "v1.0.3".to_owned(),
            html_url: "https://example.invalid".to_owned(),
            asset_url: Some("https://example.invalid/a.zip".to_owned()),
            local_archive: Some(PathBuf::from(r"C://temp//a.zip")),
            asset_size: None,
            asset_sha256: None,
        };
        let sources = archive_sources(&info);
        assert_eq!(sources.len(), 1);
        assert!(
            matches!(&sources[0], ArchiveSource::Local(p) if p == Path::new(r"C://temp//a.zip"))
        );
    }

    #[test]
    fn helper_arguments_are_parsed_strictly() {
        let args: Vec<OsString> = ["--apply-update", r"C:\temp\staged", r"C:\app", "4321"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let parsed = parse_apply_request(&args).expect("valid helper args");
        assert_eq!(parsed.staged_dir, PathBuf::from(r"C:\temp\staged"));
        assert_eq!(parsed.target_dir, PathBuf::from(r"C:\app"));
        assert_eq!(parsed.wait_pid, 4321);

        assert!(parse_apply_request(&[]).is_none());
        assert!(parse_apply_request(&[OsString::from("--apply-update")]).is_none());
        let bad: Vec<OsString> = ["--apply-update", "a", "b", "not-a-pid"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert!(parse_apply_request(&bad).is_none());
        let normal: Vec<OsString> = ["--no-persist"].into_iter().map(OsString::from).collect();
        assert!(parse_apply_request(&normal).is_none());
    }

    #[test]
    fn https_urls_split_into_host_and_path() {
        assert_eq!(
            split_https_url(
                "https://github.com/bg20255/QQSpeedKeyVision/releases/download/v1.0.2/a.zip"
            )
            .expect("url"),
            (
                "github.com",
                "/bg20255/QQSpeedKeyVision/releases/download/v1.0.2/a.zip"
            )
        );
        assert_eq!(
            split_https_url("https://example.com").expect("url"),
            ("example.com", "/")
        );
        assert!(split_https_url("http://example.com/a.zip").is_err());
        assert!(split_https_url("https:///missing-host").is_err());
        assert!(split_https_url("https://user@example.com/a").is_err());
    }

    #[test]
    fn sha256_matches_known_vector() {
        let path = temp_dir("sha").with_extension("bin");
        fs::write(&path, b"abc").expect("write fixture");
        let digest = sha256_file(&path).expect("sha256");
        let _ = fs::remove_file(&path);
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn applying_update_replaces_program_files_and_keeps_user_data() {
        let root = temp_dir("apply");
        let staged = root.join("staged");
        let target = root.join("target");
        fs::create_dir_all(staged.join("assets").join("keys")).expect("staged tree");
        fs::create_dir_all(target.join("assets").join("keys")).expect("target tree");
        fs::create_dir_all(target.join("data").join("logs")).expect("user data");
        fs::write(staged.join(APP_EXE), b"new executable").expect("staged exe");
        fs::write(staged.join("assets").join("keys").join("atlas.json"), b"{}")
            .expect("staged atlas");
        fs::write(
            staged.join("assets").join("keys").join("keys_atlas.bgra"),
            b"new keys",
        )
        .expect("staged keys");
        fs::write(target.join(APP_EXE), b"old executable").expect("old exe");
        fs::write(
            target.join("assets").join("keys").join("atlas.json"),
            b"old",
        )
        .expect("old atlas");
        fs::write(target.join("data").join("config.json"), b"keep").expect("config");
        fs::create_dir_all(staged.join("data")).expect("staged data");
        fs::write(staged.join("data").join("config.json"), b"overwrite?").expect("staged config");

        apply_installed(&staged, &target).expect("apply");

        assert_eq!(
            fs::read(target.join(APP_EXE)).expect("exe"),
            b"new executable"
        );
        assert_eq!(
            fs::read(target.join("assets").join("keys").join("atlas.json")).expect("atlas"),
            b"{}"
        );
        assert_eq!(
            fs::read(target.join("assets").join("keys").join("keys_atlas.bgra")).expect("keys"),
            b"new keys"
        );
        assert_eq!(
            fs::read(target.join("data").join("config.json")).expect("config"),
            b"keep"
        );
        assert!(!target.join("QSpeedKeyVision.exe.new").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
