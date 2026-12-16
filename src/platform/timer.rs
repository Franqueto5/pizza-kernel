use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::Mutex;
use esp_hal::{
    Blocking,
    handler,
    peripherals::TIMG0,
    time::Duration,
    timer::{PeriodicTimer, timg::TimerGroup},
};

static TICK_TIMER: Mutex<RefCell<Option<PeriodicTimer<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

static TICKS: AtomicU32 = AtomicU32::new(0);
static TICK_PENDING: AtomicBool = AtomicBool::new(false);

pub fn init(timg0: TIMG0<'static>, period_ms: u64) {
    let timg0 = TimerGroup::new(timg0);
    let mut timer = PeriodicTimer::new(timg0.timer0);

    critical_section::with(|cs| {
        timer.set_interrupt_handler(on_tick);
        timer.clear_interrupt();
        timer
            .start(Duration::from_millis(period_ms))
            .expect("error al iniciar TIMG0");
        timer.listen();

        TICK_TIMER.borrow_ref_mut(cs).replace(timer);
    });
}

pub fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

pub fn take_tick() -> bool {
    TICK_PENDING.swap(false, Ordering::Acquire)
}

#[handler]
fn on_tick() {
    critical_section::with(|cs| {
        if let Some(timer) = TICK_TIMER.borrow_ref_mut(cs).as_mut() {
            timer.clear_interrupt();
        }
    });

    TICKS.fetch_add(1, Ordering::Relaxed);
    TICK_PENDING.store(true, Ordering::Release);
}
