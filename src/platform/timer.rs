use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    handler,
    peripherals::TIMG0,
    time::Duration,
    timer::{PeriodicTimer, timg::TimerGroup},
};

use crate::platform::{gpio_irq, system, usb_rx};

const MEDIA_PERIOD_MS: u64 = 5;
const IDLE_PERIOD_MS: u64 = 25;
const POWER_HARD_REBOOT_MS: u32 = 3000;
const USB_RESCUE_HARD_REBOOT_MS: u32 = 500;

pub const MEDIA_SRC_VIDEO: u8 = 1 << 1;

static TICK_TIMER: Mutex<RefCell<Option<PeriodicTimer<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

static TICKS: AtomicU32 = AtomicU32::new(0);
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static FAST_TICK_PENDING: AtomicBool = AtomicBool::new(false);
static MEDIA_TICK_PENDING: AtomicBool = AtomicBool::new(false);

static MEDIA_ACTIVE_MASK: AtomicU8 = AtomicU8::new(0);
static FAST_PERIOD_MS: AtomicU32 = AtomicU32::new(IDLE_PERIOD_MS as u32);

static FAST_CNT: AtomicU32 = AtomicU32::new(0);
static FAST_DIV: AtomicU32 = AtomicU32::new(1);
static SUB_TICKS: AtomicU32 = AtomicU32::new(0);
static SUB_DIV: AtomicU32 = AtomicU32::new(40);
static PWR_HOLD_MS: AtomicU32 = AtomicU32::new(0);
static USB_RESCUE_MS: AtomicU32 = AtomicU32::new(0);

pub fn init(timg0: TIMG0<'static>, fast_period_ms: u64) {
    let fast_ms = fast_period_ms.max(IDLE_PERIOD_MS);
    FAST_PERIOD_MS.store(fast_ms as u32, Ordering::Relaxed);

    let fast_div = (fast_ms / IDLE_PERIOD_MS).max(1) as u32;
    let sub_div = (1000 / IDLE_PERIOD_MS).max(1) as u32;
    FAST_DIV.store(fast_div, Ordering::Relaxed);
    SUB_DIV.store(sub_div, Ordering::Relaxed);

    let timg0 = TimerGroup::new(timg0);
    let mut timer = PeriodicTimer::new(timg0.timer0);

    critical_section::with(|cs| {
        timer.set_interrupt_handler(on_tick);
        timer.clear_interrupt();
        timer
            .start(Duration::from_millis(IDLE_PERIOD_MS))
            .expect("error al iniciar TIMG0");
        timer.listen();

        TICK_TIMER.borrow_ref_mut(cs).replace(timer);
    });
}

/// Activa o desactiva una fuente de `MediaTick` (`MEDIA_SRC_AUDIO` / `MEDIA_SRC_VIDEO`).
/// En reposo `TIMG0` corre a 25 ms (40 Hz) sin emitir `MediaTick`; con media activa pasa a 5 ms (200 Hz).
pub fn set_media_source(src_bit: u8, active: bool) {
    let cur = MEDIA_ACTIVE_MASK.load(Ordering::Relaxed);
    let want = if active { cur | src_bit } else { cur & !src_bit };
    if cur == want {
        return;
    }

    critical_section::with(|cs| {
        let prev = MEDIA_ACTIVE_MASK.load(Ordering::Relaxed);
        let next = if active { prev | src_bit } else { prev & !src_bit };
        if prev == next {
            return;
        }
        MEDIA_ACTIVE_MASK.store(next, Ordering::Release);

        let fast_ms = u64::from(FAST_PERIOD_MS.load(Ordering::Relaxed));
        if prev == 0 && next != 0 {
            let fast_div = (fast_ms / MEDIA_PERIOD_MS).max(1) as u32;
            let sub_div = (1000 / MEDIA_PERIOD_MS).max(1) as u32;
            let sub = SUB_TICKS.load(Ordering::Relaxed);
            FAST_DIV.store(fast_div, Ordering::Relaxed);
            SUB_DIV.store(sub_div, Ordering::Relaxed);
            FAST_CNT.store(0, Ordering::Relaxed);
            SUB_TICKS.store((sub.saturating_mul(5)).min(sub_div - 1), Ordering::Relaxed);
            if let Some(timer) = TICK_TIMER.borrow_ref_mut(cs).as_mut() {
                let _ = timer.start(Duration::from_millis(MEDIA_PERIOD_MS));
            }
        } else if prev != 0 && next == 0 {
            let fast_div = (fast_ms / IDLE_PERIOD_MS).max(1) as u32;
            let sub_div = (1000 / IDLE_PERIOD_MS).max(1) as u32;
            let sub = SUB_TICKS.load(Ordering::Relaxed);
            FAST_DIV.store(fast_div, Ordering::Relaxed);
            SUB_DIV.store(sub_div, Ordering::Relaxed);
            FAST_CNT.store(0, Ordering::Relaxed);
            SUB_TICKS.store((sub / 5).min(sub_div - 1), Ordering::Relaxed);
            MEDIA_TICK_PENDING.store(false, Ordering::Release);
            if let Some(timer) = TICK_TIMER.borrow_ref_mut(cs).as_mut() {
                let _ = timer.start(Duration::from_millis(IDLE_PERIOD_MS));
            }
        }
    });
}

pub fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

pub fn take_tick() -> bool {
    TICK_PENDING.swap(false, Ordering::Acquire)
}

pub fn take_fast_tick() -> bool {
    FAST_TICK_PENDING.swap(false, Ordering::Acquire)
}

pub fn take_media_tick() -> bool {
    MEDIA_TICK_PENDING.swap(false, Ordering::Acquire)
}

#[inline]
pub fn clear_usb_rescue_timer() {
    USB_RESCUE_MS.store(0, Ordering::Release);
}

#[inline]
pub fn has_pending() -> bool {
    MEDIA_TICK_PENDING.load(Ordering::Acquire)
        || FAST_TICK_PENDING.load(Ordering::Acquire)
        || TICK_PENDING.load(Ordering::Acquire)
}

#[handler]
fn on_tick() {
    critical_section::with(|cs| {
        if let Some(timer) = TICK_TIMER.borrow_ref_mut(cs).as_mut() {
            timer.clear_interrupt();
        }
    });

    let media_on = MEDIA_ACTIVE_MASK.load(Ordering::Acquire) != 0;
    let step_ms = if media_on {
        MEDIA_PERIOD_MS as u32
    } else {
        IDLE_PERIOD_MS as u32
    };

    // Escape físico irrompible: POWER mantenido >= 3 s reinicia incluso con Core 0 trabado
    if gpio_irq::is_power_button_held() {
        let held = PWR_HOLD_MS.load(Ordering::Relaxed).saturating_add(step_ms);
        if held >= POWER_HARD_REBOOT_MS {
            system::reboot();
        }
        PWR_HOLD_MS.store(held, Ordering::Relaxed);
    } else if PWR_HOLD_MS.load(Ordering::Relaxed) != 0 {
        PWR_HOLD_MS.store(0, Ordering::Relaxed);
    }

    // Escape por COM4 (5x Ctrl+C): si Core 0 no bombea poll_once en 500 ms, reinicio seguro
    if usb_rx::is_rescue_pending() {
        let elapsed = USB_RESCUE_MS.load(Ordering::Relaxed).saturating_add(step_ms);
        if elapsed >= USB_RESCUE_HARD_REBOOT_MS {
            system::reboot();
        }
        USB_RESCUE_MS.store(elapsed, Ordering::Relaxed);
    } else if USB_RESCUE_MS.load(Ordering::Relaxed) != 0 {
        USB_RESCUE_MS.store(0, Ordering::Relaxed);
    }

    if media_on {
        MEDIA_TICK_PENDING.store(true, Ordering::Release);
    }

    let fast = FAST_CNT.load(Ordering::Relaxed) + 1;
    if fast >= FAST_DIV.load(Ordering::Relaxed) {
        FAST_CNT.store(0, Ordering::Relaxed);
        FAST_TICK_PENDING.store(true, Ordering::Release);
    } else {
        FAST_CNT.store(fast, Ordering::Relaxed);
    }

    let sub = SUB_TICKS.load(Ordering::Relaxed) + 1;
    if sub >= SUB_DIV.load(Ordering::Relaxed) {
        SUB_TICKS.store(0, Ordering::Relaxed);
        TICKS.fetch_add(1, Ordering::Relaxed);
        TICK_PENDING.store(true, Ordering::Release);
    } else {
        SUB_TICKS.store(sub, Ordering::Relaxed);
    }
}
