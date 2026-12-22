/// Helpers compartidos de acceso MMIO volátil y espera corta en microsegundos.

use crate::platform::system;

#[inline]
#[allow(dead_code)]
pub unsafe fn read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
#[allow(dead_code)]
pub unsafe fn write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

#[inline]
#[allow(dead_code)]
pub unsafe fn rmw(addr: usize, mask: u32, val: u32) {
    let cur = unsafe { read(addr) };
    unsafe { write(addr, (cur & !mask) | (val & mask)) };
}

/// Espera activa corta en microsegundos (para secuencias de reset/clocks de periféricos).
#[inline]
#[allow(dead_code)]
pub fn delay_us(us: u64) {
    let t0 = system::uptime_us();
    while system::uptime_us().saturating_sub(t0) < us {
        core::hint::spin_loop();
    }
}
