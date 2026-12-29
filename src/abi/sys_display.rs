//! Syscalls ABI de pantalla y gráficos 2D (IFACE_DISPLAY v2 + PPA).

use crate::gfx::{Canvas, Color, PANEL_H, PANEL_W};
use crate::kernel::{
    CompositorCommand, DisplayCommand, Event, Orientation,
    runtime::{self, AppSurface},
};
use crate::platform::app_guard;

use super::guard::*;
use super::types::*;
// --- Display / GFX ---

fn code_to_orient(code: u8) -> Option<Orientation> {
    match code {
        0 => Some(Orientation::Portrait0),
        1 => Some(Orientation::Landscape90),
        2 => Some(Orientation::Portrait180),
        3 => Some(Orientation::Landscape270),
        _ => None,
    }
}

pub(crate) extern "C" fn abi_display_acquire(out_surface: *mut AppSurface) -> i32 {
    abi_i32(|| {
        let out_slot = match unsafe { opt_typed_mut_from_c(out_surface) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let rc = emit_and_dispatch(Event::Compositor(CompositorCommand::EnterApp));
        if rc != PIZZA_OK {
            return rc;
        }
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        // Habilitar acceso PMP (`pmp11`) de U-mode al shadow framebuffer RGB565
        app_guard::set_umode_shadow_fb_access(true);
        if let Some(dst) = out_slot {
            *dst = surf;
        }
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_display_release() -> i32 {
    abi_i32(|| {
        app_guard::set_umode_shadow_fb_access(false);
        emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp))
    })
}

pub(crate) extern "C" fn abi_display_surface(out_surface: *mut AppSurface) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_surface) }) else {
            return PIZZA_ERR_INVALID;
        };
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        *dst = surf;
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_display_present(dirty_offset: u32, dirty_len: u32) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        let rc = emit_and_dispatch(Event::Display(DisplayCommand::AppPresent {
            dirty_offset,
            dirty_len,
        }));
        pump_kernel_throttled();
        rc
    })
}

pub(crate) extern "C" fn abi_display_set_orientation(orient: u8) -> i32 {
    abi_i32(|| {
        let Some(o) = code_to_orient(orient) else {
            return PIZZA_ERR_INVALID;
        };
        emit_and_dispatch(Event::Compositor(CompositorCommand::SetOrientation(o)))
    })
}

fn with_app_canvas(f: impl FnOnce(&mut Canvas<'_>)) -> i32 {
    if !runtime::display::is_app_active() {
        return PIZZA_ERR_NO_PERM;
    }
    let surf = runtime::display::surface();
    if surf.ready == 0 || surf.fb_ptr.is_null() {
        return PIZZA_ERR_NOT_READY;
    }
    let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
    let fb_bytes = PANEL_W * PANEL_H * 2;
    let fb = unsafe { core::slice::from_raw_parts_mut(surf.fb_ptr as *mut u8, fb_bytes) };
    let mut canvas = Canvas::new(fb, PANEL_W, PANEL_H, orient);
    f(&mut canvas);
    PIZZA_OK
}

#[inline]
fn logical_rect_to_phys(
    orient: Orientation,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Option<(usize, usize, usize, usize)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let (lw, lh) = match orient {
        Orientation::Landscape90 | Orientation::Landscape270 => (PANEL_H as i32, PANEL_W as i32),
        Orientation::Portrait0 | Orientation::Portrait180 => (PANEL_W as i32, PANEL_H as i32),
    };
    let x0 = x.max(0).min(lw);
    let y0 = y.max(0).min(lh);
    let x1 = x.saturating_add(w).max(0).min(lw);
    let y1 = y.saturating_add(h).max(0).min(lh);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let (rx0, ry0, rx1, ry1) = match orient {
        Orientation::Portrait0 => (x0, y0, x1, y1),
        Orientation::Landscape90 => (PANEL_W as i32 - y1, x0, PANEL_W as i32 - y0, x1),
        Orientation::Portrait180 => (
            PANEL_W as i32 - x1,
            PANEL_H as i32 - y1,
            PANEL_W as i32 - x0,
            PANEL_H as i32 - y0,
        ),
        Orientation::Landscape270 => (y0, PANEL_H as i32 - x1, y1, PANEL_H as i32 - x0),
    };
    Some((
        rx0 as usize,
        ry0 as usize,
        (rx1 - rx0) as usize,
        (ry1 - ry0) as usize,
    ))
}

pub(crate) extern "C" fn abi_gfx_clear(r: u8, g: u8, b: u8) -> i32 {
    abi_i32(|| with_app_canvas(|c| c.clear(Color::rgb(r, g, b))))
}

pub(crate) extern "C" fn abi_gfx_fill_rect(x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) -> i32 {
    abi_i32(|| with_app_canvas(|c| c.fill_rect(x, y, w, h, Color::rgb(r, g, b))))
}

pub(crate) extern "C" fn abi_gfx_draw_text(
    x: i32,
    y: i32,
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    r: u8,
    g: u8,
    b: u8,
) -> i32 {
    abi_i32(|| {
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        with_app_canvas(|c| c.draw_text(x, y, s, sc, Color::rgb(r, g, b), None))
    })
}

pub(crate) extern "C" fn abi_display_present_rect(x: i32, y: i32, w: i32, h: i32) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        let (px, py, pw, ph) = if x == 0 && y == 0 && w == 0 && h == 0 {
            (0u16, 0u16, 0u16, 0u16)
        } else if w <= 0 || h <= 0 {
            pump_kernel_throttled();
            return PIZZA_OK;
        } else {
            let surf = runtime::display::surface();
            let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
            let Some((rx, ry, rw, rh)) = logical_rect_to_phys(orient, x, y, w, h) else {
                pump_kernel_throttled();
                return PIZZA_OK;
            };
            (rx as u16, ry as u16, rw as u16, rh as u16)
        };
        let rc = emit_and_dispatch(Event::Display(DisplayCommand::AppPresentRect {
            x: px,
            y: py,
            w: pw,
            h: ph,
        }));
        pump_kernel_throttled();
        rc
    })
}

pub(crate) extern "C" fn abi_gfx_draw_text_bg(
    x: i32,
    y: i32,
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    fg_rgb565: u16,
    bg_rgb565: u16,
) -> i32 {
    abi_i32(|| {
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        let fg = Color::from_rgb565(fg_rgb565);
        let bg = Color::from_rgb565(bg_rgb565);
        with_app_canvas(|c| c.draw_text(x, y, s, sc, fg, Some(bg)))
    })
}

pub(crate) extern "C" fn abi_gfx_measure_text(
    text_ptr: *const u8,
    text_len: usize,
    scale: i32,
    out_w: *mut i32,
    out_h: *mut i32,
) -> i32 {
    abi_i32(|| {
        let out_w_slot = match unsafe { opt_typed_mut_from_c(out_w) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let out_h_slot = match unsafe { opt_typed_mut_from_c(out_h) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        if text_len == 0 {
            if let Some(dst) = out_w_slot {
                *dst = 0;
            }
            if let Some(dst) = out_h_slot {
                *dst = 0;
            }
            return 0;
        }
        let Some(bytes) = (unsafe { slice_from_c(text_ptr, text_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return PIZZA_ERR_INVALID;
        };
        let sc = scale.clamp(1, 8);
        let step_x = 8 * sc;
        let line_h = 8 * sc;
        let line_step = 10 * sc;
        let mut cur_w: i32 = 0;
        let mut max_w: i32 = 0;
        let mut lines: i32 = 1;
        for ch in s.chars() {
            if ch == '\n' {
                if cur_w > max_w {
                    max_w = cur_w;
                }
                cur_w = 0;
                lines = lines.saturating_add(1);
            } else if ch != '\r' {
                cur_w = cur_w.saturating_add(step_x);
            }
        }
        if cur_w > max_w {
            max_w = cur_w;
        }
        let total_h = (lines - 1).saturating_mul(line_step).saturating_add(line_h);
        if let Some(dst) = out_w_slot {
            *dst = max_w;
        }
        if let Some(dst) = out_h_slot {
            *dst = total_h;
        }
        max_w
    })
}

pub(crate) extern "C" fn abi_gfx_blit_rgb565(
    dst_x: i32,
    dst_y: i32,
    w: i32,
    h: i32,
    src_ptr: *const u16,
    src_stride_px: u32,
) -> i32 {
    abi_i32(|| {
        if w <= 0 || h <= 0 {
            return if runtime::display::is_app_active() {
                PIZZA_OK
            } else {
                PIZZA_ERR_NO_PERM
            };
        }
        let stride = if src_stride_px == 0 {
            w as usize
        } else {
            src_stride_px as usize
        };
        if stride < w as usize {
            return PIZZA_ERR_INVALID;
        }
        let Some(total_px) = stride.checked_mul(h as usize) else {
            return PIZZA_ERR_INVALID;
        };
        if !runtime::display::is_app_active() {
            return PIZZA_ERR_NO_PERM;
        }
        // Validación estricta de rango y alineación (u16) ANTES de entregar puntero a PPA 2D-DMA CH1
        let Some(src) = (unsafe { typed_slice_from_c(src_ptr, total_px) }) else {
            return PIZZA_ERR_INVALID;
        };
        let surf = runtime::display::surface();
        if surf.ready == 0 || surf.fb_ptr.is_null() {
            return PIZZA_ERR_NOT_READY;
        }
        let orient = code_to_orient(surf.orientation).unwrap_or(Orientation::Portrait0);
        let fb_bytes = PANEL_W * PANEL_H * 2;
        let fb = unsafe { core::slice::from_raw_parts_mut(surf.fb_ptr as *mut u8, fb_bytes) };

        let (lw, lh) = match orient {
            Orientation::Landscape90 | Orientation::Landscape270 => (PANEL_H as i32, PANEL_W as i32),
            Orientation::Portrait0 | Orientation::Portrait180 => (PANEL_W as i32, PANEL_H as i32),
        };
        let x0 = dst_x.max(0).min(lw);
        let y0 = dst_y.max(0).min(lh);
        let x1 = dst_x.saturating_add(w).max(0).min(lw);
        let y1 = dst_y.saturating_add(h).max(0).min(lh);
        if x0 >= x1 || y0 >= y1 {
            return PIZZA_OK;
        }
        let sx0 = (x0 - dst_x) as usize;
        let sy0 = (y0 - dst_y) as usize;
        let copy_w = (x1 - x0) as usize;
        let copy_h = (y1 - y0) as usize;

        if copy_w.saturating_mul(copy_h).saturating_mul(2) >= 4096
            && (src_ptr as usize & 3) == 0
        {
            if let Some((px, py, _, _)) =
                logical_rect_to_phys(orient, x0, y0, copy_w as i32, copy_h as i32)
            {
                if runtime::display::ppa_blit_rect(
                    src, stride, sx0, sy0, copy_w, copy_h, fb, PANEL_W, PANEL_H, px, py, orient,
                ) {
                    return PIZZA_OK;
                }
            }
        }

        let mut canvas = Canvas::new(fb, PANEL_W, PANEL_H, orient);
        canvas.blit_rgb565(dst_x, dst_y, w, h, src, stride);
        PIZZA_OK
    })
}

