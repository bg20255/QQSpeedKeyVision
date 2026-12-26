//! Native "About & updates" window: repository / update / feedback links,
//! selectable config & log paths with copy / reveal actions, and a one-click
//! diagnostics block for issue reports.

use super::controls as ctl;
use super::update_prompt::{UpdatePrompt, WM_UPDATE_DECISION};
use crate::core::messages::MSG_EXIT_FOR_UPDATE;
use crate::platform::update::{UpdateInfo, UpdateStatus, check_for_update};
use crate::platform::updater::{self, PreparedUpdate, UpdateProgress};
use crate::platform::window::{self, copy_to_clipboard, open_url, reveal_in_explorer};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteObject, EndPaint, FW_SEMIBOLD, FillRect, GetSysColorBrush, HDC, HFONT,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, HICON, IDC_ARROW, IDYES, IMAGE_ICON, LR_DEFAULTCOLOR, LoadCursorW,
    LoadIconW, LoadImageW, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNORMAL,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WNDCLASSEXW, WS_CAPTION,
    WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::PCWSTR;

const CLASS_NAME: &str = "QSpeedKeyVisionAboutWindow";
const TITLE: &str = "关于 QSpeedKeyVision";
const CLIENT_W: i32 = 560;
const CLIENT_H: i32 = 334;

const REPO_URL: &str = "https://github.com/bg20255/QQSpeedKeyVision";
const ISSUES_URL: &str = "https://github.com/bg20255/QQSpeedKeyVision/issues";
const RELEASES_URL: &str = "https://github.com/bg20255/QQSpeedKeyVision/releases/latest";

/// Posted to the About window by the update worker; wParam carries the job
/// generation and lParam a `Box<UpdateEvent>`.
const WM_UPDATE_EVENT: u32 = WM_APP + 0x41;

const IDC_ICON: usize = 500;
const IDC_TITLE: usize = 501;
const IDC_TAGLINE: usize = 502;
const IDC_FEEDBACK_HINT: usize = 503;
const IDC_REPO: usize = 510;
const IDC_UPDATE: usize = 511;
const IDC_FEEDBACK: usize = 512;
const IDC_GROUP: usize = 513;
const IDC_OPEN_APP: usize = 515;
const IDC_RELEASE_PAGE: usize = 516;
const IDC_CONFIG_PATH: usize = 520;
const IDC_CONFIG_COPY: usize = 521;
const IDC_CONFIG_OPEN: usize = 522;
const IDC_LOG_PATH: usize = 523;
const IDC_LOG_COPY: usize = 524;
const IDC_LOG_OPEN: usize = 525;
const IDC_STATUS: usize = 530;
const IDC_DIAG_COPY: usize = 531;
const IDC_HINT: usize = 532;
const IDC_CLOSE: usize = 533;
const IDC_PROGRESS: usize = 534;

const BN_CLICKED: u32 = 0;

/// Runtime facts displayed in the About window and exported as diagnostics.
#[derive(Clone)]
pub struct AboutInfo {
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub portable: bool,
    pub hotkeys: [bool; 2],
}

impl AboutInfo {
    fn mode_label(&self) -> &'static str {
        if self.portable {
            "便携模式（程序同目录 data）"
        } else {
            "用户目录模式（AppData）"
        }
    }

    fn mode_short(&self) -> &'static str {
        if self.portable {
            "便携模式（程序目录）"
        } else {
            "用户目录模式（AppData）"
        }
    }

    fn hotkey_status(&self) -> &'static str {
        match self.hotkeys {
            [true, true] => "F8 / F9 正常",
            [false, true] => "F8 被占用，F9 正常",
            [true, false] => "F8 正常，F9 被占用",
            [false, false] => "F8 / F9 均被占用",
        }
    }

    fn hotkey_pair(&self) -> (&'static str, &'static str) {
        (
            if self.hotkeys[0] {
                "正常"
            } else {
                "被占用"
            },
            if self.hotkeys[1] {
                "正常"
            } else {
                "被占用"
            },
        )
    }

    /// One-line status shown above the bottom buttons.
    pub fn status_line(&self) -> String {
        format!(
            "状态：{}；热键 {}；管理员权限",
            self.mode_short(),
            self.hotkey_status()
        )
    }

    /// Plain-text diagnostics for pasting into a GitHub issue.
    pub fn diagnostics_text(&self) -> String {
        let (f8, f9) = self.hotkey_pair();
        format!(
            "QSpeedKeyVision {}\n数据模式：{}\n配置文件：{}\n日志文件：{}\n热键：Ctrl+Alt+F8 {}，Ctrl+Alt+F9 {}\n运行权限：管理员（清单 requireAdministrator）",
            env!("CARGO_PKG_VERSION"),
            self.mode_label(),
            self.config_path.display(),
            self.log_path.display(),
            f8,
            f9
        )
    }
}

/// Messages sent from the update worker thread back to the About window.
enum UpdateEvent {
    /// The check resolved a release newer than the running build.
    NewVersion(UpdateInfo),
    /// Download / verify / extract progress.
    Progress(UpdateProgress),
    /// The archive is verified and staged; the UI thread applies it.
    Ready(PreparedUpdate),
    /// The running build is already the latest release.
    UpToDate,
    /// Check or preparation failed (the reason is written to the log).
    Failed,
}

pub struct AboutWindow {
    hwnd: HWND,
    app_hwnd: HWND,
    font: HFONT,
    title_font: HFONT,
    info: Option<AboutInfo>,
    updating: bool,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    update_version: Option<String>,
    /// Newer release found and waiting for the user's decision.
    pending: Option<UpdateInfo>,
    /// Confirmation window shown while `pending` is set.
    prompt: Option<Rc<RefCell<UpdatePrompt>>>,
}

static REGISTER_CLASS: Once = Once::new();

impl AboutWindow {
    pub fn create(app_hwnd: HWND) -> Result<Rc<RefCell<Self>>> {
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
        .context("CreateWindowExW(about) failed")?;

        let font = super::create_ui_font();
        let title_font = create_title_font();
        let window = Rc::new(RefCell::new(Self {
            hwnd,
            app_hwnd,
            font,
            title_font,
            info: None,
            updating: false,
            generation: 0,
            cancel: None,
            update_version: None,
            pending: None,
            prompt: None,
        }));
        let ptr = Rc::as_ptr(&window) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        }
        window.borrow_mut().build_controls();
        Ok(window)
    }

    pub fn open(&mut self, info: AboutInfo) {
        self.refresh(&info);
        self.info = Some(info);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.hwnd);
        }
        ctl::scroll_to_end(ctl::control(self.hwnd, IDC_CONFIG_PATH));
        ctl::scroll_to_end(ctl::control(self.hwnd, IDC_LOG_PATH));
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(ctl::control(
                self.hwnd, IDC_CLOSE,
            )));
        }
    }

    fn hide(&mut self) {
        // While the confirmation window is open, hiding About keeps the
        // pending update and lets the prompt's decision start it.
        if self.pending.is_none() {
            self.cancel_update();
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn build_controls(&mut self) {
        let h = self.hwnd;
        let f = self.font;
        let title = format!("QSpeedKeyVision {}", env!("CARGO_PKG_VERSION"));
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

        ctl::icon(h, icon, IDC_ICON, 20, 16, 32, 32);
        ctl::label(h, &title, IDC_TITLE, 62, 12, 320, 26, self.title_font);
        ctl::label(
            h,
            "本项目开源免费。通过付费渠道获取的，请向对方申请退款。",
            IDC_TAGLINE,
            62,
            40,
            420,
            18,
            f,
        );
        ctl::label(
            h,
            "欢迎通过 Issues 反馈使用问题与改进建议，帮助项目持续完善。",
            IDC_FEEDBACK_HINT,
            62,
            58,
            470,
            18,
            f,
        );
        ctl::button(h, "GitHub 仓库", IDC_REPO, 20, 84, 112, 28, f);
        ctl::button(h, "检查更新", IDC_UPDATE, 142, 84, 100, 28, f);
        ctl::button(h, "反馈 / 提建议", IDC_FEEDBACK, 252, 84, 118, 28, f);
        ctl::button(h, "打开程序目录", IDC_OPEN_APP, 380, 84, 128, 28, f);

        ctl::group(h, "运行环境与路径", IDC_GROUP, 14, 122, 532, 124, f);
        ctl::label(h, "配置", 0, 28, 143, 40, 18, f);
        ctl::path_field(h, IDC_CONFIG_PATH, 72, 140, 352, 24, f);
        ctl::button(h, "复制", IDC_CONFIG_COPY, 430, 139, 48, 26, f);
        ctl::button(h, "打开", IDC_CONFIG_OPEN, 484, 139, 48, 26, f);

        ctl::label(h, "日志", 0, 28, 177, 40, 18, f);
        ctl::path_field(h, IDC_LOG_PATH, 72, 174, 352, 24, f);
        ctl::button(h, "复制", IDC_LOG_COPY, 430, 173, 48, 26, f);
        ctl::button(h, "打开", IDC_LOG_OPEN, 484, 173, 48, 26, f);

        ctl::label(h, "", IDC_STATUS, 28, 206, 504, 18, f);

        ctl::label(h, "", IDC_HINT, 20, 252, 520, 18, f);
        let progress = ctl::progress_bar(h, IDC_PROGRESS, 20, 274, 520, 10);
        ctl::show(progress, false);
        ctl::button(h, "复制诊断信息", IDC_DIAG_COPY, 20, 294, 124, 28, f);
        ctl::button(h, "原版发布页", IDC_RELEASE_PAGE, 156, 294, 112, 28, f);
        ctl::button(h, "关闭", IDC_CLOSE, 452, 294, 88, 28, f);
    }

    fn refresh(&self, info: &AboutInfo) {
        ctl::set_text(
            ctl::control(self.hwnd, IDC_CONFIG_PATH),
            &info.config_path.display().to_string(),
        );
        ctl::set_text(
            ctl::control(self.hwnd, IDC_LOG_PATH),
            &info.log_path.display().to_string(),
        );
        ctl::set_text(ctl::control(self.hwnd, IDC_STATUS), &info.status_line());
    }

    fn set_hint(&self, text: &str) {
        ctl::set_text(ctl::control(self.hwnd, IDC_HINT), text);
    }

    fn path_of(&self, config: bool) -> Option<PathBuf> {
        self.info.as_ref().map(|info| {
            if config {
                info.config_path.clone()
            } else {
                info.log_path.clone()
            }
        })
    }

    fn copy_value(&mut self, text: String, ok_hint: &str) {
        match copy_to_clipboard(&text) {
            Ok(()) => self.set_hint(ok_hint),
            Err(err) => {
                log::warn!("clipboard copy failed: {err:#}");
                self.set_hint("复制失败");
            }
        }
    }

    fn reveal_path(&mut self, config: bool) {
        let Some(path) = self.path_of(config) else {
            return;
        };
        if let Err(err) = reveal_in_explorer(&path) {
            log::warn!("reveal {} failed: {err:#}", path.display());
            self.set_hint("打开失败");
        }
    }

    fn open_link(&mut self, url: &str) {
        if let Err(err) = open_url(url) {
            log::warn!("open {url} failed: {err:#}");
            self.set_hint("无法打开浏览器");
        }
    }

    fn open_program_location(&mut self) {
        match std::env::current_exe() {
            Ok(exe) => {
                if let Err(err) = reveal_in_explorer(&exe) {
                    log::warn!("reveal {} failed: {err:#}", exe.display());
                    self.set_hint("打开失败");
                }
            }
            Err(err) => {
                log::warn!("resolve current executable failed: {err}");
                self.set_hint("打开失败");
            }
        }
    }

    fn on_command(&mut self, id: usize, code: u32) {
        if code != BN_CLICKED {
            return;
        }
        match id {
            IDC_REPO => self.open_link(REPO_URL),
            IDC_UPDATE => self.start_update_check(),
            IDC_FEEDBACK => self.open_link(ISSUES_URL),
            IDC_OPEN_APP => self.open_program_location(),
            IDC_RELEASE_PAGE => self.open_link(RELEASES_URL),
            IDC_CONFIG_COPY => {
                if let Some(path) = self.path_of(true) {
                    self.copy_value(path.display().to_string(), "已复制配置路径");
                }
            }
            IDC_LOG_COPY => {
                if let Some(path) = self.path_of(false) {
                    self.copy_value(path.display().to_string(), "已复制日志路径");
                }
            }
            IDC_CONFIG_OPEN => self.reveal_path(true),
            IDC_LOG_OPEN => self.reveal_path(false),
            IDC_DIAG_COPY => {
                if let Some(info) = &self.info {
                    self.copy_value(info.diagnostics_text(), "已复制诊断信息");
                }
            }
            IDC_CLOSE => self.hide(),
            _ => {}
        }
    }

    /// Startup auto check: runs the same check as the button without
    /// requiring the window to be visible. When a newer release is found,
    /// the confirmation window asks the user before anything is downloaded.
    pub fn start_auto_check(&mut self) {
        if self.updating {
            return;
        }
        log::info!("automatic update check started");
        self.start_update_check();
    }

    /// Query the latest release on a worker thread. The result arrives as
    /// `WM_UPDATE_EVENT`; downloading only starts after user confirmation.
    fn start_update_check(&mut self) {
        if self.updating {
            return;
        }
        self.updating = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.cancel = None;
        self.pending = None;
        self.prompt = None;
        self.update_version = None;
        ctl::set_text(ctl::control(self.hwnd, IDC_UPDATE), "正在检查…");
        ctl::show(ctl::control(self.hwnd, IDC_PROGRESS), false);
        self.set_hint("正在检查更新…");
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || match check_for_update(env!("CARGO_PKG_VERSION")) {
            UpdateStatus::Newer(info) => {
                post_event(hwnd, generation, UpdateEvent::NewVersion(info));
            }
            UpdateStatus::UpToDate => post_event(hwnd, generation, UpdateEvent::UpToDate),
            UpdateStatus::Failed(reason) => {
                log::warn!("update check failed: {reason}");
                post_event(hwnd, generation, UpdateEvent::Failed);
            }
        });
    }

    /// Show the confirmation window for a newly found release.
    fn confirm_update(&mut self, info: UpdateInfo) {
        let version = info.version.clone();
        ctl::set_text(ctl::control(self.hwnd, IDC_UPDATE), "等待确认…");
        self.set_hint(&format!("发现新版本 v{version}，等待确认是否更新。"));
        self.pending = Some(info.clone());
        match UpdatePrompt::create(self.hwnd, self.hwnd, info, env!("CARGO_PKG_VERSION")) {
            Ok(prompt) => self.prompt = Some(prompt),
            Err(err) => {
                log::warn!("update prompt unavailable: {err:#}");
                self.prompt = None;
                if self.ask_plain(&version) {
                    self.on_update_decision(true);
                } else {
                    self.on_update_decision(false);
                }
            }
        }
    }

    /// Fallback confirmation when the custom prompt window cannot be created.
    fn ask_plain(&self, version: &str) -> bool {
        let body = window::wide(&format!(
            "发现新版本 v{version}（当前版本 v{}）。\n是否立即下载并安装此更新？",
            env!("CARGO_PKG_VERSION")
        ));
        let title = window::wide("发现新版本");
        let result = unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
            )
        };
        result == IDYES
    }

    fn on_update_decision(&mut self, accept: bool) {
        self.prompt = None;
        let Some(info) = self.pending.take() else {
            return;
        };
        if accept {
            self.begin_download(info);
        } else {
            log::info!("update v{} skipped by user", info.version);
            self.finish_update(format!("已跳过新版本 v{}", info.version));
        }
    }

    /// User accepted the update: download, verify, extract and stage it on a
    /// worker thread, then report progress through `WM_UPDATE_EVENT`.
    fn begin_download(&mut self, info: UpdateInfo) {
        self.updating = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.update_version = Some(info.version.clone());
        ctl::set_text(ctl::control(self.hwnd, IDC_UPDATE), "正在更新…");
        ctl::show(ctl::control(self.hwnd, IDC_PROGRESS), true);
        ctl::set_progress(ctl::control(self.hwnd, IDC_PROGRESS), 0);
        self.set_hint(&format!("正在下载 v{}…", info.version));
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let report = |progress: UpdateProgress| {
                post_event(hwnd, generation, UpdateEvent::Progress(progress));
            };
            match updater::prepare_update(&info, &cancel, &report) {
                Ok(ready) if !cancel.load(Ordering::Relaxed) => {
                    post_event(hwnd, generation, UpdateEvent::Ready(ready));
                }
                Ok(_) => {}
                Err(err) if cancel.load(Ordering::Relaxed) => {
                    log::info!("update cancelled: {err:#}");
                }
                Err(err) => {
                    log::warn!("update preparation failed: {err:#}");
                    post_event(hwnd, generation, UpdateEvent::Failed);
                }
            }
        });
    }

    fn on_update_event(&mut self, event: UpdateEvent) {
        match event {
            UpdateEvent::NewVersion(info) => self.confirm_update(info),
            UpdateEvent::Progress(progress) => self.on_update_progress(progress),
            UpdateEvent::Ready(prepared) => self.apply_prepared(prepared),
            UpdateEvent::UpToDate => {
                self.finish_update(format!("已是最新版本（v{}）", env!("CARGO_PKG_VERSION")));
            }
            UpdateEvent::Failed => {
                let message = if self.update_version.is_some() {
                    "更新失败，请稍后重试"
                } else {
                    "检查更新失败，请稍后重试"
                };
                self.finish_update(message.to_owned());
            }
        }
    }

    fn on_update_progress(&mut self, progress: UpdateProgress) {
        let Some(version) = self.update_version.clone() else {
            return;
        };
        let bar = ctl::control(self.hwnd, IDC_PROGRESS);
        match progress {
            UpdateProgress::Downloading { received, total } => {
                if let Some(total) = total
                    && total > 0
                {
                    let permille =
                        ((u128::from(received.min(total)) * 1000) / u128::from(total)) as u16;
                    ctl::set_progress(bar, permille);
                    self.set_hint(&format!("正在下载 v{version}… {}%", permille / 10));
                } else {
                    ctl::set_progress(bar, 0);
                    self.set_hint(&format!("正在下载 v{version}… {}", format_bytes(received)));
                }
            }
            UpdateProgress::Verifying => {
                ctl::set_progress(bar, 1000);
                self.set_hint(&format!("正在校验 v{version} 更新包…"));
            }
            UpdateProgress::Extracting => {
                ctl::set_progress(bar, 1000);
                self.set_hint(&format!("正在解压 v{version} 更新包…"));
            }
        }
    }

    /// Start the helper process that replaces the installed files after this
    /// process exits, then ask the application to shut down cleanly.
    fn apply_prepared(&mut self, prepared: PreparedUpdate) {
        ctl::set_progress(ctl::control(self.hwnd, IDC_PROGRESS), 1000);
        self.set_hint(&format!("正在安装 v{} 并重启…", prepared.version));
        match updater::spawn_apply_helper(&prepared) {
            Ok(()) => {
                self.updating = false;
                self.cancel = None;
                let posted = unsafe {
                    PostMessageW(
                        Some(self.app_hwnd),
                        MSG_EXIT_FOR_UPDATE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
                if posted.is_err() {
                    unsafe {
                        PostQuitMessage(0);
                    }
                }
            }
            Err(err) => {
                log::warn!("starting update helper failed: {err:#}");
                self.finish_update("更新失败，请稍后重试".to_owned());
            }
        }
    }

    fn finish_update(&mut self, message: String) {
        self.updating = false;
        self.cancel = None;
        self.update_version = None;
        self.pending = None;
        self.prompt = None;
        ctl::set_text(ctl::control(self.hwnd, IDC_UPDATE), "检查更新");
        ctl::show(ctl::control(self.hwnd, IDC_PROGRESS), false);
        self.set_hint(&message);
    }

    fn cancel_update(&mut self) {
        if !self.updating {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.updating = false;
        self.update_version = None;
        self.pending = None;
        self.prompt = None;
        ctl::set_text(ctl::control(self.hwnd, IDC_UPDATE), "检查更新");
        ctl::show(ctl::control(self.hwnd, IDC_PROGRESS), false);
        self.set_hint("已取消更新");
    }

    fn wnd_proc(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                self.on_command(id, code);
                LRESULT(0)
            }
            WM_UPDATE_EVENT => {
                let event = unsafe { Box::from_raw(lparam.0 as *mut UpdateEvent) };
                if wparam.0 as u64 == self.generation {
                    self.on_update_event(*event);
                }
                LRESULT(0)
            }
            WM_UPDATE_DECISION => {
                self.on_update_decision(wparam.0 != 0);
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

impl Drop for AboutWindow {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.prompt = None;
        self.pending = None;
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

fn post_event(hwnd: isize, generation: u64, event: UpdateEvent) {
    let target = HWND(hwnd as *mut core::ffi::c_void);
    let ptr = Box::into_raw(Box::new(event));
    unsafe {
        if let Err(err) = PostMessageW(
            Some(target),
            WM_UPDATE_EVENT,
            WPARAM(generation as usize),
            LPARAM(ptr as isize),
        ) {
            drop(Box::from_raw(ptr));
            log::warn!(
                "update event not delivered: {}",
                crate::platform::window::describe_os_error(&err)
            );
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes / 1024)
    }
}

pub(super) fn create_title_font() -> HFONT {
    let face = window::wide("Microsoft YaHei UI");
    let height = (-19.0 * ctl::ui_scale()).round() as i32;
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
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
        }
        .unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(about_proc),
            hInstance: HINSTANCE(module.0),
            hIcon: icon,
            hIconSm: icon,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            result = Err(anyhow::anyhow!("RegisterClassExW(about) failed"));
        }
    });
    result
}

unsafe extern "system" fn about_proc(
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
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<AboutWindow>;
    if raw.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // Static and read-only edit painting can re-enter while text is updated;
    // answer the colour request without borrowing the window.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(portable: bool, hotkeys: [bool; 2]) -> AboutInfo {
        AboutInfo {
            config_path: PathBuf::from(r"E:\data\config.json"),
            log_path: PathBuf::from(r"E:\data\logs\qspeed-keyvision.log"),
            portable,
            hotkeys,
        }
    }

    #[test]
    fn status_line_marks_portable_and_available_hotkeys() {
        assert_eq!(
            sample(true, [true, true]).status_line(),
            "状态：便携模式（程序目录）；热键 F8 / F9 正常；管理员权限"
        );
    }

    #[test]
    fn status_line_reports_unavailable_hotkeys_and_appdata_mode() {
        assert_eq!(
            sample(false, [false, true]).status_line(),
            "状态：用户目录模式（AppData）；热键 F8 被占用，F9 正常；管理员权限"
        );
    }

    #[test]
    fn diagnostics_contains_version_paths_hotkeys_and_permission() {
        let text = sample(true, [true, false]).diagnostics_text();
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.contains(r"E:\data\config.json"));
        assert!(text.contains(r"E:\data\logs\qspeed-keyvision.log"));
        assert!(text.contains("Ctrl+Alt+F8 正常，Ctrl+Alt+F9 被占用"));
        assert!(text.contains("管理员"));
    }
}
