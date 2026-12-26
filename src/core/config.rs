//! Persistent configuration, launch options, portable storage resolution and
//! resource path discovery.

use crate::core::action::{BindSlot, KeyMap};
use anyhow::{Context as AnyhowContext, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u32 = 5;
pub const SCALE_MIN: f32 = 0.20;
pub const SCALE_MAX: f32 = 2.00;
pub const SCALE_DEFAULT: f32 = 0.65;
pub const OPACITY_MIN: f32 = 0.30;

/// How the overlay reacts to the mouse.
/// * `Edit`   — 编辑模式：悬停显示边框，整块可拖动，边角可缩放。
/// * `Locked` — 锁定模式：固定位置，整块点击穿透到游戏。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    #[default]
    Edit,
    Locked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    /// Top-left position in physical screen pixels; `None` = top-right default.
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub scale: f32,
    pub opacity: f32,
    pub mode: InteractionMode,
    pub always_on_top: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            scale: SCALE_DEFAULT,
            opacity: 1.0,
            mode: InteractionMode::Edit,
            always_on_top: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema: u32,
    /// Canonical virtual-key code for each first/second-column binding slot.
    pub bindings: BTreeMap<BindSlot, u32>,
    pub window: WindowConfig,
    /// Check for and install updates automatically at startup.
    pub auto_check_update: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: SCHEMA_VERSION,
            bindings: KeyMap::default().to_bindings(),
            window: WindowConfig::default(),
            auto_check_update: true,
        }
    }
}

impl Config {
    /// Clamp every field so a hand-edited file can never break layout.
    pub fn sanitised(mut self) -> Self {
        self.schema = SCHEMA_VERSION;
        self.bindings = KeyMap::from_bindings(&self.bindings).to_bindings();
        self.window.scale = clamp_finite(self.window.scale, SCALE_MIN, SCALE_MAX, SCALE_DEFAULT);
        self.window.opacity = clamp_finite(self.window.opacity, OPACITY_MIN, 1.0, 1.0);
        self
    }

    pub fn key_map(&self) -> KeyMap {
        KeyMap::from_bindings(&self.bindings)
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub assets_dir: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub reset_config: bool,
    pub no_persist: bool,
    pub help: bool,
}

impl LaunchOptions {
    pub fn parse<I>(args: I) -> Result<Self>
    where
        I: IntoIterator<Item = OsString>,
    {
        let mut opts = Self::default();
        let mut iter = args.into_iter();
        while let Some(raw) = iter.next() {
            let arg = raw.to_string_lossy().to_string();
            match arg.as_str() {
                "--assets" => {
                    opts.assets_dir = Some(PathBuf::from(option_value(&mut iter, "--assets")?))
                }
                "--config" => {
                    opts.config_path = Some(PathBuf::from(option_value(&mut iter, "--config")?))
                }
                "--reset-config" => opts.reset_config = true,
                "--no-persist" => opts.no_persist = true,
                "-h" | "--help" => opts.help = true,
                other => bail!("未知参数: {other}（使用 --help 查看可用参数）"),
            }
        }
        Ok(opts)
    }
}

fn option_value<I: Iterator<Item = OsString>>(iter: &mut I, flag: &str) -> Result<String> {
    iter.next()
        .map(|v| v.to_string_lossy().to_string())
        .with_context(|| format!("{flag} 需要一个参数"))
}

pub const HELP_TEXT: &str = "\
QSpeedKeyVision - QQ飞车透明键位显示

用法:
  QSpeedKeyVision.exe [选项]

选项:
  --assets <目录>    指定 assets 目录（默认自动查找）
  --config <文件>    指定配置文件（写失败时不自动切换路径）
  --reset-config     忽略已有配置并使用默认值
  --no-persist       本次运行不写配置（调试用）
  -h, --help         显示帮助
";

/// A JSON config file plus its location. Writes are atomic (tmp + rename).
#[derive(Debug)]
pub struct ConfigStore {
    pub path: PathBuf,
    pub config: Config,
    /// True when the path came explicitly from `--config`; never silently
    /// switch to a fallback location in that case.
    pub explicit: bool,
    /// True when the config lives in the portable `<exe>\data\` directory.
    pub portable: bool,
    /// AppData target used only if a portable config save fails at runtime.
    pub fallback_path: Option<PathBuf>,
}

impl ConfigStore {
    pub fn load(path: PathBuf, reset: bool) -> Self {
        let config = if reset || !path.exists() {
            Config::default()
        } else {
            match std::fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|text| serde_json::from_str::<Config>(&text).map_err(Into::into))
            {
                Ok(config) => config.sanitised(),
                Err(err) => {
                    log::warn!("config parse failed ({err}); backing up and using defaults");
                    let backup = path.with_extension("json.broken");
                    if let Err(rename_err) = std::fs::rename(&path, &backup) {
                        log::warn!("config backup to {} failed: {rename_err}", backup.display());
                    }
                    Config::default()
                }
            }
        };
        Self {
            path,
            config,
            explicit: false,
            portable: false,
            fallback_path: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn save(&self) -> Result<()> {
        write_config_file(&self.path, &self.config)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        write_config_file(path, &self.config)
    }
}

fn write_config_file(path: &Path, config: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create config dir {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(config)? + "\n";
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

/// Resolved data locations for this launch.
#[derive(Clone, Debug)]
pub struct StorageLayout {
    /// `<exe_dir>\data` accepted a write probe, so config/log stay portable.
    pub portable: bool,
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    /// AppData config target used when a portable save fails at runtime.
    pub fallback_config_path: PathBuf,
}

fn appdata_base() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

fn localappdata_base() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
}

pub fn appdata_config_path() -> PathBuf {
    appdata_base().join("QSpeedKeyVision").join("config.json")
}

fn appdata_log_path() -> PathBuf {
    localappdata_base()
        .join("QSpeedKeyVision")
        .join("logs")
        .join("qspeed-keyvision.log")
}

/// Previous product config location (`%APPDATA%\Avel\AvelKeys\config.json`),
/// read once on first launch so existing key bindings survive the rename.
fn legacy_config_path() -> PathBuf {
    appdata_base()
        .join("Avel")
        .join("AvelKeys")
        .join("config.json")
}

/// Probe a directory by creating a unique temporary file and deleting it.
fn dir_is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe = dir.join(format!(
        ".qskv-write-test-{}-{stamp}.tmp",
        std::process::id()
    ));
    let ok = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(mut file) => {
            let wrote = file.write_all(b"ok").is_ok();
            drop(file);
            wrote
        }
        Err(_) => false,
    };
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Portable-first storage decision:
/// 1. `<exe_dir>\data` writable → portable config + portable logs;
/// 2. otherwise → `%APPDATA%\QSpeedKeyVision\config.json` and
///    `%LOCALAPPDATA%\QSpeedKeyVision\logs\qspeed-keyvision.log`.
pub fn resolve_storage(exe_dir: &Path) -> StorageLayout {
    let data_dir = exe_dir.join("data");
    let portable = dir_is_writable(&data_dir);
    let fallback_config_path = appdata_config_path();
    let config_path = if portable {
        data_dir.join("config.json")
    } else {
        fallback_config_path.clone()
    };
    let log_path = if portable {
        let logs = data_dir.join("logs");
        if dir_is_writable(&logs) {
            logs.join("qspeed-keyvision.log")
        } else {
            appdata_log_path()
        }
    } else {
        appdata_log_path()
    };
    StorageLayout {
        portable,
        config_path,
        log_path,
        fallback_config_path,
    }
}

/// Copy a previous config (current AppData location, then the old `Avel`
/// location) to `target` when `target` does not exist yet. Sources are kept.
pub fn migrate_config_if_needed(target: &Path) {
    if target.exists() {
        return;
    }
    let current = appdata_config_path();
    let legacy = legacy_config_path();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if current != target {
        candidates.push(current);
    }
    if legacy != target {
        candidates.push(legacy);
    }
    for src in candidates {
        if !src.is_file() {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::copy(&src, target) {
            Ok(_) => {
                log::info!("migrated config {} -> {}", src.display(), target.display());
                return;
            }
            Err(err) => log::warn!(
                "config migration {} -> {} failed: {err}",
                src.display(),
                target.display()
            ),
        }
    }
}

/// Find the runtime assets folder: explicit flag, env var, exe-relative
/// candidates, then the current directory.
pub fn discover_assets(explicit: Option<&Path>, exe_dir: &Path) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = explicit {
        candidates.push(dir.to_path_buf());
    }
    if let Some(dir) = std::env::var_os("QSPEED_ASSETS_DIR") {
        candidates.push(PathBuf::from(dir));
    }
    for relative in ["assets", "../assets", "../../assets", "../../../assets"] {
        candidates.push(exe_dir.join(relative));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets"));
        candidates.push(cwd.join("../assets"));
    }

    for candidate in &candidates {
        if is_valid_assets_dir(candidate) {
            let canonical = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.clone());
            return Ok(strip_verbatim_prefix(canonical));
        }
    }
    let tried = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n  ");
    bail!(
        "未找到有效的 assets 目录（至少需要 keys/atlas.json 与 keys/keys_atlas.bgra）。已尝试:\n  {tried}"
    )
}

/// Core resources required to start: manifest + key bodies. The effects atlas
/// (halo) and branding icon are optional and degrade gracefully.
pub fn is_valid_assets_dir(dir: &Path) -> bool {
    let keys = dir.join("keys");
    keys.join("atlas.json").is_file() && keys.join("keys_atlas.bgra").is_file()
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let cfg = Config::default().sanitised();
        assert_eq!(cfg.schema, SCHEMA_VERSION);
        assert_eq!(cfg.window.scale, SCALE_DEFAULT);
        assert_eq!(cfg.window.scale, 0.65);
        assert_eq!(cfg.window.mode, InteractionMode::Edit);
        assert!(cfg.window.always_on_top);
        assert!(cfg.auto_check_update);
        assert_eq!(cfg.bindings.len(), BindSlot::ALL.len());
    }

    #[test]
    fn config_without_auto_update_field_defaults_to_enabled() {
        let raw = r#"{"schema":5,"bindings":{},"window":{"scale":0.65}}"#;
        let cfg: Config = serde_json::from_str(raw).expect("parse legacy config");
        assert!(cfg.auto_check_update);
    }

    #[test]
    fn dirty_values_are_clamped() {
        let mut cfg = Config::default();
        cfg.window.scale = f32::NAN;
        cfg.window.opacity = 5.0;
        cfg.bindings.insert(BindSlot::DriftShift, 0);
        let cfg = cfg.sanitised();
        assert_eq!(cfg.window.scale, SCALE_DEFAULT);
        assert_eq!(cfg.window.opacity, 1.0);
        // 0 means "explicitly empty" rather than falling back to the default.
        assert_eq!(cfg.bindings[&BindSlot::DriftShift], 0);
    }

    #[test]
    fn corrupt_config_is_backed_up() {
        let dir = std::env::temp_dir().join(format!("qspeed-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ not json").unwrap();
        let store = ConfigStore::load(path.clone(), false);
        assert_eq!(store.config(), &Config::default());
        assert!(path.with_extension("json.broken").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_roundtrip() {
        let dir = std::env::temp_dir().join(format!("qspeed-cfg-round-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut store = ConfigStore::load(path.clone(), true);
        store.config.window.scale = 1.25;
        store
            .config
            .bindings
            .insert(BindSlot::ForwardUp, b'8' as u32);
        store.save().unwrap();
        let loaded = ConfigStore::load(path, false);
        assert_eq!(loaded.config().window.scale, 1.25);
        assert_eq!(
            loaded.config().key_map().key(BindSlot::ForwardUp),
            b'8' as u32
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_storage_prefers_exe_data_when_writable() {
        let dir = std::env::temp_dir().join(format!("qspeed-storage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let layout = resolve_storage(&dir);
        assert!(layout.portable);
        assert_eq!(layout.config_path, dir.join("data").join("config.json"));
        assert_eq!(
            layout.log_path,
            dir.join("data").join("logs").join("qspeed-keyvision.log")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_to_explicit_target_does_not_touch_store_path() {
        let dir = std::env::temp_dir().join(format!("qspeed-fallback-{}", std::process::id()));
        let primary = dir.join("data").join("config.json");
        let fallback = dir.join("appdata").join("config.json");
        let store = ConfigStore::load(primary.clone(), true);
        store.save_to(&fallback).unwrap();
        assert!(!primary.exists());
        assert!(fallback.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
