//! Native Win32 settings window (no dialog resources, no UI framework).
//!
//! Three groups on one page: first/second-column keys, window/interaction, general.
//! Common Controls v6 (enabled via the application manifest + InitCommonControlsEx)
//! supplies the modern Windows 10/11 visual style for every control.

mod about;
mod controls;
mod update_prompt;

pub use about::{AboutInfo, AboutWindow};

use crate::core::action::{BIND_ROWS, BindSlot, key_name, key_text, slot_label};
use crate::core::config::{Config, InteractionMode, OPACITY_MIN, SCALE_MAX, SCALE_MIN};
use crate::core::messages::{MSG_APPLY_CONFIG, MSG_OPEN_ABOUT};
use crate::core::session::Session;
use crate::platform::window;
use anyhow::{Context, Result};
use controls as ctl;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Once;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteObject, EndPaint, FW_NORMAL, FillRect, GetSysColorBrush, HDC, HFONT,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, IDC_ARROW, IDYES, LoadCursorW, LoadIconW, MB_DEFBUTTON2, MB_ICONWARNING,
    MB_YESNO, MessageBoxW, PostMessageW, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
    SW_SHOWNORMAL, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_HSCROLL, WM_NCDESTROY, WM_PAINT, WNDCLASSEXW, WS_CAPTION,
    WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::PCWSTR;

const CLASS_NAME: &str = "QSpeedKeyVisionSettingsWindow";
const TITLE: &str = "QSpeedKeyVision 设置";
const CLIENT_W: i32 = 588;
const CLIENT_H: i32 = 594;

const IDC_INFO: usize = 90;
/// 7 rows x 2 columns: field ids 100..113, edit buttons 120..133.
const BIND_CELLS: usize = 14;
const IDC_BIND_FIELD_BASE: usize = 100;
const IDC_BIND_BUTTON_BASE: usize = 120;
const IDC_RESET_KEYS: usize = 140;
const IDC_SCALE: usize = 200;
const IDC_SCALE_VALUE: usize = 201;
const IDC_OPACITY: usize = 202;
const IDC_OPACITY_VALUE: usize = 203;
const IDC_ALWAYS_TOP: usize = 204;
const IDC_LOCKED: usize = 205;
const IDC_OPEN_CONFIG: usize = 401;
const IDC_RESET_ALL: usize = 402;
const IDC_ABOUT: usize = 403;
const IDC_CLOSE: usize = 404;
const IDC_FOOTNOTE: usize = 405;
const IDC_ADMIN_NOTICE: usize = 406;
const IDC_AUTO_UPDATE_CHECK: usize = 407;

const BN_CLICKED: u32 = 0;

pub struct SettingsWindow {
    hwnd: HWND,
    msg_hwnd: HWND,
    session: Rc<RefCell<Session>>,
    font: HFONT,
    visible: bool,
}

static REGISTER_CLASS: Once = Once::new();

impl SettingsWindow {
    pub fn create(msg_hwnd: HWND, session: Rc<RefCell<Session>>) -> Result<Rc<RefCell<Self>>> {
        register_class()?;
        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        ctl::set_ui_scale(scale);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (CLIENT_W as f32 * scale).round() as i32,
            bottom: (CLIENT_H as f32 * scale).round() as i32,
        };
        unsafe {
            AdjustWindowRectExForDpi(&mut rect, style, false, Default::default(), dpi)
                .context("AdjustWindowRectExForDpi failed")?;
        }
        let outer_w = rect.right - rect.left;
        let outer_h = rect.bottom - rect.top;
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let x = ((screen_w - outer_w) / 2).max(0);
        let y = ((screen_h - outer_h) / 2).max(0);

        let module = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW failed")?;
        let class_w = window::wide(CLASS_NAME);
        let title_w = window::wide(TITLE);
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                x,
                y,
                outer_w,
                outer_h,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .context("CreateWindowExW(settings) failed")?;

        let font = create_ui_font();
        let window = Rc::new(RefCell::new(Self {
            hwnd,
            msg_hwnd,
            session,
            font,
            visible: false,
        }));
        let ptr = Rc::as_ptr(&window) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        }
        {
            let mut guard = window.borrow_mut();
            guard.build_controls();
            guard.refresh_all();
        }
        Ok(window)
    }

    pub fn open(&mut self) {
        self.refresh_all();
        self.visible = true;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Refresh controls after a change made outside this window (tray, hotkey,
    /// interactive overlay resize).
    pub fn refresh_external(&mut self) {
        self.refresh_all();
    }

    fn notify_apply(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.msg_hwnd), MSG_APPLY_CONFIG, WPARAM(0), LPARAM(0));
        }
    }

    fn set_info(&self, text: &str) {
        ctl::set_text(ctl::control(self.hwnd, IDC_INFO), text);
    }

    fn build_controls(&mut self) {
        let h = self.hwnd;
        let f = self.font;

        // ---------------- 按键映射 ----------------
        ctl::group(
            h,
            "按键映射（第一按键 / 第二按键）",
            10,
            14,
            10,
            560,
            300,
            f,
        );
        ctl::label(
            h,
            "点「修改」按新键，Delete 清空，Esc 取消；冲突自动互换。",
            IDC_INFO,
            28,
            28,
            432,
            18,
            f,
        );
        ctl::button(h, "恢复默认", IDC_RESET_KEYS, 470, 24, 88, 26, f);
        ctl::label(h, "功能名称", 30, 24, 54, 84, 18, f);
        ctl::label(h, "第一按键", 31, 114, 54, 104, 18, f);
        ctl::label(h, "第二按键", 32, 286, 54, 104, 18, f);
        for (row_idx, row) in BIND_ROWS.iter().enumerate() {
            let y = 76 + row_idx as i32 * 29;
            let primary_idx = row_idx * 2;
            let secondary_idx = primary_idx + 1;
            ctl::label(h, row.title, 20 + row_idx, 24, y + 4, 86, 18, f);
            ctl::key_field(h, IDC_BIND_FIELD_BASE + primary_idx, 114, y, 104, 24, f);
            ctl::button(
                h,
                "修改",
                IDC_BIND_BUTTON_BASE + primary_idx,
                222,
                y,
                54,
                24,
                f,
            );
            ctl::key_field(h, IDC_BIND_FIELD_BASE + secondary_idx, 286, y, 104, 24, f);
            if row.secondary.is_some() {
                ctl::button(
                    h,
                    "修改",
                    IDC_BIND_BUTTON_BASE + secondary_idx,
                    394,
                    y,
                    54,
                    24,
                    f,
                );
            } else {
                ctl::label(h, "无", 40 + row_idx, 394, y + 4, 44, 18, f);
            }
        }

        // ---------------- 窗口与交互 ----------------
        ctl::group(h, "窗口与交互", 11, 14, 318, 560, 124, f);
        ctl::label(h, "键位大小", 30, 28, 342, 70, 18, f);
        ctl::trackbar(
            h,
            IDC_SCALE,
            104,
            336,
            220,
            26,
            (SCALE_MIN * 100.0).round() as i32,
            (SCALE_MAX * 100.0).round() as i32,
            10,
        );
        ctl::label(h, "100%", IDC_SCALE_VALUE, 332, 342, 52, 18, f);
        ctl::label(h, "拖边缘 / Ctrl+滚轮 缩放", 31, 394, 342, 168, 18, f);
        ctl::label(h, "不透明度", 32, 28, 374, 70, 18, f);
        ctl::trackbar(
            h,
            IDC_OPACITY,
            104,
            368,
            220,
            26,
            (OPACITY_MIN * 100.0).round() as i32,
            100,
            10,
        );
        ctl::label(h, "100%", IDC_OPACITY_VALUE, 332, 374, 52, 18, f);
        ctl::checkbox(h, "始终置顶", IDC_ALWAYS_TOP, 28, 402, 92, 22, f);
        ctl::checkbox(h, "锁定模式", IDC_LOCKED, 130, 402, 104, 22, f);
        ctl::label(
            h,
            "勾选 = 锁定 / 穿透；取消 = 编辑，可拖动缩放",
            33,
            242,
            404,
            320,
            18,
            f,
        );

        // ---------------- 通用 ----------------
        ctl::group(h, "通用", 12, 14, 450, 560, 130, f);
        ctl::button(h, "打开配置目录", IDC_OPEN_CONFIG, 28, 468, 112, 26, f);
        ctl::button(h, "恢复全部默认", IDC_RESET_ALL, 152, 468, 112, 26, f);
        ctl::button(h, "关于", IDC_ABOUT, 276, 468, 64, 26, f);
        ctl::checkbox(
            h,
            "自动检查更新",
            IDC_AUTO_UPDATE_CHECK,
            360,
            470,
            130,
            22,
            f,
        );
        ctl::label(
            h,
            "提示：本程序默认以管理员身份启动，无需手动设置。\n若游戏内仍不显示按键，通常与游戏权限或全屏模式有关，可改用无边框 / 窗口模式。",
            IDC_ADMIN_NOTICE,
            28,
            500,
            532,
            36,
            f,
        );
        ctl::label(
            h,
            "Ctrl+Alt+F8 显隐；Ctrl+Alt+F9 编辑/锁定；关闭窗口后仍在托盘运行",
            IDC_FOOTNOTE,
            28,
            540,
            430,
            18,
            f,
        );
        ctl::button(h, "关闭", IDC_CLOSE, 470, 534, 88, 28, f);
    }

    fn refresh_all(&mut self) {
        let (config, capture, map) = {
            let session = self.session.borrow();
            (session.config.clone(), session.capture, session.map.clone())
        };
        for idx in 0..BIND_CELLS {
            let field = ctl::control(self.hwnd, IDC_BIND_FIELD_BASE + idx);
            let Some(slot) = slot_for_index(idx) else {
                continue;
            };
            ctl::set_text(field, &key_text(map.key(slot)));
            let button = ctl::control(self.hwnd, IDC_BIND_BUTTON_BASE + idx);
            ctl::set_text(
                button,
                if capture == Some(slot) {
                    "请按键…"
                } else {
                    "修改"
                },
            );
        }
        ctl::tb_set(
            ctl::control(self.hwnd, IDC_SCALE),
            (config.window.scale * 100.0).round() as i32,
        );
        ctl::set_text(
            ctl::control(self.hwnd, IDC_SCALE_VALUE),
            &format!("{:.0}%", config.window.scale * 100.0),
        );
        ctl::tb_set(
            ctl::control(self.hwnd, IDC_OPACITY),
            (config.window.opacity * 100.0).round() as i32,
        );
        ctl::set_text(
            ctl::control(self.hwnd, IDC_OPACITY_VALUE),
            &format!("{:.0}%", config.window.opacity * 100.0),
        );
        ctl::set_check(
            ctl::control(self.hwnd, IDC_ALWAYS_TOP),
            config.window.always_on_top,
        );
        ctl::set_check(
            ctl::control(self.hwnd, IDC_LOCKED),
            config.window.mode == InteractionMode::Locked,
        );
        ctl::set_check(
            ctl::control(self.hwnd, IDC_AUTO_UPDATE_CHECK),
            config.auto_check_update,
        );
    }

    fn refresh_bindings(&mut self) {
        let active_capture = self.session.borrow().capture;
        if let Some(active) = active_capture {
            self.update_bind_buttons(Some(active));
            self.set_info(&format!(
                "请按下要绑定到「{}」的新按键（Delete 清空，Esc 取消）。",
                slot_label(active)
            ));
            return;
        }
        let Some(outcome) = self.session.borrow().capture_outcome.clone() else {
            return;
        };
        let map = self.session.borrow().map.clone();
        self.update_bind_buttons(None);
        for idx in 0..BIND_CELLS {
            if let Some(slot) = slot_for_index(idx) {
                ctl::set_text(
                    ctl::control(self.hwnd, IDC_BIND_FIELD_BASE + idx),
                    &key_text(map.key(slot)),
                );
            }
        }
        let message = if outcome.cancelled {
            "已取消改键".to_owned()
        } else if let Some(err) = outcome.error {
            format!("未修改：{err}")
        } else if outcome.cleared {
            self.notify_apply();
            format!("已清空：{}", slot_label(outcome.slot))
        } else {
            let mut text = format!(
                "已绑定：{} → {}",
                slot_label(outcome.slot),
                key_name(outcome.key)
            );
            if let Some(other) = outcome.displaced {
                let other_key = map.key(other);
                if other_key == 0 {
                    text.push_str(&format!("；{} 已清空", slot_label(other)));
                } else {
                    text.push_str(&format!(
                        "；{} 已换到 {}",
                        slot_label(other),
                        key_name(other_key)
                    ));
                }
            }
            self.notify_apply();
            text
        };
        self.set_info(&message);
    }

    /// Update every existing edit button; `capturing` shows the waiting label
    /// on the active cell and "修改" everywhere else.
    fn update_bind_buttons(&self, capturing: Option<BindSlot>) {
        for idx in 0..BIND_CELLS {
            let Some(slot) = slot_for_index(idx) else {
                continue;
            };
            let button = ctl::control(self.hwnd, IDC_BIND_BUTTON_BASE + idx);
            ctl::set_text(
                button,
                if capturing == Some(slot) {
                    "请按键…"
                } else {
                    "修改"
                },
            );
        }
    }

    fn on_bind_click(&mut self, index: usize) {
        let Some(slot) = slot_for_index(index) else {
            return;
        };
        self.session.borrow_mut().begin_capture(slot);
        self.update_bind_buttons(Some(slot));
        self.set_info(&format!(
            "请按下要绑定到「{}」的新按键（Delete 清空，Esc 取消）。",
            slot_label(slot)
        ));
    }

    fn on_command(&mut self, id: usize, code: u32) {
        if (IDC_BIND_BUTTON_BASE..IDC_BIND_BUTTON_BASE + BIND_CELLS).contains(&id) {
            if code == BN_CLICKED {
                self.on_bind_click(id - IDC_BIND_BUTTON_BASE);
            }
            return;
        }
        if (IDC_BIND_FIELD_BASE..IDC_BIND_FIELD_BASE + BIND_CELLS).contains(&id) {
            return;
        }
        match id {
            IDC_RESET_KEYS => {
                if !self.confirm("确定要恢复默认按键映射吗？") {
                    return;
                }
                self.session.borrow_mut().reset_bindings();
                self.refresh_all();
                self.set_info("已恢复默认按键映射");
                self.notify_apply();
            }
            IDC_ALWAYS_TOP => {
                let checked = ctl::get_check(ctl::control(self.hwnd, IDC_ALWAYS_TOP));
                self.session.borrow_mut().config.window.always_on_top = checked;
                self.notify_apply();
            }
            IDC_LOCKED => {
                let checked = ctl::get_check(ctl::control(self.hwnd, IDC_LOCKED));
                self.session.borrow_mut().config.window.mode = if checked {
                    InteractionMode::Locked
                } else {
                    InteractionMode::Edit
                };
                self.notify_apply();
            }
            IDC_AUTO_UPDATE_CHECK => {
                let checked = ctl::get_check(ctl::control(self.hwnd, IDC_AUTO_UPDATE_CHECK));
                self.session.borrow_mut().config.auto_check_update = checked;
                self.notify_apply();
            }
            IDC_OPEN_CONFIG => {
                let dir = self
                    .session
                    .borrow()
                    .config_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(std::env::temp_dir);
                let _ = std::fs::create_dir_all(&dir);
                if let Err(err) = window::open_folder(&dir) {
                    self.set_info(&format!("打开配置目录失败：{err:#}"));
                }
            }
            IDC_RESET_ALL => {
                if !self.confirm(
                    "确定要恢复全部默认设置吗？\n键位映射、缩放、透明度、窗口位置、置顶与锁定模式都会重置。",
                ) {
                    return;
                }
                let config = Config::default();
                self.session.borrow_mut().replace_config(config);
                self.refresh_all();
                self.set_info("已恢复全部默认设置");
                self.notify_apply();
            }
            IDC_ABOUT => unsafe {
                let _ = PostMessageW(Some(self.msg_hwnd), MSG_OPEN_ABOUT, WPARAM(0), LPARAM(0));
            },
            IDC_CLOSE => self.hide(),
            _ => {}
        }
    }

    fn confirm(&self, message: &str) -> bool {
        let body = window::wide(message);
        let title = window::wide("恢复默认设置");
        let result = unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        result == IDYES
    }

    fn on_hscroll(&mut self, lparam: LPARAM) {
        let bar = HWND(lparam.0 as *mut core::ffi::c_void);
        let scale_bar = ctl::control(self.hwnd, IDC_SCALE);
        let opacity_bar = ctl::control(self.hwnd, IDC_OPACITY);
        if bar == scale_bar {
            let min = (SCALE_MIN * 100.0).round() as i32;
            let max = (SCALE_MAX * 100.0).round() as i32;
            let pos = ctl::tb_get(bar).clamp(min, max);
            ctl::tb_set(bar, pos);
            let value = pos as f32 / 100.0;
            self.session.borrow_mut().config.window.scale = value;
            ctl::set_text(ctl::control(self.hwnd, IDC_SCALE_VALUE), &format!("{pos}%"));
            self.notify_apply();
        } else if bar == opacity_bar {
            let min = (OPACITY_MIN * 100.0).round() as i32;
            let pos = ctl::tb_get(bar).clamp(min, 100);
            ctl::tb_set(bar, pos);
            let value = pos as f32 / 100.0;
            self.session.borrow_mut().config.window.opacity = value;
            ctl::set_text(
                ctl::control(self.hwnd, IDC_OPACITY_VALUE),
                &format!("{pos}%"),
            );
            self.notify_apply();
        }
    }

    fn wnd_proc(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                self.on_command(id, code);
                LRESULT(0)
            }
            WM_HSCROLL => {
                self.on_hscroll(lparam);
                LRESULT(0)
            }
            WM_CLOSE => {
                self.hide();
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

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
        if !self.font.0.is_null() {
            unsafe {
                let _ = DeleteObject(self.font.into());
            }
            self.font = HFONT::default();
        }
    }
}

/// Map a table cell index (`row * 2 + column`) to its binding slot.
fn slot_for_index(index: usize) -> Option<BindSlot> {
    let row = BIND_ROWS.get(index / 2)?;
    if index.is_multiple_of(2) {
        Some(row.primary)
    } else {
        row.secondary
    }
}

fn create_ui_font() -> HFONT {
    let face = window::wide("Microsoft YaHei UI");
    let height = (-13.0 * ctl::ui_scale()).round() as i32;
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            PCWSTR(face.as_ptr()),
        )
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
        // Resource icon ID 1 is the multi-size icon embedded by build.rs.
        let icon = unsafe {
            LoadIconW(
                Some(HINSTANCE(module.0)),
                PCWSTR(std::ptr::without_provenance(1usize)),
            )
            .unwrap_or_default()
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_proc),
            hInstance: HINSTANCE(module.0),
            hIcon: icon,
            hIconSm: icon,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            result = Err(anyhow::anyhow!("RegisterClassExW(settings) failed"));
        }
    });
    result
}

unsafe extern "system" fn settings_proc(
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
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<SettingsWindow>;
    if raw.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // Static-control painting can be re-entrant while a command handler is
    // updating text; never require the window borrow for a colour response.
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
        Ok(mut window) => window.wnd_proc(msg, wparam, lparam),
        Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Hooked by `QSpeedApp` right after the hook posts `MSG_CAPTURED`.
pub fn handle_captured(window: &Rc<RefCell<SettingsWindow>>) {
    if let Ok(mut window) = window.try_borrow_mut() {
        window.refresh_bindings();
    }
}
