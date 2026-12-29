use core::hint::black_box;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering, compiler_fence};

use esp_hal::{
    peripherals::PSRAM,
    psram::{Psram, PsramConfig},
};

use crate::platform::{console, system};

/// Mapa estático centralizado de los 32 MiB de PSRAM del reTerminal D1001.
/// Todas las particiones están verificadas en compilación: alineación a 64 B, sin solapamiento
/// y dentro de `TOTAL_BYTES`.
#[allow(dead_code)]
pub mod map {
    pub const TOTAL_BYTES: usize = 32 * 1024 * 1024;

    // 0..4 MiB: Doble framebuffer MIPI-DSI RGB565 (800x1280x2 = 2_048_000 B c/u)
    pub const FB_BYTES: usize = 800 * 1280 * 2;
    pub const FB0_OFFSET: usize = 0;
    pub const FB1_OFFSET: usize = 2 * 1024 * 1024;
    // 4..8 MiB: Arena exclusiva para binarios nativos RISC-V cargados desde /bin
    // - 4..6 MiB (2 MiB): imagen ejecutable (.text/.rodata/.data/.bss)
    // - 6..8 MiB (2 MiB): heap/arena dinámica de la app (reseteable al salir)
    pub const APP_REGION_OFFSET: usize = 4 * 1024 * 1024;
    pub const APP_REGION_MAX: usize = 4 * 1024 * 1024;
    pub const APP_CODE_OFFSET: usize = APP_REGION_OFFSET;
    pub const APP_CODE_MAX: usize = 2 * 1024 * 1024;
    pub const APP_HEAP_OFFSET: usize = APP_REGION_OFFSET + APP_CODE_MAX;
    pub const APP_HEAP_MAX: usize = 2 * 1024 * 1024;

    // 8..16 MiB: Staging de descargas HTTP/TCP (`net/tcp_http.rs`)
    pub const NET_DL_OFFSET: usize = 8 * 1024 * 1024;
    pub const NET_DL_MAX: usize = 8 * 1024 * 1024;

    // 16..24 MiB: Archivo crudo de media (imagen/audio) o sub-particiones temporales de video
    pub const MEDIA_RAW_OFFSET: usize = 16 * 1024 * 1024;
    pub const MEDIA_RAW_MAX: usize = 8 * 1024 * 1024;

    // Sub-particiones dentro de MEDIA_RAW durante reproducción de video:
    // - 16..18 MiB: frame MJPEG actual
    // - 18..20 MiB: staging de chunks PCM hacia Audio
    // - 20..21 MiB: anillo PCM de Audio
    pub const VIDEO_FRAME_BUF_OFFSET: usize = MEDIA_RAW_OFFSET;
    pub const VIDEO_FRAME_BUF_MAX: usize = 2 * 1024 * 1024;
    pub const VIDEO_PCM_STAGE_OFFSET: usize = MEDIA_RAW_OFFSET + 2 * 1024 * 1024;
    pub const VIDEO_PCM_STAGE_MAX: usize = 2 * 1024 * 1024;
    pub const VIDEO_PCM_RING_OFFSET: usize = MEDIA_RAW_OFFSET + 4 * 1024 * 1024;
    pub const VIDEO_PCM_RING_CAP: usize = 1024 * 1024;

    // 24..32 MiB: Superficie decodificada para Display (2 slots de 4 MiB en video)
    // Mientras corre una app `/bin` (sin video activo):
    // - 24..26 MiB: shadow framebuffer estable (`APP_SHADOW_FB_OFFSET`, mapeado en `pmp11`)
    // - 26..28 MiB: bounce buffer DMA exclusivo del kernel (`APP_DMA_BOUNCE_OFFSET`, fuera de PMP U-mode)
    pub const MEDIA_RGB_OFFSET: usize = 24 * 1024 * 1024;
    pub const MEDIA_RGB_MAX: usize = 8 * 1024 * 1024;
    pub const MEDIA_RGB_SLOT_BYTES: usize = 4 * 1024 * 1024;
    pub const APP_SHADOW_FB_OFFSET: usize = MEDIA_RGB_OFFSET;
    pub const APP_DMA_BOUNCE_OFFSET: usize = MEDIA_RGB_OFFSET + 2 * 1024 * 1024;
    pub const APP_DMA_BOUNCE_MAX: usize = 2 * 1024 * 1024;

    // Invariantes verificadas en tiempo de compilación (C1-03)
    const _: () = {
        assert!(FB0_OFFSET % 64 == 0);
        assert!(FB1_OFFSET % 64 == 0);
        assert!(NET_DL_OFFSET % 64 == 0);
        assert!(MEDIA_RAW_OFFSET % 64 == 0);
        assert!(VIDEO_FRAME_BUF_OFFSET % 64 == 0);
        assert!(VIDEO_PCM_STAGE_OFFSET % 64 == 0);
        assert!(VIDEO_PCM_RING_OFFSET % 64 == 0);
        assert!(MEDIA_RGB_OFFSET % 64 == 0);
        assert!(MEDIA_RGB_SLOT_BYTES % 64 == 0);

        assert!(FB0_OFFSET + FB_BYTES <= FB1_OFFSET);
        assert!(APP_REGION_OFFSET % 64 == 0);
        assert!(APP_CODE_OFFSET % 64 == 0);
        assert!(APP_HEAP_OFFSET % 64 == 0);
        assert!(FB1_OFFSET + FB_BYTES <= APP_REGION_OFFSET);
        assert!(APP_CODE_OFFSET + APP_CODE_MAX <= APP_HEAP_OFFSET);
        assert!(APP_HEAP_OFFSET + APP_HEAP_MAX <= APP_REGION_OFFSET + APP_REGION_MAX);
        assert!(APP_REGION_OFFSET + APP_REGION_MAX <= NET_DL_OFFSET);
        assert!(NET_DL_OFFSET + NET_DL_MAX <= MEDIA_RAW_OFFSET);
        assert!(VIDEO_FRAME_BUF_OFFSET + VIDEO_FRAME_BUF_MAX <= VIDEO_PCM_STAGE_OFFSET);
        assert!(VIDEO_PCM_STAGE_OFFSET + VIDEO_PCM_STAGE_MAX <= VIDEO_PCM_RING_OFFSET);
        assert!(VIDEO_PCM_RING_OFFSET + VIDEO_PCM_RING_CAP <= MEDIA_RAW_OFFSET + MEDIA_RAW_MAX);
        assert!(MEDIA_RAW_OFFSET + MEDIA_RAW_MAX <= MEDIA_RGB_OFFSET);
        assert!(MEDIA_RGB_SLOT_BYTES * 2 <= MEDIA_RGB_MAX);
        assert!(APP_SHADOW_FB_OFFSET % 64 == 0);
        assert!(APP_SHADOW_FB_OFFSET + FB_BYTES <= MEDIA_RGB_OFFSET + MEDIA_RGB_MAX);
        assert!(APP_DMA_BOUNCE_OFFSET % 64 == 0);
        assert!(APP_SHADOW_FB_OFFSET + 2 * 1024 * 1024 <= APP_DMA_BOUNCE_OFFSET);
        assert!(APP_DMA_BOUNCE_MAX >= FB_BYTES);
        assert!(APP_DMA_BOUNCE_OFFSET + APP_DMA_BOUNCE_MAX <= MEDIA_RGB_OFFSET + MEDIA_RGB_MAX);
        assert!(MEDIA_RGB_OFFSET + MEDIA_RGB_MAX <= TOTAL_BYTES);
    };
}

static PSRAM_BASE: AtomicUsize = AtomicUsize::new(0);
static PSRAM_SIZE: AtomicUsize = AtomicUsize::new(0);
static UNALIGNED_WARNED: AtomicBool = AtomicBool::new(false);

/// Dirección física/virtual base de la PSRAM (0 si no inicializada).
#[allow(dead_code)]
pub fn base() -> usize {
    PSRAM_BASE.load(Ordering::Acquire)
}

pub unsafe fn slice_at(offset: usize, len: usize) -> Option<&'static mut [u8]> {
    let base = PSRAM_BASE.load(Ordering::Acquire);
    let size = PSRAM_SIZE.load(Ordering::Acquire);
    if base == 0 {
        return None;
    }
    if offset % 64 != 0 {
        if !UNALIGNED_WARNED.swap(true, Ordering::Relaxed) {
            console::warn!(
                "psram",
                "slice_at rechazado: offset 0x{:X} no alineado a 64 B (len={}, aviso unico)",
                offset,
                len,
            );
        }
        return None;
    }
    if offset.checked_add(len)? > size {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut((base + offset) as *mut u8, len) })
}

pub struct PsramController {
    _psram: Psram,
    base: *mut u8,
    size: usize,
}

impl PsramController {
    pub fn new(peri: PSRAM<'static>) -> Self {
        let psram = Psram::new(peri, PsramConfig::default());
        let (base, size) = psram.raw_parts();
        PSRAM_BASE.store(base as usize, Ordering::Release);
        PSRAM_SIZE.store(size, Ordering::Release);
        Self {
            _psram: psram,
            base,
            size,
        }
    }

    pub fn report(&self) {
        let l2_conf = unsafe { (0x3FF1_0278 as *const u32).read_volatile() };
        let sp_probe = 0u32;
        console::info!(
            "psram",
            "L2_CACHE_CACHESIZE_CONF = 0x{:04X} | SP aprox = 0x{:08X}",
            l2_conf,
            (&raw const sp_probe) as usize
        );
    }

    pub fn run_test(&mut self) {
        if self.base.is_null() || self.size == 0 {
            console::error!("psram", "PSRAM no inicializada (size = 0)");
            return;
        }

        let total_words = self.size / 4;
        let words =
            unsafe { core::slice::from_raw_parts_mut(self.base as *mut u32, total_words) };

        // 1) Barrido por todas las páginas MMU de 64 KiB a lo largo de los 32 MiB
        const PAGE_WORDS: usize = (64 * 1024) / 4;
        let mut page_errors: u32 = 0;

        let mut idx = 0;
        while idx < total_words {
            words[idx] = 0xA55A_0000u32 ^ (idx as u32);
            idx += PAGE_WORDS;
        }

        idx = 0;
        while idx < total_words {
            let expected = 0xA55A_0000u32 ^ (idx as u32);
            if words[idx] != expected {
                page_errors += 1;
            }
            idx += PAGE_WORDS;
        }

        const FB_WORDS: usize = map::FB_BYTES / 4;

        if total_words < FB_WORDS {
            console::warn!("psram", "PSRAM menor a 2 MB, omitiendo prueba de framebuffer");
            return;
        }

        let t0 = system::uptime_ms();
        compiler_fence(Ordering::SeqCst);
        for (i, slot) in words[..FB_WORDS].iter_mut().enumerate() {
            *slot = black_box((i as u32).wrapping_mul(0x0101_0101));
        }
        compiler_fence(Ordering::SeqCst);
        let t_write = system::uptime_ms().saturating_sub(t0);

        let t1 = system::uptime_ms();
        compiler_fence(Ordering::SeqCst);
        let mut fb_errors: u32 = 0;
        for (i, &val) in words[..FB_WORDS].iter().enumerate() {
            if black_box(val) != (i as u32).wrapping_mul(0x0101_0101) {
                fb_errors += 1;
            }
        }
        compiler_fence(Ordering::SeqCst);
        let t_read = system::uptime_ms().saturating_sub(t1);

        console::info!(
            "psram",
            "Test MMU (64 KiB/pag): {} err | Framebuffer 1280x800 (2 MB): write={} ms, read={} ms, err={}",
            page_errors,
            t_write,
            t_read,
            fb_errors
        );
    }
}

/// Arena dedicada en PSRAM (`4..8 MiB`) para binarios ejecutados desde `/bin`.
/// Permite asignar memoria dinámica alineada a la app activa y resetearla en O(1) al salir.
#[allow(dead_code)]
pub mod app_arena {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::{base, map};

    static HEAP_CURSOR: AtomicUsize = AtomicUsize::new(0);

    /// Dirección base en PSRAM donde se carga la imagen del binario (`4..6 MiB`).
    #[inline]
    pub fn code_base() -> usize {
        let b = base();
        if b == 0 { 0 } else { b + map::APP_CODE_OFFSET }
    }

    /// Dirección base en PSRAM del heap de la app (`6..8 MiB`).
    #[inline]
    pub fn heap_base() -> usize {
        let b = base();
        if b == 0 { 0 } else { b + map::APP_HEAP_OFFSET }
    }

    /// Reinicia el cursor del heap de la app a 0 (llamar al iniciar o finalizar un binario).
    #[inline]
    pub fn reset() {
        HEAP_CURSOR.store(0, Ordering::Release);
    }

    /// Reserva `size` bytes con alineación `align` (potencia de 2, mínimo 8 B).
    /// Devuelve puntero nulo si PSRAM no está lista o se agotó la arena de 2 MiB.
    pub fn alloc(size: usize, align: usize) -> *mut u8 {
        let hbase = heap_base();
        if hbase == 0 || size == 0 {
            return core::ptr::null_mut();
        }
        let a = if align <= 8 {
            8
        } else if align.is_power_of_two() {
            align
        } else {
            return core::ptr::null_mut();
        };
        let mask = a - 1;
        loop {
            let cur = HEAP_CURSOR.load(Ordering::Acquire);
            let aligned = match cur.checked_add(mask) {
                Some(v) => v & !mask,
                None => return core::ptr::null_mut(),
            };
            let next = match aligned.checked_add(size) {
                Some(v) if v <= map::APP_HEAP_MAX => v,
                _ => return core::ptr::null_mut(),
            };
            if HEAP_CURSOR
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return (hbase + aligned) as *mut u8;
            }
        }
    }

    #[inline]
    pub fn used() -> usize {
        HEAP_CURSOR.load(Ordering::Acquire)
    }

    #[inline]
    pub fn free() -> usize {
        map::APP_HEAP_MAX.saturating_sub(used())
    }
}
