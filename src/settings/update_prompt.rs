//! Native confirmation window shown when a newer release is found.
//!
//! It lists the current version, the new version, the package size and the
//! verification method, then lets the user start the update or skip it. The
//! chosen action is posted to the About window as `WM_UPDATE_DECISION`.

use super::controls as ctl;
use crate::platform::update::UpdateInfo;
use crate::platform::window;
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_WINDOW, DeleteObject, EndPaint, FillRect, GetSysColorBrush, HDC, HFONT,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, HICON, IDC_ARROW, IMAGE_ICON, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW,
    PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNORMAL, SetForegroundWindow, SetWindowLongPtrW,
    ShowWindow, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_KEYDOWN,
    WM_NCDESTROY, WM_PAINT, WNDCLASSEXW, WS_CAPTION, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_SYSMENU,
};
use windows::core::PCWSTR;

const CLASS_NAME: &str = "QSpeedKeyVisionUpdatePrompt";
const CLIENT_W: i32 = 480;
const CLIENT_H: i32 = 258;

/// Posted to the owning About window with wParam 1 (update) or 0 (skip).
pub const WM_UPDATE_DECISION: u32 = WM_APP + 0x42;

const IDC_ICON: usize = 600;
const IDC_HEADING: usize = 601;
const IDC_SUBHEADING: usize = 602;
const IDC_GROUP: usize = 603;
const IDC_UPDATE_NOW: usize = 610;
const IDC_UPDATE_LATER: usize = 611;

const BN_CLICKED: u32 = 0;

/// Text shown by the confirmation window. Kept separate from window creation
/// so formatting can be verified by unit tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCopy {
    pub heading: String,
    pub subheading: String,
    pub details: Vec<String>,
}

pub fn prompt_copy(info: &UpdateInfo, current_version: &str) -> PromptCopy {
    let size = match info.asset_size {
        Some(bytes) if bytes > 0 => format_size(bytes),
        _ => "以下载结果为准".to_owned(),
    };
    let verification = match info.asset_sha256.as_deref() {
        Some(hash) if !hash.trim().is_empty() => "SHA-256 摘要校验",
        _ => "解压后检查必需文件",
    };
    PromptCopy {
        heading: format!("发现新版本 v{}", info.version),
        subheading: format!("当前版本 v{current_version}。是否立即下载并安装此更新？"),
        details: vec![
            format!("最新版本：v{}", info.version),
            format!("更新包大小：{size}"),
            format!("校验方式：{verification}"),
            "更新方式：自动下载、校验并替换程序文件，完成后自动重启。".to_owned(),
            "配置与日志保留不变。".to_owned(),
        ],
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!(
            "{:.2} MB（{} 字节）",
            bytes as f64 / (1024.0 * 1024.0),
            group_digits(bytes)
        )
    } else if bytes >= 1024 {
        format!(
            "{:.1} KB（{} 字节）",
            bytes as f64 / 1024.0,
            group_digits(bytes)
        )
    } else {
        format!("{bytes} 字节")
    }
}

fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub struct UpdatePrompt {
    hwnd: HWND,
    notify: HWND,
    font: HFONT,
    title_font: HFONT,
    decided: bool,
}

static REGISTER_CLASS: Once = Once::new();

impl UpdatePrompt {
    pub fn create(
        owner: HWND,
        notify: HWND,
        info: UpdateInfo,
        current_version: &str,
    ) -> Result<Rc<RefCell<Self>>> {
        register_class()?;
        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        ctl::set_ui_scale(scale);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (CLIENT_W as f32 * scale).round() as i32,
            bottom: (CLIENT_H as f32 * scale).round() as i32,
        };
        unsafe {
            AdjustWindowRectExForDpi(&mut rect, style, false, Default::default(), dpi)
                .context("AdjustWindowRectExForDpi(prompt) failed")?;
        }
        let outer_w = rect.right - rect.left;
        let outer_h = rect.bottom - rect.top;
        let area = window::primary_work_area();
        let x = area.left + ((area.right - area.left - outer_w) / 2).max(0);
        let y = area.top + ((area.bottom - area.top - outer_h) / 2).max(0);

        let module = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW failed")?;
        let class_w = window::wide(CLASS_NAME);
        let title_w = window::wide("QSpeedKeyVision 更新");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                x,
                y,
                outer_w,
                outer_h,
                Some(owner),
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .context("CreateWindowExW(update prompt) failed")?;

        let font = super::create_ui_font();
        let title_font = super::about::create_title_font();
        let window = Rc::new(RefCell::new(Self {
            hwnd,
            notify,
            font,
            title_font,
            decided: false,
        }));
        let ptr = Rc::as_ptr(&window) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        }
        window.borrow_mut().build_controls(&info, current_version);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
        Ok(window)
    }

    fn build_controls(&mut self, info: &UpdateInfo, current_version: &str) {
        let h = self.hwnd;
        let f = self.font;
        let copy = prompt_copy(info, current_version);
        let icon = unsafe { GetModuleHandleW(None) }
            .ok()
            .map(|m| {
                let px = (32.0 * ctl::ui_scale()).round() as i32;
                unsafe {
                    LoadImageW(
                        Some(HINSTANCE(m.0)),
                        PCWSTR(std::ptr::without_provenance(1usize)),
                        IMAGE_ICON,
                        px,
                        px,
                        LR_DEFAULTCOLOR,
                    )
                }
            })
            .and_then(|r| r.ok())
            .map(|handle| HICON(handle.0))
            .unwrap_or_default();

        ctl::icon(h, icon, IDC_ICON, 20, 18, 32, 32);
        ctl::label(
            h,
            &copy.heading,
            IDC_HEADING,
            64,
            14,
            410,
            26,
            self.title_font,
        );
        ctl::label(h, &copy.subheading, IDC_SUBHEADING, 64, 42, 410, 18, f);
        ctl::group(h, "更新信息", IDC_GROUP, 14, 72, 452, 132, f);
        for (index, line) in copy.details.iter().enumerate() {
            ctl::label(h, line, 0, 28, 92 + index as i32 * 22, 424, 18, f);
        }
        ctl::default_button(h, "立即更新", IDC_UPDATE_NOW, 268, 216, 92, 28, f);
        ctl::button(h, "暂不更新", IDC_UPDATE_LATER, 370, 216, 96, 28, f);
    }

    fn decide(&mut self, accept: bool) {
        if self.decided {
            return;
        }
        self.decided = true;
        let decision = if accept { 1 } else { 0 };
        if let Err(err) = unsafe {
            PostMessageW(
                Some(self.notify),
                WM_UPDATE_DECISION,
                WPARAM(decision),
                LPARAM(0),
            )
        } {
            log::warn!(
                "update prompt decision not delivered: {}",
                window::describe_os_error(&err)
            );
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn wnd_proc(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if code == BN_CLICKED {
                    match id {
                        IDC_UPDATE_NOW => self.decide(true),
                        IDC_UPDATE_LATER => self.decide(false),
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 as u32 == VK_ESCAPE.0 as u32 => {
                self.decide(false);
                LRESULT(0)
            }
            WM_CLOSE => {
                self.decide(false);
                LRESULT(0)
            }
            WM_ERASEBKGND => {
                let mut rect = RECT::default();
                unsafe {
                    let _ = GetClientRect(self.hwnd, &mut rect);
                    let brush = GetSysColorBrush(COLOR_WINDOW);
                    FillRect(HDC(wparam.0 as *mut core::ffi::c_void), &rect, brush);
                }
                LRESULT(1)
            }
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                unsafe {
                    let _ = BeginPaint(self.hwnd, &mut ps);
                    let _ = EndPaint(self.hwnd, &ps);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(self.hwnd, msg, wparam, lparam) },
        }
    }
}

impl Drop for UpdatePrompt {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
        for font in [self.font, self.title_font] {
            if !font.0.is_null() {
                unsafe {
                    let _ = DeleteObject(font.into());
                }
            }
        }
        self.font = HFONT::default();
        self.title_font = HFONT::default();
    }
}

fn register_class() -> Result<()> {
    let mut result = Ok(());
    REGISTER_CLASS.call_once(|| {
        let module = match unsafe { GetModuleHandleW(None) } {
            Ok(m) => m,
            Err(err) => {
                result = Err(anyhow::anyhow!("GetModuleHandleW failed: {err:?}"));
                return;
            }
        };
        let class_w = window::wide(CLASS_NAME);
        let icon = unsafe {
            LoadImageW(
                Some(HINSTANCE(module.0)),
                PCWSTR(std::ptr::without_provenance(1usize)),
                IMAGE_ICON,
                32,
                32,
                LR_DEFAULTCOLOR,
            )
        }
        .ok()
        .map(|handle| HICON(handle.0))
        .unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(prompt_proc),
            hInstance: HINSTANCE(module.0),
            hIcon: icon,
            hIconSm: icon,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            result = Err(anyhow::anyhow!("RegisterClassExW(update prompt) failed"));
        }
    });
    result
}

unsafe extern "system" fn prompt_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<UpdatePrompt>;
    if raw.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_CTLCOLORSTATIC {
        let dc = HDC(wparam.0 as *mut core::ffi::c_void);
        unsafe {
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0));
        }
        return LRESULT(unsafe { GetSysColorBrush(COLOR_WINDOW) }.0 as isize);
    }
    let cell = unsafe { &*raw };
    match cell.try_borrow_mut() {
        Ok(mut prompt) => prompt.wnd_proc(msg, wparam, lparam),
        Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(size: Option<u64>, sha: Option<&str>) -> UpdateInfo {
        UpdateInfo {
            version: "1.0.4".to_owned(),
            tag: "v1.0.4".to_owned(),
            html_url: "https://example.invalid/releases/tag/v1.0.4".to_owned(),
            asset_url: None,
            local_archive: None,
            asset_size: size,
            asset_sha256: sha.map(str::to_owned),
        }
    }

    #[test]
    fn prompt_copy_lists_versions_size_and_verification() {
        let copy = prompt_copy(&sample(Some(3_714_762), Some("abcdef")), "1.0.3");
        assert_eq!(copy.heading, "发现新版本 v1.0.4");
        assert!(copy.subheading.contains("当前版本 v1.0.3"));
        assert!(copy.subheading.contains("是否立即下载并安装"));
        assert!(copy.details.contains(&"最新版本：v1.0.4".to_owned()));
        assert!(
            copy.details
                .contains(&"更新包大小：3.54 MB（3,714,762 字节）".to_owned())
        );
        assert!(
            copy.details
                .contains(&"校验方式：SHA-256 摘要校验".to_owned())
        );
    }

    #[test]
    fn prompt_copy_falls_back_when_size_and_digest_are_unknown() {
        let copy = prompt_copy(&sample(None, Some("  ")), "1.0.3");
        assert!(
            copy.details
                .contains(&"更新包大小：以下载结果为准".to_owned())
        );
        assert!(
            copy.details
                .contains(&"校验方式：解压后检查必需文件".to_owned())
        );
    }

    #[test]
    fn size_formatting_uses_readable_units() {
        assert_eq!(format_size(3_714_762), "3.54 MB（3,714,762 字节）");
        assert_eq!(format_size(126_400), "123.4 KB（126,400 字节）");
        assert_eq!(format_size(512), "512 字节");
        assert_eq!(group_digits(1_234_567), "1,234,567");
        assert_eq!(group_digits(999), "999");
    }
}
