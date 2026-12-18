use core::hint::black_box;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use esp_hal::system::{AppCoreGuard, CpuControl, Stack};

use crate::kernel::{Core1Job, Core1Result, Event, EventBus, Slice, SmpCommand};
use crate::platform::{console, system};

const CORE1_STACK_BYTES: usize = 16 * 1024;
static mut CORE1_STACK: Stack<CORE1_STACK_BYTES> = Stack::new();

// Máquina de estados lock-free del buzón Core 0 <-> Core 1
const STATE_IDLE: u32 = 0;
const STATE_BUSY_SYNC: u32 = 1;
const STATE_BUSY_ASYNC: u32 = 2;
const STATE_DONE_ASYNC: u32 = 3;

// Comandos internos síncronos
const SYNC_PING: u32 = 1;
const SYNC_BENCH: u32 = 2;

const BENCH_ITERS: u32 = 2_000_000;

static CORE1_ONLINE: AtomicBool = AtomicBool::new(false);
static CORE1_HART: AtomicU32 = AtomicU32::new(0);
static CORE1_SP: AtomicUsize = AtomicUsize::new(0);
static CORE1_JOBS: AtomicU32 = AtomicU32::new(0);

static IPC_STATE: AtomicU32 = AtomicU32::new(STATE_IDLE);
static IPC_OP: AtomicU32 = AtomicU32::new(0);
static IPC_ARG: AtomicU32 = AtomicU32::new(0);
static IPC_RES: AtomicU32 = AtomicU32::new(0);
static IPC_START_US: AtomicU32 = AtomicU32::new(0);
static PING_SEQ: AtomicU32 = AtomicU32::new(1);

/// Lee el CSR RISC-V `mhartid` (0 = HP Core 0, 1 = HP Core 1).
pub fn hart_id() -> u32 {
    let id: u32;
    unsafe {
        core::arch::asm!("csrr {}, mhartid", out(reg) id, options(nomem, nostack));
    }
    id
}

fn cpu_workload(iters: u32) -> u32 {
    let mut x: u32 = 0x1234_5678;
    for i in 0..iters {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223 ^ i);
        x ^= x >> 13;
    }
    black_box(x)
}

fn core1_entry() -> ! {
    let sp_probe = 0u32;
    CORE1_HART.store(hart_id(), Ordering::Relaxed);
    CORE1_SP.store((&raw const sp_probe) as usize, Ordering::Relaxed);
    CORE1_ONLINE.store(true, Ordering::Release);

    loop {
        let state = IPC_STATE.load(Ordering::Acquire);
        if state != STATE_BUSY_SYNC && state != STATE_BUSY_ASYNC {
            core::hint::spin_loop();
            continue;
        }

        let op = IPC_OP.load(Ordering::Relaxed);
        let arg = IPC_ARG.load(Ordering::Relaxed);

        let res = if state == STATE_BUSY_SYNC {
            match op {
                SYNC_PING => arg ^ 0xA5A5_5A5A,
                SYNC_BENCH => cpu_workload(arg),
                _ => 0,
            }
        } else {
            match Core1Job::from_u32(op) {
                Some(Core1Job::BackgroundWork) => cpu_workload(arg),
                None => 0,
            }
        };

        IPC_RES.store(res, Ordering::Relaxed);
        CORE1_JOBS.fetch_add(1, Ordering::Relaxed);
        let next = if state == STATE_BUSY_ASYNC {
            STATE_DONE_ASYNC
        } else {
            STATE_IDLE
        };
        IPC_STATE.store(next, Ordering::Release);
    }
}

pub fn start_core1<'a, 'd>(cpu_control: &'a mut CpuControl<'d>) -> Option<AppCoreGuard<'a>> {
    let stack = unsafe { &mut *(&raw mut CORE1_STACK) };
    match cpu_control.start_app_core(stack, || core1_entry()) {
        Ok(guard) => {
            let t0 = system::uptime_ms();
            while !CORE1_ONLINE.load(Ordering::Acquire) {
                if system::uptime_ms().saturating_sub(t0) > 500 {
                    console::warn!("smp", "Timeout esperando arranque de Core 1");
                    return Some(guard);
                }
                core::hint::spin_loop();
            }
            console::info!(
                "smp",
                "Core {} activo! (Core0 hart={}, Core1 SP=0x{:08X}, stack={} KiB)",
                CORE1_HART.load(Ordering::Relaxed),
                hart_id(),
                CORE1_SP.load(Ordering::Relaxed),
                CORE1_STACK_BYTES / 1024,
            );
            Some(guard)
        }
        Err(e) => {
            console::warn!("smp", "Fallo al despertar Core 1: {:?}", e);
            None
        }
    }
}

/// Envía un trabajo en segundo plano a Core 1 sin bloquear Core 0.
pub fn try_submit(job: Core1Job, arg: u32) -> bool {
    if !CORE1_ONLINE.load(Ordering::Acquire) {
        return false;
    }
    if IPC_STATE.load(Ordering::Acquire) != STATE_IDLE {
        return false;
    }
    IPC_OP.store(job as u32, Ordering::Relaxed);
    IPC_ARG.store(arg, Ordering::Relaxed);
    IPC_START_US.store(system::uptime_us() as u32, Ordering::Relaxed);
    IPC_STATE.store(STATE_BUSY_ASYNC, Ordering::Release);
    true
}

/// Recoge el resultado del trabajo asíncrono de Core 1 (sondeado por `Kernel::run`).
pub fn take_done() -> Option<Core1Result> {
    if IPC_STATE.load(Ordering::Acquire) != STATE_DONE_ASYNC {
        return None;
    }
    let op = IPC_OP.load(Ordering::Relaxed);
    let value = IPC_RES.load(Ordering::Relaxed);
    let start_us = IPC_START_US.load(Ordering::Relaxed);
    let elapsed_us = (system::uptime_us() as u32).wrapping_sub(start_us);
    IPC_STATE.store(STATE_IDLE, Ordering::Release);

    Core1Job::from_u32(op).map(|job| Core1Result {
        job,
        value,
        elapsed_us,
    })
}

fn submit_sync(op: u32, arg: u32) -> bool {
    if !CORE1_ONLINE.load(Ordering::Acquire) {
        return false;
    }
    if IPC_STATE.load(Ordering::Acquire) != STATE_IDLE {
        return false;
    }
    IPC_OP.store(op, Ordering::Relaxed);
    IPC_ARG.store(arg, Ordering::Relaxed);
    IPC_STATE.store(STATE_BUSY_SYNC, Ordering::Release);
    true
}

fn wait_sync(timeout_ms: u64) -> Option<u32> {
    let t0 = system::uptime_ms();
    while IPC_STATE.load(Ordering::Acquire) != STATE_IDLE {
        if system::uptime_ms().saturating_sub(t0) > timeout_ms {
            return None;
        }
        core::hint::spin_loop();
    }
    Some(IPC_RES.load(Ordering::Relaxed))
}

pub struct SmpMonitor;

impl SmpMonitor {
    fn log_status(&self) {
        if !CORE1_ONLINE.load(Ordering::Acquire) {
            console::warn!("smp", "Core0 hart={} | Core1 OFFLINE", hart_id());
            return;
        }
        let state_str = match IPC_STATE.load(Ordering::Acquire) {
            STATE_IDLE => "IDLE",
            STATE_BUSY_SYNC => "BUSY(sync)",
            STATE_BUSY_ASYNC => "BUSY(bg)",
            STATE_DONE_ASYNC => "DONE(pendiente)",
            _ => "?",
        };
        console::info!(
            "smp",
            "Core0 hart={} | Core1 {} (hart={}, SP=0x{:08X}, jobs={})",
            hart_id(),
            state_str,
            CORE1_HART.load(Ordering::Relaxed),
            CORE1_SP.load(Ordering::Relaxed),
            CORE1_JOBS.load(Ordering::Relaxed),
        );
    }

    fn run_ping(&self) {
        let token = PING_SEQ.fetch_add(1, Ordering::Relaxed);
        let t0 = system::uptime_us();
        if !submit_sync(SYNC_PING, token) {
            console::warn!("smp", "Core 1 no disponible (offline u ocupado)");
            return;
        }
        match wait_sync(500) {
            Some(reply) => {
                let dt_us = system::uptime_us().saturating_sub(t0);
                let ok = reply == (token ^ 0xA5A5_5A5A);
                console::info!(
                    "smp",
                    "IPC ping #{} -> {} (RTT={} us, reply=0x{:08X})",
                    token,
                    if ok { "OK" } else { "MISMATCH" },
                    dt_us,
                    reply,
                );
            }
            None => console::warn!("smp", "Timeout en IPC ping #{}", token),
        }
    }

    fn run_bench(&self) {
        if !CORE1_ONLINE.load(Ordering::Acquire) {
            console::warn!("smp", "Core 1 OFFLINE");
            return;
        }

        let t0 = system::uptime_us();
        let r0 = cpu_workload(BENCH_ITERS);
        let dt_c0 = system::uptime_us().saturating_sub(t0);

        let t1 = system::uptime_us();
        if !submit_sync(SYNC_BENCH, BENCH_ITERS) {
            console::warn!("smp", "Core 1 ocupado");
            return;
        }
        let Some(r1) = wait_sync(5000) else {
            console::warn!("smp", "Timeout en benchmark de Core 1");
            return;
        };
        let dt_c1 = system::uptime_us().saturating_sub(t1);

        let tp = system::uptime_us();
        if !submit_sync(SYNC_BENCH, BENCH_ITERS) {
            console::warn!("smp", "Core 1 ocupado");
            return;
        }
        let rp0 = cpu_workload(BENCH_ITERS);
        let Some(rp1) = wait_sync(5000) else {
            console::warn!("smp", "Timeout en benchmark paralelo");
            return;
        };
        let dt_par = system::uptime_us().saturating_sub(tp).max(1);

        let seq_us = dt_c0 + dt_c1;
        let speedup_x100 = (seq_us * 100) / dt_par;
        let valid = r0 == r1 && r0 == rp0 && r0 == rp1;

        console::info!(
            "smp",
            "Bench ({}M iters): C0={} ms | C1={} ms | C0+C1={} ms ({}.{:02}x) [{}]",
            BENCH_ITERS / 1_000_000,
            dt_c0 / 1000,
            dt_c1 / 1000,
            dt_par / 1000,
            speedup_x100 / 100,
            speedup_x100 % 100,
            if valid { "CRC OK" } else { "ERR" },
        );
    }

    fn run_bg(&self, millions: u32) {
        let m = millions.clamp(1, 200);
        if try_submit(Core1Job::BackgroundWork, m * 1_000_000) {
            console::info!(
                "smp",
                "Core 1 lanzado en segundo plano ({}M iters) -> Core 0 sigue libre!",
                m,
            );
        } else {
            console::warn!("smp", "No se pudo lanzar (Core 1 offline u ocupado)");
        }
    }
}

impl Slice for SmpMonitor {
    fn name(&self) -> &'static str {
        "smp"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            &Event::Smp(cmd) => match cmd {
                SmpCommand::Status => self.log_status(),
                SmpCommand::Ping => self.run_ping(),
                SmpCommand::Bench => self.run_bench(),
                SmpCommand::Bg(m) => self.run_bg(m),
            },
            &Event::Core1Done(res) => {
                console::info!(
                    "smp",
                    "Core 1 termino {:?} en {} ms (res=0x{:08X})",
                    res.job,
                    res.elapsed_us / 1000,
                    res.value,
                );
            }
            _ => {}
        }
    }
}