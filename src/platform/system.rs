use esp_hal::{clock::CpuClock, delay::Delay, peripherals::Peripherals, time::Instant};

pub struct System {
    pub peripherals: Peripherals,
    #[allow(dead_code)]
    delay: Delay,
}

impl System {
    pub fn init() -> Self {
        let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
        let peripherals = esp_hal::init(config);
        let delay = Delay::new();

        Self { peripherals, delay }
    }

    #[allow(dead_code)]
    pub fn sleep_ms(&self, ms: u32) {
        self.delay.delay_millis(ms);
    }
}

pub fn uptime_ms() -> u64 {
    Instant::now().duration_since_epoch().as_millis()
}

pub fn uptime_us() -> u64 {
    Instant::now().duration_since_epoch().as_micros()
}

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