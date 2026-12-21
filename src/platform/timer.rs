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

const BASE_PERIOD_MS: u64 = 5;

static TICK_TIMER: Mutex<RefCell<Option<PeriodicTimer<'static, Blocking>>>> =
    Mutex::new(RefCell::new(None));

static TICKS: AtomicU32 = AtomicU32::new(0);
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static FAST_TICK_PENDING: AtomicBool = AtomicBool::new(false);
static MEDIA_TICK_PENDING: AtomicBool = AtomicBool::new(false);

static FAST_CNT: AtomicU32 = AtomicU32::new(0);
static FAST_DIV: AtomicU32 = AtomicU32::new(5);
static SUB_TICKS: AtomicU32 = AtomicU32::new(0);
static SUB_DIV: AtomicU32 = AtomicU32::new(200);

pub fn init(timg0: TIMG0<'static>, fast_period_ms: u64) {
    let fast_div = (fast_period_ms.max(BASE_PERIOD_MS) / BASE_PERIOD_MS).max(1) as u32;
    let sub_div = (1000 / BASE_PERIOD_MS).max(1) as u32;
    FAST_DIV.store(fast_div, Ordering::Relaxed);
    SUB_DIV.store(sub_div, Ordering::Relaxed);

    let timg0 = TimerGroup::new(timg0);
    let mut timer = PeriodicTimer::new(timg0.timer0);

    critical_section::with(|cs| {
        timer.set_interrupt_handler(on_tick);
        timer.clear_interrupt();
        timer
            .start(Duration::from_millis(BASE_PERIOD_MS))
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

pub fn take_fast_tick() -> bool {
    FAST_TICK_PENDING.swap(false, Ordering::Acquire)
}

pub fn take_media_tick() -> bool {
    MEDIA_TICK_PENDING.swap(false, Ordering::Acquire)
}

#[handler]
fn on_tick() {
    critical_section::with(|cs| {
        if let Some(timer) = TICK_TIMER.borrow_ref_mut(cs).as_mut() {
            timer.clear_interrupt();
        }
    });

    MEDIA_TICK_PENDING.store(true, Ordering::Release);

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