use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use critical_section::Mutex;
use esp_hal::{
    gpio::{Event as GpioEvent, Input, InputConfig, InputPin, Io, Pull},
    handler,
    peripherals::{GPIO, IO_MUX},
};

use crate::platform::{console, dma_irq, system};

const BUTTON_DEBOUNCE_MS: u32 = 200;
const SDIO_D1_PIN: usize = 8; // ESP32-C6 SDIO Slot 1 DAT1 (interrupción in-band activa en bajo)
const SDIO_D1_BIT: u32 = 1u32 << SDIO_D1_PIN;

static POWER_BUTTON: Mutex<RefCell<Option<Input<'static>>>> = Mutex::new(RefCell::new(None));
static TOUCH_INT: Mutex<RefCell<Option<Input<'static>>>> = Mutex::new(RefCell::new(None));

static POWER_BTN_PENDING: AtomicBool = AtomicBool::new(false);
static LAST_PRESS_MS: AtomicU32 = AtomicU32::new(0u32.wrapping_sub(BUTTON_DEBOUNCE_MS));

static TOUCH_IRQ_ENABLED: AtomicBool = AtomicBool::new(false);
static TOUCH_PENDING: AtomicBool = AtomicBool::new(false);

static SDIO_GPIO_INT_ENA: AtomicU8 = AtomicU8::new(1);
static SDIO_IRQ_ARMED: AtomicBool = AtomicBool::new(false);

/// Inicializa el despachador compartido de interrupciones GPIO (`IO_MUX`):
/// - `GPIO3` (`PWR_BUTTON`): flanco ascendente (reposo LOW, presionado HIGH).
/// - `GPIO16` (`INT_TP`, GSL3670): cualquier flanco, habilitado por software al iniciar touch.
/// - `GPIO8` (`SDIO DAT1`, ESP32-C6): nivel bajo cuando `enable_sdio_d1_irq()` está armado.
pub fn init(
    io_mux: IO_MUX<'static>,
    power_pin: impl InputPin + 'static,
    touch_pin: impl InputPin + 'static,
) {
    let mut io = Io::new(io_mux);
    io.set_interrupt_handler(on_gpio_irq);

    // R116 ya hace pull-up externo a 3.3V y Q3 invierte el botón:
    // reposo = LOW, presionado = HIGH (RisingEdge).
    let mut button = Input::new(power_pin, InputConfig::default().with_pull(Pull::None));
    let btn_lvl = if button.is_high() { "HIGH" } else { "LOW" };

    // GSL3670 INT_TP (GPIO16) con pull-up interno.
    let mut touch = Input::new(touch_pin, InputConfig::default().with_pull(Pull::Up));
    let tp_lvl = if touch.is_high() { "HIGH" } else { "LOW" };

    critical_section::with(|cs| {
        button.clear_interrupt();
        button.listen(GpioEvent::RisingEdge);
        // Capturar la máscara exacta de int_ena que esp-hal configura para Core 0
        let ena = GPIO::regs().pin(3).read().int_ena().bits();
        if ena != 0 {
            SDIO_GPIO_INT_ENA.store(ena, Ordering::Release);
        }
        POWER_BUTTON.borrow_ref_mut(cs).replace(button);

        touch.clear_interrupt();
        touch.listen(GpioEvent::AnyEdge);
        TOUCH_INT.borrow_ref_mut(cs).replace(touch);
    });

    console::info!(
        "gpio",
        "IRQ GPIO compartida activa: POWER={} | INT_TP={}",
        btn_lvl,
        tp_lvl
    );
}

/// Habilita o enmascara la entrega de `TouchIrq` al bucle del kernel.
pub fn set_touch_irq_enabled(enabled: bool) {
    TOUCH_IRQ_ENABLED.store(enabled, Ordering::Release);
    if !enabled {
        TOUCH_PENDING.store(false, Ordering::Release);
    }
}

/// Arma la interrupción por nivel bajo en `GPIO8` (`SDIO DAT1` del ESP32-C6) sin alterar `IO_MUX`.
pub fn enable_sdio_d1_irq() {
    SDIO_IRQ_ARMED.store(true, Ordering::Release);
    let ena = SDIO_GPIO_INT_ENA.load(Ordering::Acquire);
    let gpio = GPIO::regs();
    gpio.status_w1tc().write(|w| unsafe { w.bits(SDIO_D1_BIT) });
    gpio.pin(SDIO_D1_PIN).modify(|_, w| unsafe {
        w.int_type().bits(4); // Nivel bajo (DAT1 activo en bajo)
        w.int_ena().bits(ena)
    });
}

/// Deshabilita y limpia la interrupción de `GPIO8` (`SDIO DAT1`).
pub fn disable_sdio_d1_irq() {
    SDIO_IRQ_ARMED.store(false, Ordering::Release);
    let gpio = GPIO::regs();
    gpio.pin(SDIO_D1_PIN).modify(|_, w| unsafe {
        w.int_ena().bits(0);
        w.int_type().bits(0)
    });
    gpio.status_w1tc().write(|w| unsafe { w.bits(SDIO_D1_BIT) });
    dma_irq::clear_sdio_irq();
}

/// Pausa `GPIO8` durante una transacción SDIO Slot 1 para ignorar transiciones de datos en DAT1.
#[inline]
pub fn pause_sdio_d1_irq() {
    if SDIO_IRQ_ARMED.load(Ordering::Acquire) {
        let gpio = GPIO::regs();
        gpio.pin(SDIO_D1_PIN).modify(|_, w| unsafe {
            w.int_ena().bits(0);
            w.int_type().bits(0)
        });
        gpio.status_w1tc().write(|w| unsafe { w.bits(SDIO_D1_BIT) });
    }
}

/// Reanuda `GPIO8` al terminar una transacción SDIO Slot 1 si sigue armado.
#[inline]
pub fn resume_sdio_d1_irq() {
    if SDIO_IRQ_ARMED.load(Ordering::Acquire) {
        let ena = SDIO_GPIO_INT_ENA.load(Ordering::Acquire);
        let gpio = GPIO::regs();
        gpio.status_w1tc().write(|w| unsafe { w.bits(SDIO_D1_BIT) });
        gpio.pin(SDIO_D1_PIN).modify(|_, w| unsafe {
            w.int_type().bits(4);
            w.int_ena().bits(ena)
        });
    }
}

/// Lee el nivel lógico actual de `INT_TP` (útil para diagnósticos de `touch read`).
pub fn touch_int_is_high() -> bool {
    critical_section::with(|cs| {
        TOUCH_INT
            .borrow_ref(cs)
            .as_ref()
            .map(|p| p.is_high())
            .unwrap_or(true)
    })
}

/// Lee en tiempo real el nivel físico del botón POWER (`GPIO3`, HIGH = presionado).
/// Seguro para invocar desde ISRs (1 lectura MMIO sin locks).
#[inline]
pub fn is_power_button_held() -> bool {
    ((GPIO::regs().in_().read().bits() >> 3) & 1) != 0
}

/// Indica si hay alguna interrupción GPIO pendiente para evitar entrar en `wfi()`.
#[inline]
pub fn has_pending() -> bool {
    POWER_BTN_PENDING.load(Ordering::Acquire) || TOUCH_PENDING.load(Ordering::Acquire)
}

/// Devuelve `true` una vez por pulsación válida del botón POWER (con debounce de 200 ms).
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

/// Consume el flag de interrupción pendiente de `INT_TP`.
#[inline]
pub fn take_touch_irq() -> bool {
    TOUCH_PENDING.swap(false, Ordering::Acquire)
}

#[handler]
fn on_gpio_irq() {
    let gpio = GPIO::regs();
    if (gpio.status().read().bits() & SDIO_D1_BIT) != 0 {
        gpio.pin(SDIO_D1_PIN).modify(|_, w| unsafe {
            w.int_ena().bits(0);
            w.int_type().bits(0)
        });
        gpio.status_w1tc().write(|w| unsafe { w.bits(SDIO_D1_BIT) });
        if SDIO_IRQ_ARMED.swap(false, Ordering::AcqRel) {
            dma_irq::notify_sdio_irq();
        }
    }

    critical_section::with(|cs| {
        if let Some(button) = POWER_BUTTON.borrow_ref_mut(cs).as_mut() {
            if button.is_interrupt_set() {
                button.clear_interrupt();
                POWER_BTN_PENDING.store(true, Ordering::Release);
            }
        }
        if let Some(touch) = TOUCH_INT.borrow_ref_mut(cs).as_mut() {
            if touch.is_interrupt_set() {
                touch.clear_interrupt();
                if TOUCH_IRQ_ENABLED.load(Ordering::Acquire) {
                    TOUCH_PENDING.store(true, Ordering::Release);
                }
            }
        }
    });
}
