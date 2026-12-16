use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::Mutex;
use esp_hal::{
    gpio::{
        Event as GpioEvent, Input, InputConfig, InputPin, Io, Level, Output, OutputConfig,
        OutputPin, Pull,
    },
    handler,
    peripherals::IO_MUX,
};

use crate::kernel::{Event, EventBus, LedAction, LedColor, Slice};
use crate::slices::{console, system};

struct ActiveLowPin(Output<'static>);

impl ActiveLowPin {
    fn new(pin: impl OutputPin + 'static) -> Self {
        Self(Output::new(pin, Level::High, OutputConfig::default()))
    }

    fn set(&mut self, on: bool) {
        if on {
            self.0.set_low();
        } else {
            self.0.set_high();
        }
    }
}

pub struct RgbLed {
    r: ActiveLowPin,
    g: ActiveLowPin,
    b: ActiveLowPin,
    current: LedColor,
    last_on: LedColor,
}

impl RgbLed {
    pub fn new(
        red: impl OutputPin + 'static,
        green: impl OutputPin + 'static,
        blue: impl OutputPin + 'static,
    ) -> Self {
        Self {
            r: ActiveLowPin::new(red),
            g: ActiveLowPin::new(green),
            b: ActiveLowPin::new(blue),
            current: LedColor::Off,
            last_on: LedColor::Red,
        }
    }

    fn apply(&mut self, color: LedColor) {
        let (r, g, b) = color.rgb();
        self.r.set(r);
        self.g.set(g);
        self.b.set(b);
        self.current = color;
        if color != LedColor::Off {
            self.last_on = color;
        }
    }
}

impl Slice for RgbLed {
    fn name(&self) -> &'static str {
        "gpio"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete => {
                console::info!(
                    "gpio",
                    "Driver RGB LED activo (active-low, estado inicial: {})",
                    self.current.as_str()
                );
            }
            &Event::Led(action) => {
                match action {
                    LedAction::Set(color) => self.apply(color),
                    LedAction::Toggle => {
                        let next = if self.current == LedColor::Off {
                            self.last_on
                        } else {
                            LedColor::Off
                        };
                        self.apply(next);
                    }
                    LedAction::Status => {}
                }
                console::info!("gpio", "LED -> {}", self.current.as_str());
            }
            _ => {}
        }
    }
}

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