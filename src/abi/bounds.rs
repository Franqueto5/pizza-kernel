//! Validación pura de fronteras de memoria ABI/DMA y rutas protegidas de `/bin`.
//!
//! Este módulo no depende de `esp_hal` ni de registros de hardware para poder compilarse
//! y verificarse directamente en `tests/host-tests` (`x86_64`) con la misma lógica exacta
//! que protege los syscalls y buffers DMA en ESP32-P4.

/// Mapa de rangos de memoria válidos para la app `/bin` en ejecución (validación estricta ABI
/// y base directa de las regiones PMP en U-mode).
#[derive(Clone, Copy, Debug)]
pub struct AppMemMap {
    pub active: bool,
    pub load_min: usize,
    pub load_max: usize,
    pub exec_min: usize,
    pub exec_max: usize,
    pub rw_min: usize,
    pub rw_max: usize,
    pub stack_guard_end: usize,
    pub stack_usable_top: usize,
    pub stack_end: usize,
}

impl AppMemMap {
    pub const fn empty() -> Self {
        Self {
            active: false,
            load_min: 0,
            load_max: 0,
            exec_min: 0,
            exec_max: 0,
            rw_min: 0,
            rw_max: 0,
            stack_guard_end: 0,
            stack_usable_top: 0,
            stack_end: 0,
        }
    }
}

#[inline]
pub fn range_inside(start: usize, end: usize, r_start: usize, r_end: usize) -> bool {
    r_start < r_end && start >= r_start && end <= r_end
}

/// Comprueba si dos intervalos de bytes `[a_start .. a_start + a_len)` y
/// `[b_start .. b_start + b_len)` se solapan. En caso de overflow aritmético
/// responde `true` de forma conservadora.
#[inline]
pub fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

/// Valida geometría de `blit_rgb565` devolviendo `(stride_px, total_px)` sin overflow.
#[inline]
pub fn check_blit_bounds(w: i32, h: i32, src_stride_px: u32) -> Option<(usize, usize)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let w_u = w as usize;
    let h_u = h as usize;
    let stride = if src_stride_px == 0 {
        w_u
    } else {
        src_stride_px as usize
    };
    if stride < w_u {
        return None;
    }
    let total_px = stride.checked_mul(h_u)?;
    // Garantizar que el tamaño en bytes RGB565 (2 B/px) no desborde el espacio ILP32 (`i32::MAX`)
    let total_bytes = total_px.checked_mul(2)?;
    if total_bytes > (i32::MAX as usize) {
        return None;
    }
    Some((stride, total_px))
}

/// Valida que `[addr .. addr + len)` esté alineado a `align`, no desborde aritmética y pertenezca
/// íntegramente a una región legítima de la app (`APP_STACK`, `APP_CODE`, `APP_HEAP` asignado o
/// `APP_SHADOW_FB` si adquirió pantalla).
///
/// Jamás habilita L2MEM del kernel, Flash, `FB0`/`FB1`, `APP_DMA_BOUNCE` ni periféricos MMIO.
#[allow(clippy::too_many_arguments)]
pub fn validate_app_range_with(
    m: &AppMemMap,
    heap_base: usize,
    heap_used: usize,
    shadow_fb: Option<(usize, usize)>,
    addr: usize,
    len: usize,
    align: usize,
    writable: bool,
) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || len > (isize::MAX as usize) {
        return false;
    }
    if align > 1 && (addr & (align - 1)) != 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };

    if !m.active {
        return false;
    }

    // 1) Stack aislado de la app (lectura incluye argv; escritura excluye argv y zona roja)
    let stack_top = if writable {
        m.stack_usable_top
    } else {
        m.stack_end
    };
    if range_inside(addr, end, m.stack_guard_end, stack_top) {
        return true;
    }

    // 2) Imagen ELF cargada en APP_CODE (W^X respetado cuando el ELF separa RX y RW)
    if writable {
        if range_inside(addr, end, m.rw_min, m.rw_max) {
            return true;
        }
    } else if range_inside(addr, end, m.load_min, m.load_max) {
        return true;
    }

    // 3) Arena heap asignada de la app en PSRAM (`6..8 MiB`)
    if heap_base != 0 && heap_used > 0 {
        if let Some(heap_end) = heap_base.checked_add(heap_used) {
            if range_inside(addr, end, heap_base, heap_end) {
                return true;
            }
        }
    }

    // 4) Shadow framebuffer RGB565 (`APP_SHADOW_FB_OFFSET`), solo si la app adquirió pantalla
    if let Some((fb_start, fb_end)) = shadow_fb {
        if range_inside(addr, end, fb_start, fb_end) {
            return true;
        }
    }

    false
}

/// Bloquea por política de seguridad escrituras/borrados/renombrados desde apps `/bin`
/// sobre `/bin/*` y `/cfg/init.rc` (los comandos del shell del kernel siguen sin restricción).
pub fn is_protected_app_fs_write_path(path: &str) -> bool {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let mut segs = trimmed.split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return true;
    };
    if first.eq_ignore_ascii_case("bin") {
        return true;
    }
    let second = segs.next();
    let third = segs.next();
    if first.eq_ignore_ascii_case("cfg")
        && second.is_some_and(|s| s.eq_ignore_ascii_case("init.rc"))
        && third.is_none()
    {
        return true;
    }
    for seg in trimmed.split('/') {
        if seg == ".." || seg.eq_ignore_ascii_case("~PIZZADL.PRT") {
            return true;
        }
    }
    false
}
