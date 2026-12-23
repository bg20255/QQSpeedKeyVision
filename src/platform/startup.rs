//! Removes autostart entries written by older versions (`QSpeedKeyVision` /
//! `AvelKeys` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
//!
//! The executable requests administrator rights through its manifest and is
//! started manually; Windows does not auto-start elevated binaries from the
//! per-user `Run` key, so these values are obsolete. They are deleted on a
//! best-effort basis at startup.

use crate::platform::window::wide;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
};
use windows::core::PCWSTR;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const LEGACY_VALUES: [&str; 2] = ["QSpeedKeyVision", "AvelKeys"];

/// Remove the autostart values written by previous versions, if present.
pub fn cleanup_legacy_autostart() {
    let subkey = wide(RUN_KEY);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if status != ERROR_SUCCESS {
        return;
    }
    for name in LEGACY_VALUES {
        let value = wide(name);
        let status = unsafe { RegDeleteValueW(key, PCWSTR(value.as_ptr())) };
        if status == ERROR_SUCCESS {
            log::info!("removed legacy autostart entry: {name}");
        } else if status != ERROR_FILE_NOT_FOUND {
            log::warn!("failed to remove legacy autostart entry {name}: {status:?}");
        }
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
}
