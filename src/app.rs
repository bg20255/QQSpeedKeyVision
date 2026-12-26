//! Application shell: message-only window, input pipeline, hotkeys, tray menu
//! and coordination between session, overlay, settings and persistence.

use crate::core::action::{BindSlot, KEY_CTRL, KEY_SHIFT};
use crate::core::config::{
    ConfigStore, InteractionMode, LaunchOptions, SCALE_MAX, SCALE_MIN, StorageLayout,
};
use crate::core::messages::{
    MSG_APPLY_CONFIG, MSG_AUTO_UPDATE_CHECK, MSG_CAPTURED, MSG_CONTEXT_MENU, MSG_EXIT_FOR_UPDATE,
    MSG_KEY_DOWN, MSG_KEY_UP, MSG_MENU_OPEN, MSG_OPEN_ABOUT, MSG_OPEN_SETTINGS, MSG_OVERLAY_MOVED,
    MSG_TRAY,
};
use crate::core::session::Session;
use crate::platform::keyboard_hook::KeyboardHook;
use crate::platform::tray::TrayIcon;
use crate::platform::window::{cursor_pos, warn_dialog, wide};
use crate::render::atlas::Atlas;
use crate::render::overlay::Overlay;
use crate::settings::{AboutInfo, AboutWindow, SettingsWindow};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F8,
    VK_F9, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, IDC_ARROW, KillTimer,
    LoadCursorW, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_CLOSE, WM_CONTEXTMENU,
    WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_NULL, WM_QUERYENDSESSION,
    WM_RBUTTONUP, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_OVERLAPPED,
    WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
};
use windows::core::PCWSTR;

const MSG_CLASS: &str = "QSpeedKeyVisionMessageWindow";
const HOTKEY_VISIBLE: i32 = 0xA11;
const HOTKEY_PASSTHROUGH: i32 = 0xA12;

const CMD_TOGGLE_VISIBLE: u32 = 1;
const CMD_TOGGLE_LOCK: u32 = 2;
const CMD_SETTINGS: u32 = 3;
const CMD_OPEN_CONFIG: u32 = 4;
const CMD_EXIT: u32 = 5;
const CMD_ABOUT: u32 = 6;
const CMD_SCALE_BASE: u32 = 200; // + percentage (e.g. 300 => 100%)
const SCALE_PRESETS: [u32; 7] = [60, 80, 100, 120, 150, 180, 200];

/// Low-frequency reconciliation timer, active only while a key is held.
const TIMER_KEY_WATCHDOG: usize = 0x51;
const KEY_WATCHDOG_MS: u32 = 300;

static REGISTER_MSG_CLASS: Once = Once::new();

pub struct QSpeedApp {
    msg_hwnd: HWND,
    store: ConfigStore,
    options: LaunchOptions,
    session: Rc<RefCell<Session>>,
    overlay: Rc<RefCell<Overlay>>,
    settings: Rc<RefCell<SettingsWindow>>,
    about: Rc<RefCell<AboutWindow>>,
    _tray: Option<TrayIcon>,
    _hook: KeyboardHook,
    /// Bit per `BindSlot` (14 slots) currently held. Tracking slots rather
    /// than keycap bits keeps a shared keycap lit while either key is held.
    pressed_slots: u16,
    /// Bit per physical virtual key (`0..=255`) currently held, maintained
    /// from hook down/up events. A shared Shift/Ctrl slot stays lit while
    /// either physical modifier is held and clears once both are released.
    raw_keys: [u64; 4],
    watchdog_running: bool,
    save_warned: bool,
}

impl QSpeedApp {
    pub fn run(
        store: ConfigStore,
        options: LaunchOptions,
        assets_dir: &std::path::Path,
        storage: &StorageLayout,
    ) -> Result<()> {
        let config = store.config().clone();
        let msg_hwnd = create_message_window()?;
        let session = Rc::new(RefCell::new(Session::new(
            config.clone(),
            store.path.clone(),
            storage.log_path.clone(),
            store.portable,
        )));
        let atlas = Atlas::load(assets_dir)?;
        log::info!(
            "atlas loaded from {} (keys {}x{}, effects {}x{})",
            assets_dir.display(),
            atlas.manifest.textures.keys.width,
            atlas.manifest.textures.keys.height,
            atlas.manifest.textures.effects.width,
            atlas.manifest.textures.effects.height
        );
        let overlay = Overlay::create(atlas, msg_hwnd, &config.window)?;
        let settings = SettingsWindow::create(msg_hwnd, Rc::clone(&session))?;
        let about = AboutWindow::create(msg_hwnd)?;
        let tray = match TrayIcon::install(
            msg_hwnd,
            &assets_dir.join("branding").join("icon.ico"),
            "QSpeedKeyVision - QQ飞车键位显示",
        ) {
            Ok(tray) => Some(tray),
            Err(err) => {
                log::error!("tray icon unavailable: {err:#}");
                None
            }
        };
        let tray_missing = tray.is_none();
        let settings_fallback = Rc::clone(&settings);
        let hook = KeyboardHook::install(Rc::clone(&session), msg_hwnd)?;
        let visible_hotkey =
            register_hotkey(msg_hwnd, HOTKEY_VISIBLE, VK_F8.0 as u32, "Ctrl+Alt+F8");
        let lock_hotkey =
            register_hotkey(msg_hwnd, HOTKEY_PASSTHROUGH, VK_F9.0 as u32, "Ctrl+Alt+F9");
        session.borrow_mut().hotkeys_ok = [visible_hotkey, lock_hotkey];
        if let Err(err) =
            unsafe { WTSRegisterSessionNotification(msg_hwnd, NOTIFY_FOR_THIS_SESSION) }
        {
            log::warn!(
                "session notifications unavailable: {}",
                crate::platform::window::describe_os_error(&err)
            );
        }

        let app = Rc::new(RefCell::new(Self {
            msg_hwnd,
            store,
            options,
            session,
            overlay,
            settings,
            about,
            _tray: tray,
            _hook: hook,
            pressed_slots: 0,
            raw_keys: [0; 4],
            watchdog_running: false,
            save_warned: false,
        }));
        let ptr = Rc::as_ptr(&app) as isize;
        unsafe {
            SetWindowLongPtrW(msg_hwnd, GWLP_USERDATA, ptr);
        }

        if tray_missing {
            // Never leave the process running without any visible entry point.
            settings_fallback.borrow_mut().open();
            warn_dialog(
                "托盘图标不可用",
                "系统托盘图标创建失败，已打开设置窗口。\n关闭窗口后程序仍会运行，可用 Ctrl+Alt+F8 显示或隐藏键位。\n建议检查任务栏通知区域后重新启动程序。",
            );
        }

        if config.auto_check_update {
            unsafe {
                let _ = PostMessageW(Some(msg_hwnd), MSG_AUTO_UPDATE_CHECK, WPARAM(0), LPARAM(0));
            }
        }

        log::info!("message loop started");
        let mut msg = MSG::default();
        loop {
            let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if result.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if let Ok(mut app) = app.try_borrow_mut() {
            app.persist();
        }
        // Drop App before destroying the message window so tray/hook/overlay
        // and settings release their resources while the HWND is still valid.
        drop(app);
        unregister_hotkey(msg_hwnd, HOTKEY_VISIBLE);
        unregister_hotkey(msg_hwnd, HOTKEY_PASSTHROUGH);
        unsafe {
            let _ = WTSUnRegisterSessionNotification(msg_hwnd);
            let _ = DestroyWindow(msg_hwnd);
        }
        log::info!("message loop ended");
        Ok(())
    }

    fn on_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            MSG_KEY_DOWN => {
                // lParam carries the physical virtual key from the hook.
                raw_set(&mut self.raw_keys, lparam.0 as u32, true);
                if let Some(slot) = BindSlot::ALL.get(wparam.0) {
                    let bit = 1u16 << (*slot as usize);
                    if self.pressed_slots & bit == 0 {
                        self.pressed_slots |= bit;
                        self.push_overlay_mask();
                        self.sync_watchdog();
                    }
                }
                LRESULT(0)
            }
            MSG_KEY_UP => {
                let raw_vk = lparam.0 as u32;
                raw_set(&mut self.raw_keys, raw_vk, false);
                if let Some(slot) = BindSlot::ALL.get(wparam.0) {
                    let bit = 1u16 << (*slot as usize);
                    // Left/right Shift (or Ctrl) canonicalise to one slot; the
                    // slot clears only when no physical key mapped to it is
                    // still held. Decide from the hook-maintained raw state:
                    // the input thread updates async key state only after the
                    // low-level hook returns, so GetAsyncKeyState can still
                    // report the just-released key as down at this point.
                    let still_down = {
                        let session = self.session.borrow();
                        slot_key_held(&self.raw_keys, session.map.key(*slot))
                    };
                    if still_down {
                        self.pressed_slots |= bit;
                    } else {
                        self.pressed_slots &= !bit;
                    }
                    self.push_overlay_mask();
                    self.sync_watchdog();
                    if self.pressed_slots == 0 {
                        // Drop bits of keys that were unmapped while held so
                        // no stale physical state survives an idle period.
                        self.raw_keys = [0; 4];
                    }
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_KEY_WATCHDOG => {
                self.reconcile_pressed_keys();
                LRESULT(0)
            }
            WM_WTSSESSION_CHANGE => {
                let event = wparam.0 as u32;
                if matches!(
                    event,
                    WTS_SESSION_LOCK
                        | WTS_SESSION_LOGOFF
                        | WTS_CONSOLE_DISCONNECT
                        | WTS_REMOTE_DISCONNECT
                ) {
                    log::info!("session event {event}: clearing pressed keys");
                    self.clear_pressed();
                    self.persist();
                }
                LRESULT(0)
            }
            WM_QUERYENDSESSION => {
                self.persist();
                LRESULT(1)
            }
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    self.persist();
                }
                LRESULT(0)
            }
            MSG_CAPTURED => {
                crate::settings::handle_captured(&self.settings);
                LRESULT(0)
            }
            MSG_APPLY_CONFIG => {
                self.apply_and_persist();
                LRESULT(0)
            }
            MSG_OVERLAY_MOVED => {
                self.sync_window_geometry();
                LRESULT(0)
            }
            MSG_OPEN_SETTINGS => {
                self.settings.borrow_mut().open();
                LRESULT(0)
            }
            MSG_OPEN_ABOUT => {
                self.open_about();
                LRESULT(0)
            }
            MSG_EXIT_FOR_UPDATE => {
                self.persist();
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            MSG_AUTO_UPDATE_CHECK => {
                self.about.borrow_mut().start_auto_check();
                LRESULT(0)
            }
            WM_HOTKEY => {
                match wparam.0 as i32 {
                    HOTKEY_VISIBLE => self.toggle_overlay_visible(),
                    HOTKEY_PASSTHROUGH => self.toggle_locked(),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                self.persist();
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => {
                let _ = lparam;
                unsafe { DefWindowProcW(self.msg_hwnd, msg, wparam, lparam) }
            }
        }
    }

    fn apply_and_persist(&mut self) {
        let (window, needs_default) = {
            let session = self.session.borrow();
            let needs_default =
                session.config.window.x.is_none() || session.config.window.y.is_none();
            (session.config.window.clone(), needs_default)
        };
        self.overlay.borrow_mut().apply_config(&window);
        if needs_default {
            let (x, y) = self.overlay.borrow_mut().reset_to_default_position();
            let mut session = self.session.borrow_mut();
            session.config.window.x = Some(x);
            session.config.window.y = Some(y);
        }
        self.persist();
    }

    fn persist(&mut self) {
        if self.options.no_persist {
            return;
        }
        self.store.config = self.session.borrow().config.clone();
        if let Err(err) = self.store.save() {
            log::warn!(
                "config save failed at {}: {err:#}",
                self.store.path.display()
            );
            if let Some(fallback) = self.store.fallback_path.clone() {
                match self.store.save_to(&fallback) {
                    Ok(()) => {
                        let old = std::mem::replace(&mut self.store.path, fallback.clone());
                        self.store.fallback_path = None;
                        {
                            let mut session = self.session.borrow_mut();
                            session.config_path = fallback.clone();
                            session.portable = false;
                        }
                        self.settings.borrow_mut().refresh_external();
                        log::warn!(
                            "config save switched {} -> {}",
                            old.display(),
                            fallback.display()
                        );
                        if !self.save_warned {
                            self.save_warned = true;
                            warn_dialog(
                                "配置保存位置已切换",
                                &format!(
                                    "无法写入便携数据目录：\n  {}\n\n已改存到用户配置目录：\n  {}\n\n原因：{err:#}\n本次及之后的设置将保存在新位置。",
                                    old.display(),
                                    fallback.display()
                                ),
                            );
                        }
                    }
                    Err(fallback_err) => {
                        log::warn!("config fallback save failed: {fallback_err:#}");
                        let path = self.store.path.clone();
                        self.warn_config_unsaved(
                            &path,
                            &format!("{err:#}；回退位置也失败：{fallback_err:#}"),
                        );
                    }
                }
            } else {
                let path = self.store.path.clone();
                self.warn_config_unsaved(&path, &format!("{err:#}"));
            }
        } else {
            self.save_warned = false;
        }
    }

    fn warn_config_unsaved(&mut self, path: &std::path::Path, reason: &str) {
        if self.save_warned {
            return;
        }
        self.save_warned = true;
        warn_dialog(
            "配置未保存",
            &format!(
                "无法写入配置文件：\n  {}\n\n本次运行中的修改仍会生效，但重启后可能丢失。\n\n原因：{reason}",
                path.display()
            ),
        );
    }

    fn current_overlay_mask(&self) -> u64 {
        let mut mask = 0u64;
        for slot in BindSlot::ALL {
            if self.pressed_slots & (1u16 << (slot as usize)) != 0 {
                mask |= slot.action().bit();
            }
        }
        mask
    }

    fn push_overlay_mask(&mut self) {
        let mask = self.current_overlay_mask();
        self.overlay.borrow_mut().set_mask(mask);
    }

    fn sync_watchdog(&mut self) {
        if self.pressed_slots != 0 && !self.watchdog_running {
            let id = unsafe {
                SetTimer(
                    Some(self.msg_hwnd),
                    TIMER_KEY_WATCHDOG,
                    KEY_WATCHDOG_MS,
                    None,
                )
            };
            if id != 0 {
                self.watchdog_running = true;
            }
        } else if self.pressed_slots == 0 && self.watchdog_running {
            unsafe {
                let _ = KillTimer(Some(self.msg_hwnd), TIMER_KEY_WATCHDOG);
            }
            self.watchdog_running = false;
        }
    }

    fn clear_pressed(&mut self) {
        self.pressed_slots = 0;
        self.raw_keys = [0; 4];
        self.overlay.borrow_mut().set_mask(0);
        if self.watchdog_running {
            unsafe {
                let _ = KillTimer(Some(self.msg_hwnd), TIMER_KEY_WATCHDOG);
            }
            self.watchdog_running = false;
        }
    }

    /// Reconcile the visual mask with the real physical key state. Covers a
    /// missed hook key-up, a dropped `PostMessage`, or keys released while the
    /// secure desktop was active.
    fn reconcile_pressed_keys(&mut self) {
        let (map, capturing) = {
            let session = self.session.borrow();
            (session.map.clone(), session.capture.is_some())
        };
        if capturing {
            return;
        }
        // Rebuild both the slot mask and the raw physical-key state from the
        // (now settled) async key state.
        let mut actual = 0u16;
        let mut raw = [0u64; 4];
        for slot in BindSlot::ALL {
            let key = map.key(slot);
            if key == 0 {
                continue;
            }
            for_each_physical_key(key, |vk| {
                if async_key_down(vk) {
                    raw_set(&mut raw, vk, true);
                }
            });
            if slot_key_held(&raw, key) {
                actual |= 1u16 << (slot as usize);
            }
        }
        self.raw_keys = raw;
        if actual != self.pressed_slots {
            log::debug!(
                "key watchdog reconciled slots {:04x} -> {:04x}",
                self.pressed_slots,
                actual
            );
            self.pressed_slots = actual;
            self.push_overlay_mask();
        }
        self.sync_watchdog();
    }

    fn toggle_overlay_visible(&mut self) {
        let next = !self.overlay.borrow().is_visible();
        self.overlay.borrow_mut().set_visible(next);
        // Clear all pressed state when hiding so the next show starts clean.
        if !next {
            self.clear_pressed();
        }
    }

    fn toggle_locked(&mut self) {
        let next = match self.session.borrow().config.window.mode {
            InteractionMode::Locked => InteractionMode::Edit,
            InteractionMode::Edit => InteractionMode::Locked,
        };
        self.session.borrow_mut().config.window.mode = next;
        self.apply_and_persist();
        self.settings.borrow_mut().refresh_external();
    }

    fn sync_window_geometry(&mut self) {
        let (scale, (x, y)) = {
            let overlay = self.overlay.borrow();
            (overlay.scale(), overlay.position())
        };
        log::debug!("overlay geometry sync: scale={scale:.3} pos=({x},{y})");
        {
            let mut session = self.session.borrow_mut();
            session.config.window.scale = scale.clamp(SCALE_MIN, SCALE_MAX);
            session.config.window.x = Some(x);
            session.config.window.y = Some(y);
        }
        self.persist();
        self.settings.borrow_mut().refresh_external();
    }

    fn set_scale(&mut self, scale: f32) {
        let scale = scale.clamp(SCALE_MIN, SCALE_MAX);
        self.session.borrow_mut().config.window.scale = scale;
        self.apply_and_persist();
        self.settings.borrow_mut().refresh_external();
    }

    fn open_config_dir(&mut self) {
        let dir = self
            .session
            .borrow()
            .config_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        let _ = std::fs::create_dir_all(&dir);
        if let Err(err) = crate::platform::window::open_folder(&dir) {
            log::warn!("open config dir failed: {err:#}");
        }
    }

    fn open_about(&mut self) {
        let info = {
            let session = self.session.borrow();
            AboutInfo {
                config_path: session.config_path.clone(),
                log_path: session.log_path.clone(),
                portable: session.portable,
                hotkeys: session.hotkeys_ok,
            }
        };
        self.about.borrow_mut().open(info);
    }

    fn build_menu(&self) -> Option<windows::Win32::UI::WindowsAndMessaging::HMENU> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        let visible = self.overlay.borrow().is_visible();
        let (locked, scale, hotkeys) = {
            let session = self.session.borrow();
            (
                session.config.window.mode == InteractionMode::Locked,
                session.config.window.scale,
                session.hotkeys_ok,
            )
        };
        let visible_label = if hotkeys[0] {
            "显示键位\tCtrl+Alt+F8"
        } else {
            "显示键位（热键被占用）"
        };
        let lock_label = if hotkeys[1] {
            "锁定模式（点击穿透）\tCtrl+Alt+F9"
        } else {
            "锁定模式（热键被占用）"
        };
        unsafe {
            append_item(menu, visible_label, CMD_TOGGLE_VISIBLE, visible);
            append_item(menu, lock_label, CMD_TOGGLE_LOCK, locked);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
            let sub = CreatePopupMenu().ok()?;
            for pct in SCALE_PRESETS {
                let id = CMD_SCALE_BASE + pct;
                let checked = ((scale * 100.0).round() as i32 - pct as i32).abs() <= 2;
                append_item(sub, &format!("{pct}%"), id, checked);
            }
            let sub_label = wide("键位大小");
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                windows::Win32::UI::WindowsAndMessaging::HMENU(sub.0).0 as usize,
                PCWSTR(sub_label.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
            append_item(menu, "设置…", CMD_SETTINGS, false);
            append_item(menu, "打开配置目录", CMD_OPEN_CONFIG, false);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
            append_item(menu, "关于与更新…", CMD_ABOUT, false);
            append_item(menu, "退出", CMD_EXIT, false);
        }
        Some(menu)
    }

    fn on_menu_command(&mut self, cmd: u32) {
        match cmd {
            CMD_TOGGLE_VISIBLE => self.toggle_overlay_visible(),
            CMD_TOGGLE_LOCK => self.toggle_locked(),
            CMD_SETTINGS => self.settings.borrow_mut().open(),
            CMD_OPEN_CONFIG => self.open_config_dir(),
            CMD_ABOUT => self.open_about(),
            CMD_EXIT => {
                self.persist();
                unsafe {
                    PostQuitMessage(0);
                }
            }
            other
                if other >= CMD_SCALE_BASE + SCALE_PRESETS[0]
                    && other <= CMD_SCALE_BASE + SCALE_PRESETS[6] =>
            {
                let pct = other - CMD_SCALE_BASE;
                if SCALE_PRESETS.contains(&pct) {
                    self.set_scale(pct as f32 / 100.0);
                }
            }
            _ => {}
        }
    }
}

fn append_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    label: &str,
    id: u32,
    checked: bool,
) {
    let text = wide(label);
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(text.as_ptr()));
    }
}

fn register_hotkey(hwnd: HWND, id: i32, vk: u32, label: &str) -> bool {
    match unsafe { RegisterHotKey(Some(hwnd), id, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, vk) } {
        Ok(()) => {
            log::info!("hotkey registered: {label}");
            true
        }
        Err(err) => {
            log::warn!(
                "hotkey {label} unavailable: {}",
                crate::platform::window::describe_os_error(&err)
            );
            false
        }
    }
}

/// `GetAsyncKeyState` wrapper for the 300 ms watchdog reconciliation, which
/// runs well after the input thread has settled the key state.
fn async_key_down(vk: u32) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

/// Visit every physical virtual key that can produce a canonical `key`.
/// L/R Shift canonicalise to `KEY_SHIFT`, L/R Ctrl to `KEY_CTRL`.
fn for_each_physical_key(key: u32, mut visit: impl FnMut(u32)) {
    match key {
        KEY_SHIFT => {
            visit(VK_LSHIFT.0 as u32);
            visit(VK_RSHIFT.0 as u32);
            visit(KEY_SHIFT);
        }
        KEY_CTRL => {
            visit(VK_LCONTROL.0 as u32);
            visit(VK_RCONTROL.0 as u32);
            visit(KEY_CTRL);
        }
        other => visit(other),
    }
}

fn raw_down(raw: &[u64; 4], vk: u32) -> bool {
    if vk == 0 || vk >= 256 {
        return false;
    }
    (raw[(vk >> 6) as usize] >> (vk & 63)) & 1 != 0
}

fn raw_set(raw: &mut [u64; 4], vk: u32, down: bool) {
    if vk == 0 || vk >= 256 {
        return;
    }
    let word = &mut raw[(vk >> 6) as usize];
    let bit = 1u64 << (vk & 63);
    if down {
        *word |= bit;
    } else {
        *word &= !bit;
    }
}

/// True when any physical key that produces `key` is still held according to
/// the hook-maintained state. An empty slot (`key == 0`) is never held.
fn slot_key_held(raw: &[u64; 4], key: u32) -> bool {
    if key == 0 {
        return false;
    }
    let mut held = false;
    for_each_physical_key(key, |vk| held |= raw_down(raw, vk));
    held
}

fn unregister_hotkey(hwnd: HWND, id: i32) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}

fn create_message_window() -> Result<HWND> {
    let mut init_error: Option<anyhow::Error> = None;
    REGISTER_MSG_CLASS.call_once(|| {
        let module = match unsafe { GetModuleHandleW(None) } {
            Ok(m) => m,
            Err(err) => {
                init_error = Some(anyhow::anyhow!("GetModuleHandleW failed: {err:?}"));
                return;
            }
        };
        let class_w = wide(MSG_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(message_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            init_error = Some(anyhow::anyhow!("RegisterClassExW(message) failed"));
        }
    });
    if let Some(err) = init_error {
        return Err(err);
    }
    let module = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW failed")?;
    let class_w = wide(MSG_CLASS);
    let title_w = wide("QSpeedKeyVision");
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
    }
    .context("CreateWindowExW(message) failed")?;
    Ok(hwnd)
}

/// Popup menu handler. It deliberately runs **without** borrowing `QSpeedApp`
/// so key/hotkey messages keep flowing while the modal menu loop is active.
fn show_popup_menu(cell: &RefCell<QSpeedApp>, hwnd: HWND) {
    let Some(menu) = cell.borrow().build_menu() else {
        return;
    };
    let pos = cursor_pos();
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    let cmd = unsafe {
        TrackPopupMenuEx(
            menu,
            (TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            pos.x,
            pos.y,
            hwnd,
            None,
        )
        .0 as u32
    };
    unsafe {
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
    if cmd != 0
        && let Ok(mut app) = cell.try_borrow_mut()
    {
        app.on_menu_command(cmd);
    }
}

unsafe extern "system" fn message_proc(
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
    if msg == MSG_TRAY {
        let event = (lparam.0 & 0xFFFF) as u32;
        if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
            unsafe {
                let _ = PostMessageW(Some(hwnd), MSG_MENU_OPEN, WPARAM(0), LPARAM(0));
            }
        } else if event == WM_LBUTTONDBLCLK {
            unsafe {
                let _ = PostMessageW(Some(hwnd), MSG_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
        }
        return LRESULT(0);
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<QSpeedApp>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let cell = unsafe { &*ptr };
    if msg == MSG_CONTEXT_MENU || msg == MSG_MENU_OPEN {
        show_popup_menu(cell, hwnd);
        return LRESULT(0);
    }
    match cell.try_borrow_mut() {
        Ok(mut app) => app.on_message(msg, wparam, lparam),
        Err(_) => LRESULT(0),
    }
}

/// Entry point used by `main`: load config/log and run the message loop.
pub fn run(
    store: ConfigStore,
    options: LaunchOptions,
    assets_dir: &std::path::Path,
    storage: &StorageLayout,
) -> Result<()> {
    QSpeedApp::run(store, options, assets_dir, storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_W_CODE: u32 = 0x57;

    #[test]
    fn releasing_one_shift_keeps_slot_lit_until_both_are_up() {
        let mut raw = [0u64; 4];
        raw_set(&mut raw, VK_LSHIFT.0 as u32, true);
        raw_set(&mut raw, VK_RSHIFT.0 as u32, true);
        assert!(slot_key_held(&raw, KEY_SHIFT));

        raw_set(&mut raw, VK_LSHIFT.0 as u32, false);
        assert!(
            slot_key_held(&raw, KEY_SHIFT),
            "RShift still holds the slot"
        );

        raw_set(&mut raw, VK_RSHIFT.0 as u32, false);
        assert!(!slot_key_held(&raw, KEY_SHIFT), "both released clears it");
    }

    #[test]
    fn releasing_plain_key_clears_immediately() {
        let mut raw = [0u64; 4];
        raw_set(&mut raw, VK_W_CODE, true);
        assert!(slot_key_held(&raw, VK_W_CODE));
        raw_set(&mut raw, VK_W_CODE, false);
        assert!(!slot_key_held(&raw, VK_W_CODE));
    }

    #[test]
    fn ctrl_left_and_right_variants_are_tracked_independently() {
        let mut raw = [0u64; 4];
        raw_set(&mut raw, VK_RCONTROL.0 as u32, true);
        raw_set(&mut raw, VK_LCONTROL.0 as u32, true);
        assert!(slot_key_held(&raw, KEY_CTRL));
        raw_set(&mut raw, VK_RCONTROL.0 as u32, false);
        assert!(slot_key_held(&raw, KEY_CTRL));
        raw_set(&mut raw, VK_LCONTROL.0 as u32, false);
        assert!(!slot_key_held(&raw, KEY_CTRL));
    }

    #[test]
    fn empty_slot_is_never_held() {
        assert!(!slot_key_held(&[u64::MAX; 4], 0));
    }

    #[test]
    fn out_of_range_virtual_keys_are_ignored() {
        let mut raw = [0u64; 4];
        raw_set(&mut raw, 0, true);
        raw_set(&mut raw, 512, true);
        assert_eq!(raw, [0; 4]);
        assert!(!raw_down(&raw, 512));
    }
}
