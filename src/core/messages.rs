//! Private window messages shared between the hook, overlay, settings window
//! and the application message window.

use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// Tray icon callback (lParam = mouse message).
pub const MSG_TRAY: u32 = WM_APP + 1;
/// A mapped key went down / up; wParam = `BindSlot as usize`.
pub const MSG_KEY_DOWN: u32 = WM_APP + 2;
pub const MSG_KEY_UP: u32 = WM_APP + 3;
/// The pending key capture finished; the session already holds the new bindings.
pub const MSG_CAPTURED: u32 = WM_APP + 4;
/// Settings changed the shared session; apply + persist.
pub const MSG_APPLY_CONFIG: u32 = WM_APP + 5;
/// Overlay finished a move/resize gesture; the new geometry is read from the
/// overlay on receipt.
pub const MSG_OVERLAY_MOVED: u32 = WM_APP + 7;
/// Open the shared context menu (from overlay right click).
pub const MSG_CONTEXT_MENU: u32 = WM_APP + 8;
/// Bring the settings window to the foreground.
pub const MSG_OPEN_SETTINGS: u32 = WM_APP + 9;
/// Internal: show the tray/context popup menu. Handled without holding the
/// application borrow so key/hotkey messages keep flowing while it is open.
pub const MSG_MENU_OPEN: u32 = WM_APP + 10;
/// Open the About & updates window (from menu or the settings About button).
pub const MSG_OPEN_ABOUT: u32 = WM_APP + 11;
/// An update helper is waiting to replace files; persist and exit the app so
/// it can swap the executable and relaunch.
pub const MSG_EXIT_FOR_UPDATE: u32 = WM_APP + 12;
/// Startup hook asking the About window to run its update check in the
/// background (enabled by the "自动检查更新" option).
pub const MSG_AUTO_UPDATE_CHECK: u32 = WM_APP + 13;
