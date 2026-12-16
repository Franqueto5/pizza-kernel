use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::Mutex;
use esp_hal::{
    gpio::{Event as GpioEvent, Input, InputConfig, InputPin, Io, Pull},
    handler,
    peripherals::IO_MUX,
};

use crate::kernel::{Event, EventBus, Slice};
use crate::platform::{console, system};

const BUTTON_DEBOUNCE_MS: u32 = 200;

static POWER_BUTTON: Mutex<RefCell<Option<Input<'static>>>> =
    Mutex::new(RefCell::new(None));

static POWER_BTN_PENDING: AtomicBool = AtomicBool::new(false);
static LAST_PRESS_MS: AtomicU32 =
    AtomicU32::new(0u32.wrapping_sub(BUTTON_DEBOUNCE_MS));

/// Configura `GPIO3` (PWR_BUTTON) como entrada con interrupción por flanco ascendente.
pub fn init_power_button(io_mux: IO_MUX<'static>, pin: impl InputPin + 'static) {
    let mut io = Io::new(io_mux);
    io.set_interrupt_handler(on_gpio_irq);

    // R116 ya hace pull-up externo a 3.3V y Q3 invierte el botón:
    // reposo = LOW, presionado = HIGH (RisingEdge).
    let mut button = Input::new(pin, InputConfig::default().with_pull(Pull::None));
    let initial = if button.is_high() { "HIGH" } else { "LOW" };
    console::info!("gpio", "Boton POWER activo (nivel inicial: {})", initial);

    critical_section::with(|cs| {
        button.clear_interrupt();
        button.listen(GpioEvent::RisingEdge);
        POWER_BUTTON.borrow_ref_mut(cs).replace(button);
    });
}

/// Devuelve `true` una vez por pulsación válida (con debounce de 200 ms).
pub fn take_power_button() -> bool {
    if !POWER_BTN_PENDING.swap(false, Ordering::Acquire) {
        return false;
    }

    let now = system::uptime_ms() as u32;
    let last = LAST_PRESS_MS.load(Ordering::Relaxed);
    if now.wrapping_sub(last) < BUTTON_DEBOUNCE_MS {
        return false;
    }

    LAST_PRESS_MS.store(now, Ordering::Relaxed);
    true
}

#[handler]
fn on_gpio_irq() {
    critical_section::with(|cs| {
        if let Some(button) = POWER_BUTTON.borrow_ref_mut(cs).as_mut() {
            if button.is_interrupt_set() {
                button.clear_interrupt();
                POWER_BTN_PENDING.store(true, Ordering::Release);
            }
        }
    });
}

pub struct PowerButton {
    presses: u32,
}

impl PowerButton {
    pub fn new() -> Self {
        Self { presses: 0 }
    }
}

impl Slice for PowerButton {
    fn name(&self) -> &'static str {
        "button"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        if matches!(event, Event::PowerButtonPressed) {
            self.presses += 1;
            console::info!("button", "Boton POWER presionado (#{})", self.presses);
        }
    }
}
