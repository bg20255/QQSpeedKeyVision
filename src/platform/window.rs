//! Win32 helpers shared by the overlay, tray, settings window and bootstrap.

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::Once;
use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK,
    MessageBoxW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SW_SHOWNORMAL, SystemParametersInfoW,
};
use windows::core::PCWSTR;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Effective DPI scale of the monitor hosting `hwnd` (1.0 at 96 DPI).
pub fn dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi >= 48 { dpi as f32 / 96.0 } else { 1.0 }
}

/// Work area (screen minus taskbar) of the monitor nearest to `hwnd`.
#[allow(non_snake_case)]
pub fn work_area(hwnd: HWND) -> RECT {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcWork;
        }
    }
    fallback_work_area()
}

/// Primary monitor work area, used before any window exists.
pub fn primary_work_area() -> RECT {
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut core::ffi::c_void),
            Default::default(),
        )
    };
    if ok.is_ok() && rect.right > rect.left && rect.bottom > rect.top {
        rect
    } else {
        fallback_work_area()
    }
}

fn fallback_work_area() -> RECT {
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1280);
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(720);
    RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h - 48,
    }
}

/// Keep a window of `size` inside `area`; when it is larger than the work area
/// align its top-left corner so no part is lost off-screen.
pub fn clamp_to_area(x: i32, y: i32, width: i32, height: i32, area: RECT) -> (i32, i32) {
    let max_x = (area.right - width).max(area.left);
    let max_y = (area.bottom - height).max(area.top);
    (x.clamp(area.left, max_x), y.clamp(area.top, max_y))
}

pub fn cursor_pos() -> POINT {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    point
}

pub fn screen_to_client(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut point = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut point);
    }
    (point.x, point.y)
}

/// Open a folder in Explorer via the shell.
pub fn open_folder(path: &Path) -> Result<()> {
    let verb = wide("open");
    let target = wide(&path.to_string_lossy());
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        anyhow::bail!("ShellExecuteW failed ({:?})", result.0);
    }
    Ok(())
}

/// Open an https URL with the user's default browser.
pub fn open_url(url: &str) -> Result<()> {
    let verb = wide("open");
    let target = wide(url);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        anyhow::bail!("ShellExecuteW failed ({:?})", result.0);
    }
    Ok(())
}

/// Reveal `path` in File Explorer with the file selected; falls back to its
/// parent folder when the file does not exist yet.
pub fn reveal_in_explorer(path: &Path) -> Result<()> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            return open_folder(parent);
        }
        anyhow::bail!("路径不存在：{}", path.display());
    }
    let verb = wide("open");
    let exe = wide("explorer.exe");
    let args = wide(&format!("/select,\"{}\"", path.display()));
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(exe.as_ptr()),
            PCWSTR(args.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        anyhow::bail!("ShellExecuteW failed ({:?})", result.0);
    }
    Ok(())
}

/// Copy `text` to the clipboard as `CF_UNICODETEXT`.
pub fn copy_to_clipboard(text: &str) -> Result<()> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * std::mem::size_of::<u16>();
    unsafe {
        OpenClipboard(None).context("OpenClipboard failed")?;
        let result = (|| -> Result<()> {
            EmptyClipboard().context("EmptyClipboard failed")?;
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes).context("GlobalAlloc failed")?;
            let ptr = GlobalLock(handle) as *mut u16;
            if ptr.is_null() {
                anyhow::bail!("GlobalLock failed");
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            let _ = GlobalUnlock(handle);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(handle.0)))
                .context("SetClipboardData failed")?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn fatal_dialog(title: &str, message: &str) {
    let title_w = wide(&format!("QSpeedKeyVision · {title}"));
    let message_w = wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn warn_dialog(title: &str, message: &str) {
    let title_w = wide(&format!("QSpeedKeyVision · {title}"));
    let message_w = wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
    }
}

pub fn info_dialog(title: &str, message: &str) {
    let title_w = wide(&format!("QSpeedKeyVision · {title}"));
    let message_w = wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Format a Win32 error as `message (0xCODE)` for logs and dialogs.
pub fn describe_os_error(err: &windows::core::Error) -> String {
    format!("{} (0x{:08X})", err.message(), err.code().0 as u32)
}

static COMMON_CONTROLS: Once = Once::new();

/// Activate Common Controls v6 visual styles. The manifest selects v6; this
/// call loads the control classes before any settings window is created.
pub fn init_common_controls() {
    COMMON_CONTROLS.call_once(|| {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: windows::Win32::UI::Controls::INITCOMMONCONTROLSEX_ICC(
                ICC_STANDARD_CLASSES.0 | ICC_WIN95_CLASSES.0 | ICC_BAR_CLASSES.0,
            ),
        };
        unsafe {
            let _ = InitCommonControlsEx(&icc);
        }
    });
}
