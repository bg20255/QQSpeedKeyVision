#![allow(clippy::too_many_arguments)]
//! Thin wrappers around native Win32 child controls (no dialog resources, so
//! the window is entirely described by code and easy to audit).

use crate::platform::window::wide;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HFONT;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetDlgItem, GetWindowTextLengthW, HICON, HMENU, STM_SETICON, SW_HIDE, SW_SHOW,
    SendMessageW, SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::PCWSTR;

pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_TABSTOP: u32 = 0x0001_0000;
pub const WS_BORDER: u32 = 0x0080_0000;

pub const BS_PUSHBUTTON: u32 = 0x0000_0000;
pub const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
pub const BS_AUTOCHECKBOX: u32 = 0x0000_0003;

pub const SS_LEFT: u32 = 0x0000_0000;
pub const SS_NOPREFIX: u32 = 0x0000_0080;

pub const ES_CENTER: u32 = 0x0000_0001;
pub const ES_READONLY: u32 = 0x0000_0800;
pub const ES_AUTOHSCROLL: u32 = 0x0000_0080;
pub const EM_SETSEL: u32 = 0x00B1;
pub const EM_SCROLLCARET: u32 = 0x00B7;

pub const TBS_HORZ: u32 = 0x0000_0000;
pub const TBS_AUTOTICKS: u32 = 0x0000_0001;

pub const BM_SETCHECK: u32 = 0x00F1;
pub const BM_GETCHECK: u32 = 0x00F0;
pub const BST_CHECKED: usize = 1;
pub const BST_UNCHECKED: usize = 0;

pub const TBM_SETRANGE: u32 = 0x0406;
pub const TBM_SETPOS: u32 = 0x0405;
pub const TBM_GETPOS: u32 = 0x0400;
pub const TBM_SETPAGESIZE: u32 = 0x0415;
pub const TBM_SETTICFREQ: u32 = 0x0414;

pub const PBM_SETPOS: u32 = 0x0402;
pub const PBM_SETRANGE32: u32 = 0x0406;

pub const WM_SETFONT: u32 = 0x0030;

static UI_SCALE: AtomicU32 = AtomicU32::new(1000);

/// Logical -> physical scale for the settings window (set once before building).
pub fn set_ui_scale(scale: f32) {
    UI_SCALE.store(
        (scale.clamp(0.75, 3.0) * 1000.0).round() as u32,
        Ordering::Relaxed,
    );
}

pub fn ui_scale() -> f32 {
    UI_SCALE.load(Ordering::Relaxed) as f32 / 1000.0
}

fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> LRESULT {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }
}

/// Create a child control and apply the supplied UI font.
pub fn child(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    let s = ui_scale();
    let (x, y, w, h) = (
        (x as f32 * s).round() as i32,
        (y as f32 * s).round() as i32,
        (w as f32 * s).round() as i32,
        (h as f32 * s).round() as i32,
    );
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(text_w.as_ptr()),
            WINDOW_STYLE(style | WS_CHILD | WS_VISIBLE),
            x,
            y,
            w,
            h,
            Some(parent),
            Some(HMENU(id as *mut core::ffi::c_void)),
            None,
            None,
        )
    }
    .unwrap_or_default();
    if !hwnd.0.is_null() {
        send(hwnd, WM_SETFONT, font.0 as usize, 1_isize);
    }
    hwnd
}

pub fn label(
    parent: HWND,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    child(
        parent,
        "STATIC",
        text,
        SS_LEFT | SS_NOPREFIX,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

/// A read-only, themed EDIT control used as a bordered key-binding field.
pub fn key_field(parent: HWND, id: usize, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    child(
        parent,
        "EDIT",
        "",
        ES_CENTER | ES_READONLY | ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

/// A left-aligned single-line read-only EDIT used for selectable paths.
pub fn path_field(parent: HWND, id: usize, x: i32, y: i32, w: i32, h: i32, font: HFONT) -> HWND {
    child(
        parent,
        "EDIT",
        "",
        ES_READONLY | ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

/// A static control showing an icon at the standard icon size.
pub fn icon(parent: HWND, icon: HICON, id: usize, x: i32, y: i32, w: i32, h: i32) -> HWND {
    let hwnd = child(
        parent,
        "STATIC",
        "",
        0x0000_0003, // SS_ICON
        id,
        x,
        y,
        w,
        h,
        HFONT::default(),
    );
    if !hwnd.0.is_null() {
        send(hwnd, STM_SETICON, icon.0 as usize, 0);
    }
    hwnd
}

pub fn group(
    parent: HWND,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    child(parent, "BUTTON", text, 0x0000_0007, id, x, y, w, h, font)
}

pub fn button(
    parent: HWND,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    child(
        parent,
        "BUTTON",
        text,
        BS_PUSHBUTTON | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

/// Push button drawn with the default-action border (primary choice).
pub fn default_button(
    parent: HWND,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    child(
        parent,
        "BUTTON",
        text,
        BS_DEFPUSHBUTTON | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

pub fn checkbox(
    parent: HWND,
    text: &str,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
) -> HWND {
    child(
        parent,
        "BUTTON",
        text,
        BS_AUTOCHECKBOX | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        font,
    )
}

pub fn trackbar(
    parent: HWND,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    min: i32,
    max: i32,
    tic: i32,
) -> HWND {
    let hwnd = child(
        parent,
        "msctls_trackbar32",
        "",
        TBS_HORZ | TBS_AUTOTICKS | WS_TABSTOP,
        id,
        x,
        y,
        w,
        h,
        HFONT::default(),
    );
    if !hwnd.0.is_null() {
        // TBM_SETRANGE packs min in the low word and max in the high word.
        // The thumb spans [min, max] exactly so its left edge matches the
        // real lower limit instead of an unused 0.
        let range = ((max as usize & 0xFFFF) << 16) | (min as usize & 0xFFFF);
        send(hwnd, TBM_SETRANGE, 1, range as isize);
        send(hwnd, TBM_SETPAGESIZE, 0_usize, 10_isize);
        send(hwnd, TBM_SETTICFREQ, tic.max(1) as usize, 0_isize);
    }
    hwnd
}

pub fn control(parent: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(Some(parent), id as i32).unwrap_or_default() }
}

pub fn set_text(hwnd: HWND, text: &str) {
    if hwnd.0.is_null() {
        return;
    }
    let text_w = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text_w.as_ptr()));
    }
}

pub fn set_check(hwnd: HWND, checked: bool) {
    if hwnd.0.is_null() {
        return;
    }
    send(
        hwnd,
        BM_SETCHECK,
        if checked { BST_CHECKED } else { BST_UNCHECKED },
        0_isize,
    );
}

pub fn get_check(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    send(hwnd, BM_GETCHECK, 0, 0).0 != 0
}

/// Scroll a single-line EDIT to its end so the file name stays visible when
/// the control is narrower than the full path. Effective only while visible.
pub fn scroll_to_end(hwnd: HWND) {
    if !hwnd.0.is_null() {
        let len = unsafe { GetWindowTextLengthW(hwnd) } as usize;
        unsafe {
            let _ = SetFocus(Some(hwnd));
        }
        send(hwnd, EM_SETSEL, len, len as isize);
        send(hwnd, EM_SCROLLCARET, 0, 0);
    }
}

/// Native progress bar (Common Controls v6) with a 0..=1000 range. The bar
/// starts hidden so callers only reveal it while an update is in progress.
pub fn progress_bar(parent: HWND, id: usize, x: i32, y: i32, w: i32, h: i32) -> HWND {
    let hwnd = child(
        parent,
        "msctls_progress32",
        "",
        0,
        id,
        x,
        y,
        w,
        h,
        HFONT::default(),
    );
    if !hwnd.0.is_null() {
        send(hwnd, PBM_SETRANGE32, 0, 1000);
    }
    hwnd
}

pub fn set_progress(hwnd: HWND, permille: u16) {
    if !hwnd.0.is_null() {
        send(hwnd, PBM_SETPOS, permille.min(1000) as usize, 0);
    }
}

pub fn show(hwnd: HWND, visible: bool) {
    if !hwnd.0.is_null() {
        unsafe {
            let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }
}

pub fn tb_set(hwnd: HWND, position: i32) {
    if !hwnd.0.is_null() {
        send(hwnd, TBM_SETPOS, 1_usize, position as isize);
    }
}

pub fn tb_get(hwnd: HWND) -> i32 {
    if hwnd.0.is_null() {
        return 0;
    }
    send(hwnd, TBM_GETPOS, 0_usize, 0_isize).0 as i32
}
