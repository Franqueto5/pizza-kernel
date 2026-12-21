use core::hint::black_box;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use esp_hal::system::{AppCoreGuard, CpuControl, Stack};

use crate::kernel::{Core1Job, Core1Result, Event, EventBus, Slice, SmpCommand};
use crate::platform::{console, system};

const CORE1_STACK_BYTES: usize = 16 * 1024;
static mut CORE1_STACK: Stack<CORE1_STACK_BYTES> = Stack::new();

/// Capacidad de las colas lock-free SPSC (debe ser potencia de 2).
const QUEUE_CAP: usize = 16;
const QUEUE_MASK: usize = QUEUE_CAP - 1;

const BENCH_ITERS: u32 = 2_000_000;

/// Firma genérica de cualquier tarea ejecutable en HP Core 1 (sin acoplar `platform` a `drivers`/`fs`).
pub type TaskFn = fn([usize; 4]) -> u32;

#[derive(Clone, Copy)]
struct TaskSlot {
    seq: u32,
    job: Core1Job,
    func: TaskFn,
    args: [usize; 4],
    enqueued_us: u32,
    notify_bus: bool,
}

impl TaskSlot {
    const fn empty() -> Self {
        Self {
            seq: 0,
            job: Core1Job::BackgroundWork,
            func: noop_task,
            args: [0; 4],
            enqueued_us: 0,
            notify_bus: false,
        }
    }
}

fn noop_task(_args: [usize; 4]) -> u32 {
    0
}

static CORE1_ONLINE: AtomicBool = AtomicBool::new(false);
static CORE1_HART: AtomicU32 = AtomicU32::new(0);
static CORE1_SP: AtomicUsize = AtomicUsize::new(0);
static CORE1_JOBS: AtomicU32 = AtomicU32::new(0);
static CORE1_BUSY: AtomicBool = AtomicBool::new(false);

// Cola SPSC Core 0 (productor) -> Core 1 (consumidor) en HP SRAM interna
static mut TASK_RING: [TaskSlot; QUEUE_CAP] = [TaskSlot::empty(); QUEUE_CAP];
static TASK_HEAD: AtomicUsize = AtomicUsize::new(0);
static TASK_TAIL: AtomicUsize = AtomicUsize::new(0);

// Cola SPSC Core 1 (productor) -> Core 0 (consumidor) para resultados hacia EventBus
static mut DONE_RING: [Core1Result; QUEUE_CAP] = [Core1Result {
    job: Core1Job::BackgroundWork,
    value: 0,
    elapsed_us: 0,
}; QUEUE_CAP];
static DONE_HEAD: AtomicUsize = AtomicUsize::new(0);
static DONE_TAIL: AtomicUsize = AtomicUsize::new(0);

// Secuencia monotónica para sincronización directa (wait_seq / is_done) sin pasar por EventBus
static NEXT_SEQ: AtomicU32 = AtomicU32::new(0);
static DONE_SEQ: AtomicU32 = AtomicU32::new(0);
static LAST_RESULT: AtomicU32 = AtomicU32::new(0);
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

fn task_ping(args: [usize; 4]) -> u32 {
    (args[0] as u32) ^ 0xA5A5_5A5A
}

fn task_workload(args: [usize; 4]) -> u32 {
    cpu_workload(args[0] as u32)
}

fn push_done(res: Core1Result) {
    let tail = DONE_TAIL.load(Ordering::Relaxed);
    let head = DONE_HEAD.load(Ordering::Acquire);
    if tail.wrapping_sub(head) >= QUEUE_CAP {
        return; // cola de resultados llena, descartar sin bloquear Core 1
    }
    unsafe {
        (*(&raw mut DONE_RING))[tail & QUEUE_MASK] = res;
    }
    DONE_TAIL.store(tail.wrapping_add(1), Ordering::Release);
}

fn core1_entry() -> ! {
    let sp_probe = 0u32;
    CORE1_HART.store(hart_id(), Ordering::Relaxed);
    CORE1_SP.store((&raw const sp_probe) as usize, Ordering::Relaxed);
    CORE1_ONLINE.store(true, Ordering::Release);

    loop {
        let head = TASK_HEAD.load(Ordering::Relaxed);
        let tail = TASK_TAIL.load(Ordering::Acquire);
        if head == tail {
            core::hint::spin_loop();
            continue;
        }

        let slot = unsafe { (*(&raw const TASK_RING))[head & QUEUE_MASK] };
        TASK_HEAD.store(head.wrapping_add(1), Ordering::Release);

        CORE1_BUSY.store(true, Ordering::Relaxed);
        let value = (slot.func)(slot.args);
        let elapsed_us = (system::uptime_us() as u32).wrapping_sub(slot.enqueued_us);
        CORE1_BUSY.store(false, Ordering::Relaxed);

        LAST_RESULT.store(value, Ordering::Relaxed);
        CORE1_JOBS.fetch_add(1, Ordering::Relaxed);
        DONE_SEQ.store(slot.seq, Ordering::Release);

        if slot.notify_bus {
            push_done(Core1Result {
                job: slot.job,
                value,
                elapsed_us,
            });
        }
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
                "Core {} activo! (Core0 hart={}, Core1 SP=0x{:08X}, stack={} KiB, cola={} slots)",
                CORE1_HART.load(Ordering::Relaxed),
                hart_id(),
                CORE1_SP.load(Ordering::Relaxed),
                CORE1_STACK_BYTES / 1024,
                QUEUE_CAP,
            );
            Some(guard)
        }
        Err(e) => {
            console::warn!("smp", "Fallo al despertar Core 1: {:?}", e);
            None
        }
    }
}

/// Encola una tarea genérica en Core 1. Devuelve el `seq` asignado o `None` si está offline/llena.
/// Si `notify_bus` es `true`, al terminar emite `Event::Core1Done` en el `EventBus`.
pub fn submit_fn(
    job: Core1Job,
    func: TaskFn,
    args: [usize; 4],
    notify_bus: bool,
) -> Option<u32> {
    if !CORE1_ONLINE.load(Ordering::Acquire) {
        return None;
    }
    let tail = TASK_TAIL.load(Ordering::Relaxed);
    let head = TASK_HEAD.load(Ordering::Acquire);
    if tail.wrapping_sub(head) >= QUEUE_CAP {
        return None;
    }

    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let slot = TaskSlot {
        seq,
        job,
        func,
        args,
        enqueued_us: system::uptime_us() as u32,
        notify_bus,
    };
    unsafe {
        (*(&raw mut TASK_RING))[tail & QUEUE_MASK] = slot;
    }
    TASK_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(seq)
}

/// Devuelve `true` si la tarea con ticket `seq` ya terminó en Core 1.
#[allow(dead_code)]
pub fn is_done(seq: u32) -> bool {
    DONE_SEQ.load(Ordering::Acquire).wrapping_sub(seq) < 0x8000_0000
}

/// Espera hasta que Core 1 termine la tarea `seq` (con timeout en ms) y devuelve el último resultado.
pub fn wait_seq(seq: u32, timeout_ms: u64) -> Option<u32> {
    let t0 = system::uptime_ms();
    while !is_done(seq) {
        if system::uptime_ms().saturating_sub(t0) > timeout_ms {
            return None;
        }
        core::hint::spin_loop();
    }
    Some(LAST_RESULT.load(Ordering::Acquire))
}

/// Cantidad de tareas actualmente en cola (pendientes de tomar por Core 1).
pub fn queued_count() -> usize {
    let tail = TASK_TAIL.load(Ordering::Relaxed);
    let head = TASK_HEAD.load(Ordering::Acquire);
    tail.wrapping_sub(head)
}

/// Envía un trabajo en segundo plano a Core 1 sin bloquear Core 0 (notificando vía `EventBus`).
pub fn try_submit(job: Core1Job, arg: u32) -> bool {
    let func = match job {
        Core1Job::BackgroundWork => task_workload,
        Core1Job::Custom => noop_task,
    };
    submit_fn(job, func, [arg as usize, 0, 0, 0], true).is_some()
}

/// Recoge el siguiente resultado de la cola de terminados de Core 1 (sondeado por `Kernel::run`).
pub fn take_done() -> Option<Core1Result> {
    let head = DONE_HEAD.load(Ordering::Relaxed);
    let tail = DONE_TAIL.load(Ordering::Acquire);
    if head == tail {
        return None;
    }
    let res = unsafe { (*(&raw const DONE_RING))[head & QUEUE_MASK] };
    DONE_HEAD.store(head.wrapping_add(1), Ordering::Release);
    Some(res)
}

pub struct SmpMonitor;

impl SmpMonitor {
    fn log_status(&self) {
        if !CORE1_ONLINE.load(Ordering::Acquire) {
            console::warn!("smp", "Core0 hart={} | Core1 OFFLINE", hart_id());
            return;
        }
        let queued = queued_count();
        let state_str = if CORE1_BUSY.load(Ordering::Relaxed) || queued > 0 {
            "BUSY"
        } else {
            "IDLE"
        };
        console::info!(
            "smp",
            "Core0 hart={} | Core1 {} (hart={}, SP=0x{:08X}, cola={}/{}, jobs={})",
            hart_id(),
            state_str,
            CORE1_HART.load(Ordering::Relaxed),
            CORE1_SP.load(Ordering::Relaxed),
            queued,
            QUEUE_CAP,
            CORE1_JOBS.load(Ordering::Relaxed),
        );
    }

    fn run_ping(&self) {
        let token = PING_SEQ.fetch_add(1, Ordering::Relaxed);
        let t0 = system::uptime_us();
        let Some(seq) = submit_fn(Core1Job::Custom, task_ping, [token as usize, 0, 0, 0], false)
        else {
            console::warn!("smp", "Core 1 no disponible (offline o cola llena)");
            return;
        };
        match wait_seq(seq, 500) {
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
        let Some(seq1) = submit_fn(
            Core1Job::Custom,
            task_workload,
            [BENCH_ITERS as usize, 0, 0, 0],
            false,
        ) else {
            console::warn!("smp", "Cola de Core 1 llena");
            return;
        };
        let Some(r1) = wait_seq(seq1, 5000) else {
            console::warn!("smp", "Timeout en benchmark de Core 1");
            return;
        };
        let dt_c1 = system::uptime_us().saturating_sub(t1);

        let tp = system::uptime_us();
        let Some(seq2) = submit_fn(
            Core1Job::Custom,
            task_workload,
            [BENCH_ITERS as usize, 0, 0, 0],
            false,
        ) else {
            console::warn!("smp", "Cola de Core 1 llena");
            return;
        };
        let rp0 = cpu_workload(BENCH_ITERS);
        let Some(rp1) = wait_seq(seq2, 5000) else {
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
                "Core 1 encolado en segundo plano ({}M iters, cola={}/{}) -> Core 0 sigue libre!",
                m,
                queued_count(),
                QUEUE_CAP,
            );
        } else {
            console::warn!("smp", "No se pudo encolar (Core 1 offline o cola llena)");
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