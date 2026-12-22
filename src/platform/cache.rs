/// Helpers centralizados de mantenimiento de caché L1 DCache / L2 Cache para ESP32-P4 v1.3.
///
/// Encapsula la errata de doble pasada del silicio eco2 y garantiza alineación a línea de caché
/// (64 bytes) en todas las llamadas DMA (`display`, `hw_jpeg`, `hw_ppa`, `i2s0`, `sdhost`).

use core::sync::atomic::{Ordering, fence};

/// Línea de caché del ESP32-P4 (64 bytes).
pub const CACHE_LINE: usize = 64;

/// L1 ICache Core 0 + Core 1 (para sincronizar código cargado en PSRAM).
#[allow(dead_code)]
pub const CACHE_MAP_ICACHE: u32 = (1 << 0) | (1 << 1);

/// L1 DCache + L2 Cache (mapa estándar para buffers DMA).
pub const CACHE_MAP_DATA: u32 = (1 << 4) | (1 << 5);

/// L1 + L2 completo (usado por `display` / VDMA LLI).
pub const CACHE_MAP_ALL_DATA: u32 = 0x33;

unsafe extern "C" {
    fn Cache_WriteBack_Addr(map: u32, addr: u32, size: u32) -> i32;
    fn Cache_Invalidate_Addr(map: u32, addr: u32, size: u32) -> i32;
}

#[inline]
const fn align_range(addr: usize, len: usize) -> (u32, u32) {
    let start = addr & !(CACHE_LINE - 1);
    let end = (addr.saturating_add(len).saturating_add(CACHE_LINE - 1)) & !(CACHE_LINE - 1);
    (start as u32, end.saturating_sub(start) as u32)
}

/// Vacía caché hacia memoria física (doble pasada por errata P4 v1.3) con alineación automática a 64 B.
#[inline]
#[allow(dead_code)]
pub unsafe fn writeback(addr: usize, len: usize) {
    unsafe { writeback_map(CACHE_MAP_DATA, addr, len, true) };
}

/// Invalida caché tras escritura DMA (doble pasada por errata P4 v1.3) con alineación automática a 64 B.
#[inline]
#[allow(dead_code)]
pub unsafe fn invalidate(addr: usize, len: usize) {
    unsafe { invalidate_map(CACHE_MAP_DATA, addr, len, true) };
}

/// Variante explícita con `map` y control de doble pasada (p. ej. `display::commit_clean`).
#[inline]
#[allow(dead_code)]
pub unsafe fn writeback_map(map: u32, addr: usize, len: usize, double: bool) {
    if len == 0 {
        return;
    }
    let (start, size) = align_range(addr, len);
    unsafe {
        Cache_WriteBack_Addr(map, start, size);
        if double {
            Cache_WriteBack_Addr(map, start, size);
        }
    }
    fence(Ordering::SeqCst);
}

/// Variante explícita de invalidación con `map` y control de doble pasada.
#[inline]
#[allow(dead_code)]
pub unsafe fn invalidate_map(map: u32, addr: usize, len: usize, double: bool) {
    if len == 0 {
        return;
    }
    let (start, size) = align_range(addr, len);
    unsafe {
        Cache_Invalidate_Addr(map, start, size);
        if double {
            Cache_Invalidate_Addr(map, start, size);
        }
    }
    fence(Ordering::SeqCst);
}

/// Sincroniza código máquina recién escrito en PSRAM antes de ejecutarlo en RISC-V:
/// 1) Writeback L1 DCache + L2 Cache hacia PSRAM (doble pasada por errata eco2).
/// 2) Invalida L1 ICache en Core 0 y Core 1 para descartar instrucciones viejas.
/// 3) Barrera de memoria + `fence.i` (opcode RV32 fijo `0x0000100F`).
#[inline]
#[allow(dead_code)]
pub unsafe fn sync_icache_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    unsafe {
        writeback_map(CACHE_MAP_DATA, addr, len, true);
        invalidate_map(CACHE_MAP_ICACHE, addr, len, true);
        core::arch::asm!(
            "fence rw, rw",
            ".word 0x0000100f",
            options(nostack, preserves_flags)
        );
    }
}
