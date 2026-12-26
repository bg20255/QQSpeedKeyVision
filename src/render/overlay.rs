//! Transparent layered overlay window with a pure-GDI pixel pipeline.
//!
//! * Window: `WS_POPUP + WS_EX_LAYERED | TOOLWINDOW | NOACTIVATE | TOPMOST`.
//! * Content: alpha-premultiplied 32-bit DIB filled with alpha 1/255 (visually
//!   transparent but hit-testable), then each key's glow and body are
//!   composited with `AlphaBlend` and presented through
//!   `UpdateLayeredWindow(ULW_ALPHA)`. No card, no panel, no background.
//! * Interaction (edit mode): the entire rectangle belongs to the overlay —
//!   edges resize (aspect locked) and every inner pixel (keys and gaps) drags.
//!   Locked mode adds `WS_EX_TRANSPARENT` + `HTTRANSPARENT` so the whole
//!   rectangle clicks through to the game.

use crate::core::action::ActionId;
use crate::core::config::{InteractionMode, OPACITY_MIN, SCALE_MAX, SCALE_MIN, WindowConfig};
use crate::core::messages::MSG_CONTEXT_MENU;
use crate::platform::window::{
    clamp_to_area, cursor_pos, dpi_scale, screen_to_client, wide, work_area,
};
use crate::render::atlas::{Atlas, KeyPlacement, Manifest, SpriteFrames};
use anyhow::{Context, Result, bail};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Once;
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EndPaint, GdiFlush, GetStockObject, HDC, HGDIOBJ, NULL_BRUSH, PAINTSTRUCT, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT,
    HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WINDOWPOS, WM_CONTEXTMENU, WM_DPICHANGED, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_SIZE, WM_SIZING,
    WM_SYSCOMMAND, WM_TIMER, WM_WINDOWPOSCHANGED, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

const CLASS_NAME: &str = "QSpeedKeyVisionOverlayWindow";
const TIMER_HOVER: usize = 1;
const HOVER_POLL_MS: u32 = 40;
const WINDOW_TITLE: &str = "QSpeedKeyVision Overlay";
const RESIZE_BORDER: i32 = 10;

struct GdiBitmap {
    dc: HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    _bits: *mut c_void,
    width: i32,
    height: i32,
}

impl GdiBitmap {
    fn create(width: i32, height: i32) -> Result<Self> {
        if width <= 0 || height <= 0 {
            bail!("invalid bitmap size {width}x{height}");
        }
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            bail!("CreateCompatibleDC failed");
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default(); 1],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap =
            match unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    unsafe {
                        let _ = DeleteDC(dc);
                    }
                    bail!("CreateDIBSection failed ({width}x{height})");
                }
            };
        let old = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
        Ok(Self {
            dc,
            bitmap,
            old,
            _bits: bits,
            width,
            height,
        })
    }

    fn from_bgra(width: u32, height: u32, bytes: &[u8]) -> Result<Self> {
        let bmp = Self::create(width as i32, height as i32)?;
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), bmp._bits as *mut u8, bytes.len());
        }
        Ok(bmp)
    }
}

impl Drop for GdiBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

struct DrawEntry {
    action: ActionId,
    placement: KeyPlacement,
    frames: SpriteFrames,
}

pub struct Overlay {
    hwnd: HWND,
    notify: HWND,
    keys_src: GdiBitmap,
    /// Optional halo layer; `None` when the effects atlas is unavailable.
    fx_src: Option<GdiBitmap>,
    dest: Option<GdiBitmap>,
    entries: Vec<DrawEntry>,
    manifest: Manifest,

    mask: u64,
    scale: f32,
    opacity: f32,
    dpi: f32,
    locked: bool,
    always_on_top: bool,
    visible: bool,
    hovered: bool,
    /// Position supplied by WM_WINDOWPOSCHANGED for live preview during the
    /// system sizing loop (the window rect may not be committed yet).
    pending_origin: Option<(i32, i32)>,
}

static REGISTER_CLASS: Once = Once::new();

fn build_manifest_fields(manifest: &Manifest) -> Result<Vec<DrawEntry>> {
    let mut entries = Vec::with_capacity(manifest.layout.keys.len());
    for placement in &manifest.layout.keys {
        let action = ActionId::from_atlas_id(&placement.id)
            .with_context(|| format!("图集包含未知键位 {}", placement.id))?;
        let frames = manifest.frames(&placement.id)?.clone();
        entries.push(DrawEntry {
            action,
            placement: placement.clone(),
            frames,
        });
    }
    Ok(entries)
}

impl Overlay {
    pub fn create(atlas: Atlas, notify: HWND, config: &WindowConfig) -> Result<Rc<RefCell<Self>>> {
        register_class()?;
        let entries = build_manifest_fields(&atlas.manifest)?;
        let keys_src = GdiBitmap::from_bgra(
            atlas.manifest.textures.keys.width,
            atlas.manifest.textures.keys.height,
            &atlas.keys,
        )?;
        let fx_src = match atlas.effects.as_deref() {
            Some(bytes) => match GdiBitmap::from_bgra(
                atlas.manifest.textures.effects.width,
                atlas.manifest.textures.effects.height,
                bytes,
            ) {
                Ok(bitmap) => Some(bitmap),
                Err(err) => {
                    log::warn!("effects layer disabled (GDI bitmap failed): {err:#}");
                    None
                }
            },
            None => None,
        };

        let module = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW failed")?;
        let class_w = wide(CLASS_NAME);
        let title_w = wide(WINDOW_TITLE);
        let style = WS_POPUP;
        let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if config.always_on_top {
            ex_style |= WS_EX_TOPMOST;
        }
        if config.mode == InteractionMode::Locked {
            ex_style |= WS_EX_TRANSPARENT;
        }
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                0,
                0,
                604,
                238,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }
        .context("CreateWindowExW(overlay) failed")?;

        let overlay = Rc::new(RefCell::new(Self {
            hwnd,
            notify,
            keys_src,
            fx_src,
            dest: None,
            entries,
            manifest: atlas.manifest.clone(),
            mask: 0,
            scale: config.scale.clamp(SCALE_MIN, SCALE_MAX),
            opacity: config.opacity.clamp(OPACITY_MIN, 1.0),
            dpi: 1.0,
            locked: config.mode == InteractionMode::Locked,
            always_on_top: config.always_on_top,
            visible: false,
            hovered: false,
            pending_origin: None,
        }));
        let ptr = Rc::as_ptr(&overlay) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        }

        {
            let mut guard = overlay.borrow_mut();
            guard.initialise(config);
        }
        Ok(overlay)
    }

    fn initialise(&mut self, config: &WindowConfig) {
        self.dpi = dpi_scale(self.hwnd);
        let (width, height) = self.physical_size();
        self.rebuild_for_size(width, height);
        let (x, y) = match (config.x, config.y) {
            (Some(x), Some(y)) => {
                let area = work_area(self.hwnd);
                clamp_to_area(x, y, width, height, area)
            }
            _ => self.default_position(),
        };
        self.move_resize(x, y, width, height);
        self.apply_z_order();
        self.render();
        self.set_visible(true);
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_HOVER, HOVER_POLL_MS, None);
        }
    }

    /// Initial placement used when no saved position exists: bottom-right of
    /// the primary work area, clear of the taskbar.
    fn default_position(&self) -> (i32, i32) {
        let (width, height) = self.physical_size();
        let area = crate::platform::window::primary_work_area();
        clamp_to_area(
            area.right - width - 24,
            area.bottom - height - 24,
            width,
            height,
            area,
        )
    }

    /// Move back to the default bottom-right placement (used after restoring
    /// default settings) and return the resulting screen coordinates.
    pub fn reset_to_default_position(&mut self) -> (i32, i32) {
        let (width, height) = self.physical_size();
        let (x, y) = self.default_position();
        self.move_resize(x, y, width, height);
        if self.visible {
            self.render();
        }
        (x, y)
    }

    fn base_logical_size(&self) -> (f32, f32) {
        let pad = self.manifest.effect_pad as f32;
        (
            self.manifest.layout.width + 2.0 * pad,
            self.manifest.layout.height + 2.0 * pad,
        )
    }

    fn physical_size(&self) -> (i32, i32) {
        let (bw, bh) = self.base_logical_size();
        let eff = self.scale * self.dpi;
        ((bw * eff).round() as i32, (bh * eff).round() as i32)
    }

    fn move_resize(&mut self, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    fn apply_z_order(&self) {
        let insert_after = if self.always_on_top {
            Some(HWND_TOPMOST)
        } else {
            Some(HWND_NOTOPMOST)
        };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn rebuild_for_size(&mut self, width: i32, height: i32) {
        let width = width.max(16);
        let height = height.max(16);
        match GdiBitmap::create(width, height) {
            Ok(dest) => self.dest = Some(dest),
            Err(err) => {
                log::error!("overlay back buffer allocation failed: {err:#}");
                self.dest = None;
            }
        }
    }

    pub fn set_mask(&mut self, mask: u64) {
        if self.mask == mask {
            return;
        }
        self.mask = mask;
        if self.visible {
            self.render();
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.render();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        } else {
            self.hovered = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn position(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        (rect.left, rect.top)
    }

    pub fn apply_config(&mut self, config: &WindowConfig) {
        let scale = config.scale.clamp(SCALE_MIN, SCALE_MAX);
        let opacity = config.opacity.clamp(OPACITY_MIN, 1.0);
        let locked = config.mode == InteractionMode::Locked;
        let style_changed = self.locked != locked || self.always_on_top != config.always_on_top;
        if self.locked != locked {
            self.locked = locked;
            if locked {
                self.hovered = false;
            }
        }
        self.always_on_top = config.always_on_top;
        if style_changed {
            self.update_extended_style();
            self.apply_z_order();
        }
        let opacity_changed = (self.opacity - opacity).abs() > 0.001;
        self.opacity = opacity;
        if (self.scale - scale).abs() > 0.0005 {
            self.resize_to_scale(scale);
        } else if opacity_changed && self.visible {
            // Opacity is baked into the DIB (see `apply_opacity`), so a change
            // needs a full recompose rather than only re-presenting.
            self.render();
        } else if style_changed && self.visible {
            // Repaint after a style change so a hover frame drawn while still
            // in edit mode is not left in the presented surface after locking.
            self.render();
        }
    }

    fn update_extended_style(&self) {
        let mut style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if self.always_on_top {
            style |= WS_EX_TOPMOST;
        }
        if self.locked {
            style |= WS_EX_TRANSPARENT;
        }
        unsafe {
            SetWindowLongPtrW(
                self.hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
                style.0 as isize,
            );
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    /// Resize to a new visual scale, keeping the top-left corner (clamped to
    /// the current monitor work area) and re-rendering immediately.
    pub fn resize_to_scale(&mut self, scale: f32) {
        let scale = scale.clamp(SCALE_MIN, SCALE_MAX);
        self.scale = scale;
        let (width, height) = self.physical_size();
        let (x, y) = self.position();
        let area = work_area(self.hwnd);
        let (x, y) = clamp_to_area(x, y, width, height, area);
        self.rebuild_for_size(width, height);
        self.move_resize(x, y, width, height);
        if self.visible {
            self.render();
        }
    }

    fn render(&mut self) {
        let Some(dest) = self.dest.as_ref() else {
            return;
        };
        // Layered-window hit testing treats alpha == 0 pixels as holes. Fill
        // the whole surface with the smallest non-zero alpha (premultiplied
        // BGRA 0,0,0,1 = invisible at 1/255) so edit mode owns the complete
        // rectangle, including the gaps between keycaps. Locked mode still
        // passes every click through via WS_EX_TRANSPARENT + HTTRANSPARENT.
        let pixels = (dest.width as usize) * (dest.height as usize);
        let words = unsafe { std::slice::from_raw_parts_mut(dest._bits as *mut u32, pixels) };
        words.fill(0x0100_0000);

        let ps = self.manifest.pixel_scale as f32;
        let eff = self.scale * self.dpi;
        let pad = self.manifest.effect_pad as f32;
        let body_pad = self.manifest.body_pad as f32;
        let origin_x = pad * eff;
        let origin_y = pad * eff;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let dest_dc = dest.dc;
        // Layer 0 = optional halos (or transparent idle shadows);
        // layer 1 = key faces. Without an effects atlas only layer 1 runs.
        for layer in 0..2 {
            if layer == 0 && self.fx_src.is_none() {
                continue;
            }
            for entry in &self.entries {
                let lit = self.mask & entry.action.bit() != 0;
                let p = &entry.placement;
                let (source_dc, frame, pad_logical) = if layer == 0 {
                    let fx = match self.fx_src.as_ref() {
                        Some(fx) => fx,
                        None => continue,
                    };
                    (
                        fx.dc,
                        if lit {
                            entry.frames.glow
                        } else {
                            entry.frames.shadow
                        },
                        pad,
                    )
                } else {
                    (
                        self.keys_src.dc,
                        if lit {
                            entry.frames.lit
                        } else {
                            entry.frames.idle
                        },
                        body_pad,
                    )
                };
                let dx = (origin_x + (p.x - pad_logical) * eff).round() as i32;
                let dy = (origin_y + (p.y - pad_logical) * eff).round() as i32;
                let dw = (frame[2] as f32 / ps * eff).round() as i32;
                let dh = (frame[3] as f32 / ps * eff).round() as i32;
                if dw <= 0 || dh <= 0 {
                    continue;
                }
                let ok = unsafe {
                    AlphaBlend(
                        dest_dc,
                        dx,
                        dy,
                        dw,
                        dh,
                        source_dc,
                        frame[0] as i32,
                        frame[1] as i32,
                        frame[2] as i32,
                        frame[3] as i32,
                        blend,
                    )
                };
                if !ok.as_bool() {
                    log::warn!("AlphaBlend failed for {:?} layer {layer}", entry.action);
                }
            }
        }
        if self.hovered && !self.locked {
            // Flush batched GDI AlphaBlend work first; otherwise the delayed
            // batch could overwrite the pixels written directly below.
            unsafe {
                let _ = GdiFlush();
            }
            self.draw_hover_frame(dest);
        }
        apply_opacity(dest, self.opacity);
        self.present();
    }

    /// Edit-mode affordance: dark outer hairline + cyan inner line + four
    /// corner handles drawn directly into the premultiplied DIB. Visible over
    /// both light and dark game scenes.
    fn draw_hover_frame(&self, dest: &GdiBitmap) {
        let w = dest.width;
        let h = dest.height;
        if w < 24 || h < 24 {
            return;
        }
        let bits = dest._bits as *mut u8;
        let dpi = self.dpi.max(1.0);
        let inset = (4.0 * dpi).round() as i32;
        let thickness = (dpi).round().max(1.0) as i32;
        let handle = (8.0 * dpi).round().max(6.0) as i32;
        // Premultiplied BGRA colours.
        const DARK: [u8; 4] = [22, 13, 7, 185];
        const CYAN: [u8; 4] = [240, 217, 93, 240];
        let left = inset;
        let top = inset;
        let right = w - 1 - inset;
        let bottom = h - 1 - inset;
        if right - left <= thickness * 4 {
            return;
        }
        // Outer dark hairline for contrast on bright scenes.
        stroke_rect(bits, w, h, left, top, right, bottom, thickness, DARK);
        // Inner cyan line.
        stroke_rect(
            bits,
            w,
            h,
            left + thickness,
            top + thickness,
            right - thickness,
            bottom - thickness,
            thickness,
            CYAN,
        );
        // Four corner handles: cyan square with a dark 1px outline.
        let half = handle / 2;
        for (cx, cy) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            fill_rect(
                bits,
                w,
                h,
                cx - half - 1,
                cy - half - 1,
                cx + half + 1,
                cy + half + 1,
                DARK,
            );
            fill_rect(
                bits,
                w,
                h,
                cx - half,
                cy - half,
                cx + half,
                cy + half,
                [255, 231, 99, 255],
            );
        }
    }

    /// Push the current DIB to the compositor with `UpdateLayeredWindow`.
    fn present(&self) {
        let Some(dest) = self.dest.as_ref() else {
            return;
        };
        let (x, y) = match self.pending_origin {
            Some(origin) => origin,
            None => {
                let mut rect = RECT::default();
                unsafe {
                    let _ = GetWindowRect(self.hwnd, &mut rect);
                }
                (rect.left, rect.top)
            }
        };
        let dst = POINT { x, y };
        let size = SIZE {
            cx: dest.width,
            cy: dest.height,
        };
        let src = POINT { x: 0, y: 0 };
        // Opacity is already baked into the premultiplied DIB. Keeping
        // SourceConstantAlpha at 255 ensures the 1/255 background alpha used
        // for layered hit-testing is never rounded down to zero.
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if let Err(err) = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(dest.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        } {
            log::warn!(
                "UpdateLayeredWindow failed: {}",
                crate::platform::window::describe_os_error(&err)
            );
        }
    }

    fn hit_test(&self, screen_x: i32, screen_y: i32) -> LRESULT {
        // Locked: the whole window clicks through and stays fixed.
        if self.locked {
            return LRESULT(HTTRANSPARENT as isize);
        }
        let Some(dest) = self.dest.as_ref() else {
            return LRESULT(HTTRANSPARENT as isize);
        };
        let (cx, cy) = screen_to_client(self.hwnd, screen_x, screen_y);
        let w = dest.width;
        let h = dest.height;
        let border = (RESIZE_BORDER as f32 * self.dpi).round() as i32;
        let on_left = cx < border;
        let on_right = cx >= w - border;
        let on_top = cy < border;
        let on_bottom = cy >= h - border;
        let edge = match (on_left, on_right, on_top, on_bottom) {
            (true, _, true, _) => Some(HTTOPLEFT),
            (_, true, true, _) => Some(HTTOPRIGHT),
            (true, _, _, true) => Some(HTBOTTOMLEFT),
            (_, true, _, true) => Some(HTBOTTOMRIGHT),
            (true, _, _, _) => Some(HTLEFT),
            (_, true, _, _) => Some(HTRIGHT),
            (_, _, true, _) => Some(HTTOP),
            (_, _, _, true) => Some(HTBOTTOM),
            _ => None,
        };
        if let Some(edge) = edge {
            return LRESULT(edge as isize);
        }
        // Edit mode: any point inside the rectangle (including transparent
        // padding) can be held to drag the window.
        LRESULT(HTCAPTION as isize)
    }

    /// Keep the hover frame in sync with the real cursor position. A 40 ms
    /// timer covers entry/exit over both client and non-client (caption/edge)
    /// areas, regardless of whether the window is active.
    fn poll_hover(&mut self) {
        let inside = if self.locked || !self.visible {
            false
        } else {
            let p = cursor_pos();
            let mut rect = RECT::default();
            unsafe {
                let _ = GetWindowRect(self.hwnd, &mut rect);
            }
            p.x >= rect.left && p.x < rect.right && p.y >= rect.top && p.y < rect.bottom
        };
        if inside != self.hovered {
            self.hovered = inside;
            if self.visible {
                self.render();
            }
        }
    }

    fn on_user_resize(&mut self, width: i32, height: i32) {
        if self
            .dest
            .as_ref()
            .is_some_and(|d| d.width == width && d.height == height)
        {
            return;
        }
        let (base_w, _) = self.base_logical_size();
        let denom = base_w * self.dpi;
        if denom <= 0.0 {
            return;
        }
        let new_scale = (width as f32 / denom).clamp(SCALE_MIN, SCALE_MAX);
        log::debug!("overlay resized to {width}x{height} -> scale {new_scale:.3}");
        self.scale = new_scale;
        self.rebuild_for_size(width, height);
        if self.visible {
            self.render();
        }
    }

    fn on_sizing(&mut self, edge: u32, rect_ptr: LPARAM) -> LRESULT {
        const WMSZ_LEFT: u32 = 1;
        const WMSZ_RIGHT: u32 = 2;
        const WMSZ_TOP: u32 = 3;
        const WMSZ_TOPLEFT: u32 = 4;
        const WMSZ_TOPRIGHT: u32 = 5;
        const WMSZ_BOTTOMLEFT: u32 = 7;
        const WMSZ_BOTTOMRIGHT: u32 = 8;

        let (base_w, base_h) = self.base_logical_size();
        let aspect = base_w / base_h;
        let min_w = (base_w * SCALE_MIN * self.dpi).round() as i32;
        let max_w = (base_w * SCALE_MAX * self.dpi).round() as i32;
        let min_h = (base_h * SCALE_MIN * self.dpi).round() as i32;
        let max_h = (base_h * SCALE_MAX * self.dpi).round() as i32;
        let rect = rect_ptr.0 as *mut RECT;
        if rect.is_null() {
            return LRESULT(0);
        }
        let rect = unsafe { &mut *rect };

        // Horizontal edges/corners drive width; top/bottom edges drive height.
        // Both directions are supported (shrink and enlarge).
        let horizontal = matches!(
            edge,
            WMSZ_LEFT
                | WMSZ_RIGHT
                | WMSZ_TOPLEFT
                | WMSZ_TOPRIGHT
                | WMSZ_BOTTOMLEFT
                | WMSZ_BOTTOMRIGHT
        );
        let (width, height) = if horizontal {
            let width = (rect.right - rect.left).clamp(min_w, max_w);
            (width, (width as f32 / aspect).round() as i32)
        } else {
            let height = (rect.bottom - rect.top).clamp(min_h, max_h);
            ((height as f32 * aspect).round() as i32, height)
        };

        // Anchor the edge opposite to the one being dragged.
        match edge {
            WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT => rect.left = rect.right - width,
            _ => rect.right = rect.left + width,
        }
        match edge {
            WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT => rect.top = rect.bottom - height,
            _ => rect.bottom = rect.top + height,
        }
        LRESULT(1)
    }

    fn on_dpi_changed(&mut self, wparam: WPARAM, lparam: LPARAM) {
        let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as f32 / 96.0;
        if new_dpi > 0.1 {
            self.dpi = new_dpi;
        }
        let suggested = lparam.0 as *const RECT;
        if !suggested.is_null() {
            let r = unsafe { *suggested };
            let (width, height) = self.physical_size();
            let area = work_area(self.hwnd);
            let (x, y) = clamp_to_area(r.left, r.top, width, height, area);
            self.rebuild_for_size(width, height);
            self.move_resize(x, y, width, height);
            if self.visible {
                self.render();
            }
        }
    }

    fn wnd_proc(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_NCMOUSEMOVE | WM_MOUSEMOVE | WM_TIMER => {
                self.poll_hover();
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                self.hit_test(x, y)
            }
            WM_WINDOWPOSCHANGED => {
                let pos = lparam.0 as *const WINDOWPOS;
                if !pos.is_null() {
                    let wp = unsafe { &*pos };
                    let resized = (wp.flags.0 & SWP_NOSIZE.0) == 0 && wp.cx >= 16 && wp.cy >= 16;
                    self.pending_origin = Some((wp.x, wp.y));
                    if resized {
                        // Rebuild the DIB and present at the NEW size immediately
                        // so dragging shows a live, true-scale preview.
                        self.on_user_resize(wp.cx, wp.cy);
                    }
                    if self.visible {
                        self.present();
                    }
                    self.pending_origin = None;
                }
                LRESULT(0)
            }
            WM_MOVE => {
                if self.visible {
                    self.present();
                }
                LRESULT(0)
            }
            WM_SIZE => {
                let width = (lparam.0 & 0xFFFF) as i32;
                let height = ((lparam.0 >> 16) & 0xFFFF) as i32;
                if width >= 16 && height >= 16 {
                    self.on_user_resize(width, height);
                }
                LRESULT(0)
            }
            WM_SIZING => self.on_sizing(wparam.0 as u32, lparam),
            WM_GETMINMAXINFO => LRESULT(0),
            WM_EXITSIZEMOVE => {
                let mut rect = RECT::default();
                unsafe {
                    let _ = GetWindowRect(self.hwnd, &mut rect);
                }
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                if width >= 16 && height >= 16 {
                    self.on_user_resize(width, height);
                }
                // Final present after the sizing loop ends, committing the
                // settled size to the compositor.
                self.present();
                unsafe {
                    let _ = PostMessageW(
                        Some(self.notify),
                        crate::core::messages::MSG_OVERLAY_MOVED,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let ctrl_down = (unsafe { GetKeyState(VK_CONTROL.0 as i32) } as i16) < 0;
                if ctrl_down && delta != 0 {
                    let step = if delta > 0 { 0.05 } else { -0.05 };
                    self.resize_to_scale((self.scale + step).clamp(SCALE_MIN, SCALE_MAX));
                    unsafe {
                        let _ = PostMessageW(
                            Some(self.notify),
                            crate::core::messages::MSG_OVERLAY_MOVED,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                LRESULT(0)
            }
            // Edit mode hit-tests the whole rectangle as HTCAPTION / resize
            // edges, so a right-click arrives as WM_NCRBUTTONUP rather than
            // WM_RBUTTONUP; the system may also deliver WM_CONTEXTMENU. All
            // three forms request the shared popup menu. Locked mode clicks
            // pass through to the window below, so no menu is shown there.
            WM_RBUTTONUP | WM_NCRBUTTONUP | WM_CONTEXTMENU => {
                unsafe {
                    let _ = PostMessageW(Some(self.notify), MSG_CONTEXT_MENU, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let _ = BeginPaint(self.hwnd, &mut ps);
                    let _ = EndPaint(self.hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                self.on_dpi_changed(wparam, lparam);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(self.hwnd, msg, wparam, lparam) },
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER);
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

/// Multiply every premultiplied BGRA pixel by `opacity`, clamping alpha to
/// at least 1 so the layered surface never develops hit-test holes. At full
/// opacity this is a no-op because the background already sits at alpha 1.
fn apply_opacity(dest: &GdiBitmap, opacity: f32) {
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity >= 0.999 {
        return;
    }
    let scale = (opacity * 256.0).round() as u32;
    let pixels = (dest.width as usize) * (dest.height as usize);
    let words = unsafe { std::slice::from_raw_parts_mut(dest._bits as *mut u32, pixels) };
    for word in words.iter_mut() {
        let v = *word;
        let b = ((v & 0xFF) * scale) >> 8;
        let g = (((v >> 8) & 0xFF) * scale) >> 8;
        let r = (((v >> 16) & 0xFF) * scale) >> 8;
        let a = (((v >> 24) & 0xFF) * scale) >> 8;
        let a = a.max(1);
        *word = b | (g << 8) | (r << 16) | (a << 24);
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    bits: *mut u8,
    w: i32,
    h: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    colour: [u8; 4],
) {
    let x0 = left.max(0);
    let y0 = top.max(0);
    let x1 = right.min(w - 1);
    let y1 = bottom.min(h - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    for y in y0..=y1 {
        let row = y * w;
        for x in x0..=x1 {
            let idx = ((row + x) * 4) as usize;
            unsafe {
                std::ptr::copy_nonoverlapping(colour.as_ptr(), bits.add(idx), 4);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rect(
    bits: *mut u8,
    w: i32,
    h: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    t: i32,
    colour: [u8; 4],
) {
    fill_rect(bits, w, h, left, top, right, top + t - 1, colour);
    fill_rect(bits, w, h, left, bottom - t + 1, right, bottom, colour);
    fill_rect(bits, w, h, left, top, left + t - 1, bottom, colour);
    fill_rect(bits, w, h, right - t + 1, top, right, bottom, colour);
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
        let class_w = wide(CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            hbrBackground: unsafe {
                windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(NULL_BRUSH).0)
            },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            result = Err(anyhow::anyhow!("RegisterClassExW(overlay) failed"));
        }
    });
    result
}

unsafe extern "system" fn overlay_proc(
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
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Overlay>;
    if raw.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: the pointer is owned by the live `Rc<RefCell<Overlay>>` stored in
    // the application; messages run on the UI thread that created the window.
    // WM_NCLBUTTONDOWN / WM_NCRBUTTONDOWN / WM_SYSCOMMAND can synchronously
    // enter Windows' modal move-size loop via DefWindowProcW. Passing them
    // through without borrowing lets the nested WM_SIZING /
    // WM_WINDOWPOSCHANGED / WM_EXITSIZEMOVE messages borrow the overlay
    // normally.
    if matches!(msg, WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_SYSCOMMAND) {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let cell = unsafe { &*raw };
    match cell.try_borrow_mut() {
        Ok(mut overlay) => overlay.wnd_proc(msg, wparam, lparam),
        Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
