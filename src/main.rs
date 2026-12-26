//! QSpeedKeyVision entry point.
//!
//! Boot order: logging → CLI → single instance → config → assets discovery →
//! native app loop. The binary is a Windows-subsystem executable, so every
//! pre-UI failure is written to the log and shown in a native message box
//! instead of vanishing.
//!
//! The executable embeds a `requireAdministrator` manifest (see `build.rs`),
//! so it always starts elevated and runs at the same integrity level as the
//! game; no runtime elevation logic lives here.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("QSpeedKeyVision targets Windows only.");

use q_speed_key_vision::core::config::{self, ConfigStore, LaunchOptions, StorageLayout};
use q_speed_key_vision::core::messages::MSG_OPEN_SETTINGS;
use q_speed_key_vision::platform::window::{fatal_dialog, info_dialog, wide};
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
use windows::core::PCWSTR;

const SINGLE_INSTANCE_MUTEX: &str = "Local\\QSpeedKeyVision.SingleInstance";
const MESSAGE_WINDOW_CLASS: &str = "QSpeedKeyVisionMessageWindow";

struct SingleInstance(Option<HANDLE>);

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(request) = q_speed_key_vision::platform::updater::parse_apply_request(&args) {
        std::process::exit(q_speed_key_vision::platform::updater::run_apply(&request));
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let storage = config::resolve_storage(&exe_dir);
    if let Err(err) = q_speed_key_vision::core::log::init(&storage.log_path) {
        eprintln!(
            "failed to initialise log at {}: {err:#}",
            storage.log_path.display()
        );
    }
    std::panic::set_hook(Box::new(|info| {
        log::error!("panic: {info}");
        eprintln!("panic: {info}");
    }));
    let code = run(&storage, &exe_dir);
    if code != 0 {
        std::process::exit(code);
    }
}

fn run(storage: &StorageLayout, exe_dir: &Path) -> i32 {
    let options = match LaunchOptions::parse(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            fail("参数错误", &format!("{err:#}\n\n{}", config::HELP_TEXT));
            return 2;
        }
    };
    if options.help {
        print!("{}", config::HELP_TEXT);
        return 0;
    }

    let Some(_instance) = acquire_single_instance() else {
        if activate_existing_instance() {
            log::info!("another instance is running; requested settings window");
        } else {
            info_dialog("已在运行", "QSpeedKeyVision 已在运行，请查看系统托盘图标。");
        }
        return 0;
    };

    // Remove autostart values older builds may have written to
    // HKCU\...\Run; they are unused by this elevation-required build.
    q_speed_key_vision::platform::startup::cleanup_legacy_autostart();

    let explicit_config = options.config_path.clone();
    let config_path = explicit_config
        .clone()
        .unwrap_or_else(|| storage.config_path.clone());
    if explicit_config.is_none() && !options.reset_config {
        config::migrate_config_if_needed(&config_path);
    }
    let mut store = ConfigStore::load(config_path, options.reset_config);
    store.explicit = explicit_config.is_some();
    store.portable = explicit_config.is_none() && storage.portable;
    store.fallback_path = if explicit_config.is_none() && storage.portable {
        Some(storage.fallback_config_path.clone())
    } else {
        None
    };

    let assets_dir = match config::discover_assets(options.assets_dir.as_deref(), exe_dir) {
        Ok(dir) => dir,
        Err(err) => {
            fail(
                "资源加载失败",
                &format!(
                    "{err:#}\n\n请确认 assets 文件夹与 QSpeedKeyVision.exe 位于同一目录，\n或使用 --assets <目录> 指定素材位置。"
                ),
            );
            return 1;
        }
    };

    log::info!(
        "QSpeedKeyVision {} | exe_dir={} | assets={} | config={} | log={} | portable={}",
        env!("CARGO_PKG_VERSION"),
        exe_dir.display(),
        assets_dir.display(),
        store.path.display(),
        storage.log_path.display(),
        store.portable
    );

    q_speed_key_vision::platform::window::init_common_controls();
    match q_speed_key_vision::app::run(store, options, &assets_dir, storage) {
        Ok(()) => 0,
        Err(err) => {
            fail("运行失败", &format!("{err:#}"));
            1
        }
    }
}

/// Returns `None` when another instance already owns the session mutex.
fn acquire_single_instance() -> Option<SingleInstance> {
    let name = wide(SINGLE_INSTANCE_MUTEX);
    match unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) } {
        Ok(handle) => {
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already_exists {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                None
            } else {
                Some(SingleInstance(Some(handle)))
            }
        }
        Err(err) => {
            // Never block startup solely because the mutex could not be made.
            log::warn!("single-instance mutex unavailable: {err:?}");
            Some(SingleInstance(None))
        }
    }
}

/// Bring the running instance's Settings window to the foreground.
fn activate_existing_instance() -> bool {
    let class_w = wide(MESSAGE_WINDOW_CLASS);
    for _ in 0..40 {
        let found: windows::core::Result<HWND> =
            unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR(std::ptr::null())) };
        if let Ok(hwnd) = found
            && !hwnd.0.is_null()
        {
            unsafe {
                let _ = PostMessageW(Some(hwnd), MSG_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn fail(title: &str, message: &str) {
    log::error!("{title}: {message}");
    fatal_dialog(title, message);
}
