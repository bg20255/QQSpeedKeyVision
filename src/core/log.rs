//! Dependency-free append-only file logger. The release binary is a Windows
//! subsystem executable, so the log file is the primary diagnostics channel.

use anyhow::{Context, Result};
use log::{LevelFilter, Log, Metadata, Record};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct FileLogger {
    file: Mutex<File>,
    level: LevelFilter,
    started: Instant,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let elapsed = self.started.elapsed().as_secs_f32();
        let line = format!(
            "[{elapsed:8.3}s] {:<5} {:<20} {}\n",
            record.level().as_str(),
            record.target(),
            record.args()
        );
        if let Ok(mut file) = self.file.lock() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}

static INSTALLED: OnceLock<()> = OnceLock::new();

pub fn init(log_path: &Path) -> Result<()> {
    if INSTALLED.get().is_some() {
        return Ok(());
    }
    let level = std::env::var("QSPEED_LOG")
        .ok()
        .and_then(|v| v.parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::Info);
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("open log {}", log_path.display()))?;
    let logger = FileLogger {
        file: Mutex::new(file),
        level,
        started: Instant::now(),
    };
    log::set_boxed_logger(Box::new(logger)).context("install logger")?;
    log::set_max_level(level);
    let _ = INSTALLED.set(());
    log::info!(
        "----- QSpeedKeyVision {} starting -----",
        env!("CARGO_PKG_VERSION")
    );
    Ok(())
}
