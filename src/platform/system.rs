use esp_hal::{clock::CpuClock, delay::Delay, peripherals::Peripherals, time::Instant};

pub struct System {
    pub peripherals: Peripherals,
}

impl System {
    pub fn init() -> Self {
        let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
        let peripherals = esp_hal::init(config);

        Self { peripherals }
    }
}

pub fn uptime_ms() -> u64 {
    Instant::now().duration_since_epoch().as_millis()
}

pub fn uptime_us() -> u64 {
    Instant::now().duration_since_epoch().as_micros()
}

/// Deshabilita interrupciones locales (`mstatus.MIE = 0`) sin tomar el lock multicore global.
/// Devuelve el valor previo de `mstatus` para restaurarlo con `local_irq_restore`.
#[inline]
pub fn local_irq_disable() -> u32 {
    let prev: u32;
    unsafe {
        core::arch::asm!("csrrci {}, mstatus, 8", out(reg) prev, options(nomem, nostack));
    }
    prev
}

/// Restaura `mstatus.MIE` si estaba habilitado antes de `local_irq_disable`.
#[inline]
pub fn local_irq_restore(prev_mstatus: u32) {
    if (prev_mstatus & 8) != 0 {
        unsafe {
            core::arch::asm!("csrsi mstatus, 8", options(nomem, nostack));
        }
    }
}

/// Habilita interrupciones locales en el hart actual (`mstatus.MIE = 1`).
#[inline]
pub fn local_irq_enable() {
    unsafe {
        core::arch::asm!("csrsi mstatus, 8", options(nomem, nostack));
    }
}

#[inline]
pub fn wait_for_interrupt() {
    unsafe {
        core::arch::asm!("wfi");
    }
}

pub fn reboot() -> ! {
    esp_hal::system::software_reset()
}

pub fn delay_ms(ms: u32) {
    Delay::new().delay_millis(ms);
}