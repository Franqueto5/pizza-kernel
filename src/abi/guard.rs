//! Ciclo de vida RAII (AppExecGuard), validación estricta de punteros ABI,
//! pila aislada APP_STACK de 24 KiB y ejecución de ELF32 en RISC-V U-mode + PMP.

use core::cell::RefCell;
use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use critical_section::Mutex;

use crate::kernel::{
    AudioCommand, CompositorCommand, Event, Kernel, NetCommand,
    runtime::{self, SockOp},
};
use crate::platform::{
    app_guard, console, gpio_irq,
    psram::{self, app_arena},
    smp, system, timer, usb_rx,
};

use super::elf;
use super::registry::{FS_BACKEND, close_all_devices, release_all_app_pins};
use super::sys_net::dispatch_sock_op;
use super::sys_misc::log_pending_core1_fault;
use super::root_api;
use super::types::*;
use super::vdso;
static ACTIVE_KERNEL: AtomicUsize = AtomicUsize::new(0);
static KERNEL_IN_USE: AtomicBool = AtomicBool::new(false);
static LAST_PUMP_MS: AtomicU32 = AtomicU32::new(0);
pub(super) static APP_LAST_CORE1_SEQ: AtomicU32 = AtomicU32::new(0);

/// Garantiza bombeo cooperativo del kernel (touch, timers, red, rescate) al menos cada 5 ms
/// incluso si la app omite `sleep_ms()` / `yield_kernel()` bajo render o I/O pesado.
pub(super) fn pump_kernel_throttled() {
    let now = system::uptime_ms() as u32;
    let prev = LAST_PUMP_MS.load(Ordering::Relaxed);
    if now.wrapping_sub(prev) >= 5 {
        LAST_PUMP_MS.store(now, Ordering::Relaxed);
        let _ = with_kernel(|k| k.poll_once());
    }
}

const APP_STACK_WORDS: usize = 6144; // 24 KiB dedicados en .bss (aislados de .data/DEVICES y del stack del kernel)
const APP_STACK_CANARY: u32 = 0xA5A5_5A5A;
const APP_STACK_GUARD_WORDS: usize = 64; // 256 B de zona roja al fondo (protegida por HW watchpoint tselect=1)
const APP_STACK_GUARD_BYTES: usize = APP_STACK_GUARD_WORDS * 4;

#[repr(C, align(256))]
struct AppStack {
    words: [u32; APP_STACK_WORDS],
}

// Inicializado a cero para vivir en `.bss` (fuera de `.data` / `DEVICES`, ahorrando 24 KiB de flash).
static mut APP_STACK: AppStack = AppStack {
    words: [0; APP_STACK_WORDS],
};
static APP_JMP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Mapa de rangos de memoria válidos para la app `/bin` en ejecución (validación estricta ABI
/// y base directa de las regiones PMP para Etapa 2 en U-mode).
#[derive(Clone, Copy)]
pub(super) struct AppMemMap {
    pub(super) active: bool,
    pub(super) load_min: usize,
    pub(super) load_max: usize,
    pub(super) exec_min: usize,
    pub(super) exec_max: usize,
    pub(super) rw_min: usize,
    pub(super) rw_max: usize,
    pub(super) stack_guard_end: usize,
    pub(super) stack_usable_top: usize,
    pub(super) stack_end: usize,
}

impl AppMemMap {
    const fn empty() -> Self {
        Self {
            active: false,
            load_min: 0,
            load_max: 0,
            exec_min: 0,
            exec_max: 0,
            rw_min: 0,
            rw_max: 0,
            stack_guard_end: 0,
            stack_usable_top: 0,
            stack_end: 0,
        }
    }
}

static APP_MEM_MAP: Mutex<RefCell<AppMemMap>> = Mutex::new(RefCell::new(AppMemMap::empty()));

fn set_app_mem_map(map: AppMemMap) {
    critical_section::with(|cs| {
        *APP_MEM_MAP.borrow_ref_mut(cs) = map;
    });
}

pub(super) fn current_app_mem_map() -> AppMemMap {
    critical_section::with(|cs| *APP_MEM_MAP.borrow_ref(cs))
}

#[inline]
fn range_inside(start: usize, end: usize, r_start: usize, r_end: usize) -> bool {
    r_start < r_end && start >= r_start && end <= r_end
}

/// Valida que `[addr .. addr + len)` esté alineado a `align`, no desborde aritmética y pertenezca
/// íntegramente a una región legítima de la app (`APP_CODE`, `APP_HEAP`, `APP_STACK` o `APP_SHADOW_FB`).
pub(super) fn validate_app_range(addr: usize, len: usize, align: usize, writable: bool) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || len > (isize::MAX as usize) {
        return false;
    }
    if align > 1 && (addr & (align - 1)) != 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };

    let m = current_app_mem_map();
    if !m.active {
        return false;
    }

    // 1) Stack aislado de la app (zona de lectura incluye argv; escritura excluye argv y zona roja)
    let stack_top = if writable {
        m.stack_usable_top
    } else {
        m.stack_end
    };
    if range_inside(addr, end, m.stack_guard_end, stack_top) {
        return true;
    }

    // 2) Imagen ELF cargada en APP_CODE (W^X respetado cuando el ELF separa RX y RW)
    if writable {
        if range_inside(addr, end, m.rw_min, m.rw_max) {
            return true;
        }
    } else if range_inside(addr, end, m.load_min, m.load_max) {
        return true;
    }

    // 3) Arena heap asignada de la app en PSRAM (`6..8 MiB`)
    let heap_base = app_arena::heap_base();
    let heap_used = app_arena::used();
    if heap_base != 0 && heap_used > 0 {
        if let Some(heap_end) = heap_base.checked_add(heap_used) {
            if range_inside(addr, end, heap_base, heap_end) {
                return true;
            }
        }
    }

    // 4) Shadow framebuffer RGB565 (`APP_SHADOW_FB_OFFSET`), solo si la app adquirió pantalla
    if runtime::display::is_app_active() {
        let pbase = psram::base();
        if pbase != 0 {
            let fb_start = pbase + psram::map::APP_SHADOW_FB_OFFSET;
            let fb_end = fb_start + psram::map::FB_BYTES;
            if range_inside(addr, end, fb_start, fb_end) {
                return true;
            }
        }
    }

    false
}

/// Bloquea por política de seguridad escrituras/borrados/renombrados desde apps `/bin`
/// sobre `/bin/*` y `/cfg/init.rc` (los comandos del shell del kernel siguen sin restricción).
pub(super) fn is_protected_app_fs_write_path(path: &str) -> bool {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let mut segs = trimmed.split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return true;
    };
    if first.eq_ignore_ascii_case("bin") {
        return true;
    }
    let second = segs.next();
    let third = segs.next();
    if first.eq_ignore_ascii_case("cfg")
        && second.is_some_and(|s| s.eq_ignore_ascii_case("init.rc"))
        && third.is_none()
    {
        return true;
    }
    // Bloquear nombres especiales o traversal
    for seg in trimmed.split('/') {
        if seg == ".." || seg.eq_ignore_ascii_case("~PIZZADL.PRT") {
            return true;
        }
    }
    false
}

/// Punto seguro de control cooperativo (llamar fuera de critical_section/RefCell):
/// alimenta el App Watchdog y, si se solicitó aborto limpio (3x Ctrl+C, POWER 1.5s o WDT 4.5s),
/// retorna inmediatamente a `exec_elf_request()` ejecutando `AppExecGuard::drop()` sin reiniciar la placa.
#[inline]
pub(super) fn app_checkpoint() {
    timer::app_heartbeat();
    if APP_JMP_ACTIVE.load(Ordering::Acquire) && timer::app_abort_reason() != timer::ABORT_NONE {
        APP_JMP_ACTIVE.store(false, Ordering::Release);
        app_guard::abort_to_exec(PIZZA_ERR_TIMEOUT);
    }
}

/// Guardia RAII que activa el contexto de ejecución de un binario `/bin` sobre `Kernel`.
/// Al hacer `Drop`, desarma `MWDT0` y triggers HW, restaura `mtvec`, drena Core 1, aborta HTTP/audio,
/// libera y resetea pines GPIO, cierra `fd`/sockets/dispositivos, resetea arena PSRAM y sale de `ActiveView::App`.
pub struct AppExecGuard {
    _private: (),
}

impl AppExecGuard {
    pub fn enter(kernel: &mut Kernel) -> Self {
        app_arena::reset();
        APP_LAST_CORE1_SEQ.store(0, Ordering::Release);
        KERNEL_IN_USE.store(false, Ordering::Release);
        ACTIVE_KERNEL.store((kernel as *mut Kernel) as usize, Ordering::Release);
        runtime::exec::set_active(true);
        let _ = usb_rx::take_rescue_pending();
        let _ = gpio_irq::take_power_button();
        timer::clear_usb_rescue_timer();
        timer::app_wdt_arm();
        Self { _private: () }
    }
}

impl Drop for AppExecGuard {
    fn drop(&mut self) {
        APP_JMP_ACTIVE.store(false, Ordering::Release);
        timer::app_wdt_disarm();
        app_guard::disarm_app_guards();

        // Drenar cualquier trabajo enviado a Core 1 antes de desmontar APP_CODE / APP_HEAP
        if APP_LAST_CORE1_SEQ.swap(0, Ordering::AcqRel) != 0 && !smp::drain_app_jobs(500) {
            console::error!(
                "smp",
                "Core 1 no respondio en 500 ms tras salir de '/bin' — reiniciando SoC para evitar corrupcion"
            );
            system::reboot();
        }

        let _ = usb_rx::take_rescue_pending();
        let _ = gpio_irq::take_power_button();
        timer::clear_usb_rescue_timer();

        // Abortar descargas HTTP/streaming en curso, cerrar sockets, FDs y detener audio
        let _ = emit_and_dispatch(Event::Net(NetCommand::AbortWget));
        let _ = emit_and_dispatch(Event::FsStreamAbort);
        let _ = dispatch_sock_op(SockOp::CloseAll);
        if let Some(fs) = critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs)) {
            (fs.close_all)();
        }
        let _ = emit_and_dispatch(Event::Audio(AudioCommand::Stop));
        close_all_devices();
        release_all_app_pins();
        if runtime::display::is_app_active() {
            let _ = emit_and_dispatch(Event::Compositor(CompositorCommand::ExitApp));
        }

        set_app_mem_map(AppMemMap::empty());
        app_arena::reset();
        runtime::exec::set_active(false);
        KERNEL_IN_USE.store(false, Ordering::Release);
        ACTIVE_KERNEL.store(0, Ordering::Release);
    }
}

pub(super) fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> Option<R> {
    if smp::hart_id() != 0 {
        return None;
    }
    let ptr = ACTIVE_KERNEL.load(Ordering::Acquire) as *mut Kernel;
    if ptr.is_null() {
        return None;
    }
    if KERNEL_IN_USE.swap(true, Ordering::AcqRel) {
        return None;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            KERNEL_IN_USE.store(false, Ordering::Release);
        }
    }
    let _busy = BusyGuard;
    Some(f(unsafe { &mut *ptr }))
}

pub(super) fn emit_and_dispatch(ev: Event) -> i32 {
    match with_kernel(|k| {
        k.dispatch_immediate(ev);
    }) {
        Some(()) => PIZZA_OK,
        None => PIZZA_ERR_NOT_READY,
    }
}

// ---------------------------------------------------------------------------
// Validadores estrictos de punteros y slices C en la frontera ABI
// ---------------------------------------------------------------------------

pub(super) unsafe fn slice_from_c<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if !validate_app_range(ptr as usize, len, 1, false) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr, len) })
}

pub(super) unsafe fn slice_mut_from_c<'a>(ptr: *mut u8, len: usize) -> Option<&'a mut [u8]> {
    if len == 0 {
        return Some(&mut []);
    }
    if !validate_app_range(ptr as usize, len, 1, true) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(ptr, len) })
}

pub(super) unsafe fn typed_mut_from_c<'a, T>(ptr: *mut T) -> Option<&'a mut T> {
    if !validate_app_range(ptr as usize, size_of::<T>(), align_of::<T>(), true) {
        return None;
    }
    Some(unsafe { &mut *ptr })
}

pub(super) unsafe fn opt_typed_mut_from_c<'a, T>(ptr: *mut T) -> Result<Option<&'a mut T>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    match unsafe { typed_mut_from_c(ptr) } {
        Some(r) => Ok(Some(r)),
        None => Err(()),
    }
}

pub(super) unsafe fn typed_slice_from_c<'a, T>(ptr: *const T, count: usize) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    let byte_len = count.checked_mul(size_of::<T>())?;
    if !validate_app_range(ptr as usize, byte_len, align_of::<T>(), false) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(ptr, count) })
}

#[inline]
pub(super) fn abi_i32(f: impl FnOnce() -> i32) -> i32 {
    app_guard::enter_kernel_abi(f).unwrap_or(PIZZA_ERR_NO_PERM)
}

#[inline]
pub(super) fn abi_unit(f: impl FnOnce()) {
    let _ = app_guard::enter_kernel_abi(f);
}

/// Ejecuta un binario ELF32 RISC-V previamente cargado en `MEDIA_RAW`, bajo `AppExecGuard`
/// con pila aislada en `.bss`, `argv` copiado al tope de `APP_STACK`, watchpoint hardware (`tselect=1`),
/// manejador de excepciones síncronas recuperable (`mtvec`) y preempción hardware (`tselect=2`).
pub fn exec_elf_request(kernel: &mut Kernel, req: runtime::ExecRequest) {
    let name = req.name_str();
    let Some(raw_bytes) = (unsafe { psram::slice_at(req.raw_offset, req.raw_len) }) else {
        console::warn!("exec", "PSRAM no disponible para cargar '/bin/{}'", name);
        return;
    };

    let loaded = match elf::load_elf32_riscv(raw_bytes) {
        Ok(l) => l,
        Err(e) => {
            console::warn!("exec", "ELF invalido '/bin/{}': {:?}", name, e);
            return;
        }
    };

    // Parsear argv[0..argc] en buffers temporales antes de copiarlos al tope de APP_STACK (listo para U-mode PMP)
    const MAX_ARGV: usize = 16;
    let mut str_pool = [0u8; 340];
    let mut arg_offsets = [0usize; MAX_ARGV];

    let n0 = name.len().min(64);
    str_pool[..n0].copy_from_slice(&name.as_bytes()[..n0]);
    str_pool[n0] = 0;
    arg_offsets[0] = 0;
    let mut pool_pos: usize = n0 + 1;

    let mut argc: usize = 1;
    let raw_args = req.args_str().as_bytes();
    let mut i = 0usize;
    while i < raw_args.len() && argc < MAX_ARGV {
        while i < raw_args.len() && raw_args[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= raw_args.len() {
            break;
        }
        let quote = if raw_args[i] == b'"' || raw_args[i] == b'\'' {
            let q = raw_args[i];
            i += 1;
            Some(q)
        } else {
            None
        };
        let start_pool = pool_pos;
        while i < raw_args.len() {
            let b = raw_args[i];
            if let Some(q) = quote {
                if b == q {
                    i += 1;
                    break;
                }
            } else if b.is_ascii_whitespace() {
                break;
            }
            if pool_pos + 1 < str_pool.len() {
                str_pool[pool_pos] = b;
                pool_pos += 1;
            }
            i += 1;
        }
        if pool_pos < str_pool.len() {
            str_pool[pool_pos] = 0;
            pool_pos += 1;
            arg_offsets[argc] = start_pool;
            argc += 1;
        } else {
            break;
        }
    }

    // Pintar stack aislado de 24 KiB en `.bss` con canary y colocar bloque `argv` en su extremo superior
    let (stack_base, stack_end, app_sp_top, argv_ptr_addr, usable_words) = unsafe {
        let base = (&raw mut APP_STACK.words) as *mut u32;
        for idx in 0..APP_STACK_WORDS {
            core::ptr::write_volatile(base.add(idx), APP_STACK_CANARY);
        }
        let s_base = base as usize;
        let s_end = base.add(APP_STACK_WORDS) as usize;

        // Bloque de cadenas NUL-terminadas al tope de APP_STACK (alineado a 4 B)
        let str_bytes_aligned = (pool_pos + 3) & !3usize;
        let str_dst_addr = (s_end - str_bytes_aligned) & !3usize;
        core::ptr::copy_nonoverlapping(str_pool.as_ptr(), str_dst_addr as *mut u8, pool_pos);

        // Tabla de punteros `argv[0..=argc]` (con terminador NULL POSIX) debajo de las cadenas
        let argv_slots = argc + 1;
        let argv_bytes = argv_slots * size_of::<*const u8>();
        let argv_addr = (str_dst_addr - argv_bytes) & !3usize;
        let argv_tbl = argv_addr as *mut *const u8;
        for idx in 0..argc {
            core::ptr::write(argv_tbl.add(idx), (str_dst_addr + arg_offsets[idx]) as *const u8);
        }
        core::ptr::write(argv_tbl.add(argc), core::ptr::null());

        // `app_sp_top` alineado a 16 B estrictamente debajo del bloque `argv`
        let sp_top = argv_addr & !0xFusize;
        let usable_w = (sp_top - s_base) / 4;
        (s_base, s_end, sp_top, argv_addr, usable_w)
    };

    let code_base = psram::app_arena::code_base();
    let heap_base = psram::app_arena::heap_base();
    let pbase = psram::base();
    let shadow_fb_base = if pbase != 0 {
        pbase + psram::map::APP_SHADOW_FB_OFFSET
    } else {
        0
    };
    let vdso_base = vdso::page_base();
    let vdso_size = vdso::page_size();
    if (vdso_base & (vdso::VDSO_PAGE_SIZE - 1)) != 0 || vdso_size != vdso::VDSO_PAGE_SIZE {
        console::error!(
            "exec",
            "vDSO desalineado (base=0x{:08X}, size={}) — abortando ejecucion",
            vdso_base,
            vdso_size,
        );
        return;
    }

    // Registrar los despachadores `ecall` de Core 0 y Core 1 antes de pasar a U-mode
    vdso::init();

    let rw_min = if loaded.rw_min < loaded.rw_max {
        loaded.rw_min
    } else {
        loaded.load_min
    };
    let rw_max = if loaded.rw_min < loaded.rw_max {
        loaded.rw_max
    } else {
        loaded.load_max
    };

    set_app_mem_map(AppMemMap {
        active: true,
        load_min: loaded.load_min,
        load_max: loaded.load_max,
        exec_min: loaded.exec_min,
        exec_max: loaded.exec_max,
        rw_min,
        rw_max,
        stack_guard_end: stack_base + APP_STACK_GUARD_BYTES,
        stack_usable_top: app_sp_top,
        stack_end,
    });

    let pmp_regions = app_guard::UmodePmpRegions {
        load_min: loaded.load_min,
        load_max: loaded.load_max,
        ro_min: loaded.ro_min,
        ro_max: loaded.ro_max,
        rw_min: loaded.rw_min,
        rw_max: loaded.rw_max,
        has_wx_split: loaded.has_wx_split,
        heap_base,
        heap_size: psram::map::APP_HEAP_MAX,
        stack_guard_end: stack_base + APP_STACK_GUARD_BYTES,
        stack_end,
        vdso_base,
        vdso_size,
        shadow_fb_base,
        shadow_fb_size: 2 * 1024 * 1024, // 2 MiB exacto NAPOT (24..26 MiB en PSRAM)
    };

    let wp_armed = app_guard::arm_umode_guards(
        &pmp_regions,
        stack_base,
        APP_STACK_GUARD_BYTES,
        code_base,
        psram::map::APP_CODE_MAX,
    );

    console::info!(
        "exec",
        "Ejecutando '/bin/{}' en U-mode + PMP (argc={}, entry=0x{:08X}, segs={}, 0x{:08X}..0x{:08X}, {} B, W^X={}, wp={})",
        name,
        argc,
        loaded.entry_addr,
        loaded.segments,
        loaded.load_min,
        loaded.load_max,
        loaded.load_max.saturating_sub(loaded.load_min),
        if loaded.has_wx_split { "SI" } else { "NO" },
        if wp_armed { "HW" } else { "SW" },
    );

    let t0 = system::uptime_ms();
    let guard = AppExecGuard::enter(kernel);
    APP_JMP_ACTIVE.store(true, Ordering::Release);
    let rc = unsafe {
        app_guard::run_umode_trampoline(
            loaded.entry_addr,
            root_api() as usize,
            argc as i32,
            argv_ptr_addr,
            app_sp_top,
            vdso::exit_trampoline_addr(),
        )
    };
    APP_JMP_ACTIVE.store(false, Ordering::Release);
    let abort_reason = timer::app_abort_reason();
    let fault_info = app_guard::take_fault_info();
    // `drop(guard)` desarma `tselect=1`, restaura `mtvec`/`mtvt`/PMP ROM, preempciona y drena Core 1 y libera todos los recursos
    drop(guard);
    log_pending_core1_fault(name);

    // Medir pico real de stack debajo del bloque `argv` y verificar la zona roja (256 B inferiores)
    let first_dirty = unsafe {
        let base = (&raw const APP_STACK.words) as *const u32;
        let mut idx = usable_words;
        for w in 0..usable_words {
            if core::ptr::read_volatile(base.add(w)) != APP_STACK_CANARY {
                idx = w;
                break;
            }
        }
        idx
    };
    let stack_total = usable_words * 4;
    let stack_peak = usable_words.saturating_sub(first_dirty) * 4;
    let elapsed_ms = system::uptime_ms().saturating_sub(t0);

    if first_dirty < APP_STACK_GUARD_WORDS {
        console::warn!(
            "exec",
            "ALERTA STACK CANARY: '/bin/{}' toco la zona roja ({}/{} B)!",
            name,
            stack_peak,
            stack_total,
        );
    }

    if abort_reason != timer::ABORT_NONE {
        let why = match abort_reason {
            timer::ABORT_WATCHDOG => "watchdog (>4.5 s sin cooperar)",
            timer::ABORT_USB => "rescate COM4 (3x Ctrl+C)",
            timer::ABORT_POWER => "boton POWER (>=1.5 s)",
            _ => "desconocido",
        };
        if let Some(f) = fault_info {
            console::warn!(
                "exec",
                "'/bin/{}' abortado por preempción HW sin reiniciar (motivo: {}, PC=0x{:08X}, SP=0x{:08X}, {} ms, stack={}/{} B)",
                name,
                why,
                f.mepc,
                f.sp,
                elapsed_ms,
                stack_peak,
                stack_total,
            );
        } else {
            console::warn!(
                "exec",
                "'/bin/{}' abortado limpiamente sin reiniciar (motivo: {}, {} ms, stack={}/{} B)",
                name,
                why,
                elapsed_ms,
                stack_peak,
                stack_total,
            );
        }
    } else if let Some(f) = fault_info {
        let cause = f.mcause & 0xFFF;
        let is_stack_guard = matches!(cause, 3 | 5 | 7)
            && (f.mtval as usize) >= stack_base
            && (f.mtval as usize) < stack_base + APP_STACK_GUARD_BYTES;
        if is_stack_guard {
            console::error!(
                "exec",
                "FAULT STACK OVERFLOW (PMP/Watchpoint, mcause={}) en '/bin/{}' — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X} ({} ms)",
                cause,
                name,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
                elapsed_ms,
            );
        } else {
            console::error!(
                "exec",
                "FAULT U-MODE ({}, mcause={}) en '/bin/{}' — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X} ({} ms)",
                app_guard::exception_name(f.mcause),
                cause,
                name,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
                elapsed_ms,
            );
        }
    } else {
        console::info!(
            "exec",
            "'/bin/{}' termino con codigo {} ({} ms, stack={}/{} B)",
            name,
            rc,
            elapsed_ms,
            stack_peak,
            stack_total,
        );
    }
}
