use esp_hal::{
    delay::Delay,
    peripherals::Peripherals,
    time::Instant,
};

/// Representa el hardware base inicializado del ESP32-P4.
pub struct System {
    #[allow(dead_code)]
    pub peripherals: Peripherals,
    delay: Delay,
}

impl System {
    /// Inicializa relojes y hardware base. Debe llamarse una sola vez al arrancar.
    pub fn init() -> Self {
        let peripherals = esp_hal::init(esp_hal::Config::default());
        let delay = Delay::new();

        Self { peripherals, delay }
    }

    /// Pausa bloqueante en milisegundos.
    pub fn sleep_ms(&self, ms: u32) {
        self.delay.delay_millis(ms);
    }
}

/// Milisegundos transcurridos desde el encendido del chip (SYSTIMER).
pub fn uptime_ms() -> u64 {
    Instant::now().duration_since_epoch().as_millis()
}