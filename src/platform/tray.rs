//! Notification-area icon lifecycle (Shell_NotifyIconW).

use crate::core::messages::MSG_TRAY;
use crate::platform::window::wide;
use anyhow::{Result, bail};
use std::path::Path;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetSystemMetrics, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR,
    LR_LOADFROMFILE, LoadIconW, LoadImageW, SM_CXSMICON, SM_CYSMICON,
};
use windows::core::PCWSTR;

pub struct TrayIcon {
    hwnd: HWND,
    uid: u32,
    icon: HICON,
    owned_icon: bool,
    added: bool,
}

impl TrayIcon {
    pub fn install(hwnd: HWND, icon_path: &Path, tooltip: &str) -> Result<Self> {
        let (icon, owned_icon) = load_icon(icon_path);
        if icon.0.is_null() {
            bail!("无法加载托盘图标: {}", icon_path.display());
        }
        let mut tray = Self {
            hwnd,
            uid: 1,
            icon,
            owned_icon,
            added: false,
        };
        let mut data = tray.base_data(tooltip);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = MSG_TRAY;
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool();
        if !ok {
            if owned_icon {
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
            bail!("Shell_NotifyIconW(NIM_ADD) 失败");
        }
        tray.added = true;
        Ok(tray)
    }

    fn base_data(&self, tooltip: &str) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.uid,
            hIcon: self.icon,
            ..Default::default()
        };
        let encoded: Vec<u16> = tooltip.encode_utf16().take(127).collect();
        data.szTip[..encoded.len()].copy_from_slice(&encoded);
        data
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let data = self.base_data("");
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            self.added = false;
        }
        if self.owned_icon && !self.icon.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

fn load_icon(path: &Path) -> (HICON, bool) {
    // Prefer the multi-size icon embedded in the executable (resource ID 1);
    // the external branding file is only a fallback.
    if let Ok(module) = unsafe { GetModuleHandleW(None) } {
        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);
        if let Ok(handle) = unsafe {
            LoadImageW(
                Some(HINSTANCE(module.0)),
                PCWSTR(std::ptr::without_provenance(1usize)),
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR,
            )
        } && !handle.0.is_null()
        {
            return (HICON(handle.0), true);
        }
    }
    if path.is_file() {
        let path_w = wide(&path.to_string_lossy());
        if let Ok(handle) = unsafe {
            LoadImageW(
                None,
                PCWSTR(path_w.as_ptr()),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE,
            )
        } && !handle.0.is_null()
        {
            return (HICON(handle.0), true);
        }
    }
    let fallback = unsafe { LoadIconW(None, IDI_APPLICATION) }
        .unwrap_or(HICON(HANDLE(std::ptr::null_mut()).0));
    (fallback, false)
}
