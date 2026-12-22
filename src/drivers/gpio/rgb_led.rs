use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

use crate::kernel::{Event, EventBus, EventMask, LedAction, LedColor, Slice};
use crate::platform::console;

/// Encapsula un pin active-low: `true` -> LOW (encendido), `false` -> HIGH (apagado).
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

    fn interests(&self) -> EventMask {
        EventMask::BOOT_COMPLETE.union(EventMask::LED)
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
