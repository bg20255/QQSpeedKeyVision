//! Low-level keyboard hook (`WH_KEYBOARD_LL`) installed on the UI thread.
//!
//! The hook callback never renders and never blocks: it canonicalises the key,
//! either completes an active capture or posts a lightweight key message to
//! the application message window, then always forwards the event untouched.

use crate::core::action::{KEY_DELETE, KEY_ESCAPE, canonical_key};
use crate::core::messages::{MSG_CAPTURED, MSG_KEY_DOWN, MSG_KEY_UP};
use crate::core::session::{CaptureOutcome, Session};
use anyhow::{Result, bail};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicPtr, Ordering};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, KBDLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

struct HookRouter {
    session: Rc<RefCell<Session>>,
    notify: HWND,
}

impl HookRouter {
    /// `key` is the canonical virtual key used for mapping/capture; `raw_vk`
    /// is the physical key code reported by the hook (e.g. `VK_LSHIFT` vs
    /// `VK_RSHIFT`). The raw code is forwarded in the message's lParam so the
    /// app can track left/right modifier state separately.
    fn on_key(&self, key: u32, raw_vk: u32, down: bool) {
        let Ok(mut session) = self.session.try_borrow_mut() else {
            return;
        };
        if let Some(slot) = session.capture {
            if !down {
                return;
            }
            if key == KEY_ESCAPE {
                session.capture = None;
                session.capture_outcome = Some(CaptureOutcome {
                    slot,
                    key: 0,
                    displaced: None,
                    cancelled: true,
                    cleared: false,
                    error: None,
                });
            } else if key == KEY_DELETE {
                session.clear_binding(slot);
                session.capture = None;
                session.capture_outcome = Some(CaptureOutcome {
                    slot,
                    key: 0,
                    displaced: None,
                    cancelled: false,
                    cleared: true,
                    error: None,
                });
            } else {
                let outcome = match session.rebind(slot, key) {
                    Ok(displaced) => CaptureOutcome {
                        slot,
                        key: session.map.key(slot),
                        displaced,
                        cancelled: false,
                        cleared: false,
                        error: None,
                    },
                    Err(err) => CaptureOutcome {
                        slot,
                        key: 0,
                        displaced: None,
                        cancelled: false,
                        cleared: false,
                        error: Some(err.to_string()),
                    },
                };
                session.capture = None;
                session.capture_outcome = Some(outcome);
            }
            unsafe {
                let _ = PostMessageW(Some(self.notify), MSG_CAPTURED, WPARAM(0), LPARAM(0));
            }
            return;
        }

        if let Some(slot) = session.map.slot_for(key) {
            let message = if down { MSG_KEY_DOWN } else { MSG_KEY_UP };
            unsafe {
                let _ = PostMessageW(
                    Some(self.notify),
                    message,
                    WPARAM(slot as usize),
                    LPARAM(raw_vk as isize),
                );
            }
        }
    }
}

static ACTIVE_ROUTER: AtomicPtr<HookRouter> = AtomicPtr::new(std::ptr::null_mut());

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let router = ACTIVE_ROUTER.load(Ordering::Acquire);
        if !router.is_null() {
            let router = unsafe { &*router };
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let message = wparam.0 as u32;
            let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
            let up = message == WM_KEYUP || message == WM_SYSKEYUP;
            if down || up {
                router.on_key(canonical_key(kb.vkCode), kb.vkCode, down);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Owns the hook and its router. Must be dropped on the thread that installed
/// it, before the message window is destroyed.
pub struct KeyboardHook {
    hook: windows::Win32::UI::WindowsAndMessaging::HHOOK,
    router: *mut HookRouter,
}

impl KeyboardHook {
    pub fn install(session: Rc<RefCell<Session>>, notify: HWND) -> Result<Self> {
        let router = Box::into_raw(Box::new(HookRouter { session, notify }));
        ACTIVE_ROUTER.store(router, Ordering::Release);

        let module = unsafe { GetModuleHandleW(None).ok() }.map(|m| HINSTANCE(m.0));
        match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) } {
            Ok(hook) => {
                log::info!("keyboard hook installed");
                Ok(Self { hook, router })
            }
            Err(err) => {
                ACTIVE_ROUTER.store(std::ptr::null_mut(), Ordering::Release);
                unsafe {
                    drop(Box::from_raw(router));
                }
                bail!(
                    "安装键盘钩子失败: {}",
                    crate::platform::window::describe_os_error(&err)
                );
            }
        }
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
        ACTIVE_ROUTER.store(std::ptr::null_mut(), Ordering::Release);
        unsafe {
            drop(Box::from_raw(self.router));
        }
        log::info!("keyboard hook removed");
    }
}
