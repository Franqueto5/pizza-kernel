//! Guardia de bajo nivel en `platform` para aislamiento por hardware en **RISC-V U-mode**
//! con **16 entradas PMP**, intercambio de pila CLIC (`mscratchcsw` en `mtvec` y `mtvt`),
//! despachador `ecall` para página vDSO (4 KiB `-R-X`), triggers hardware (`tselect 1, 2`)
//! y guardia recuperable para trabajos de usuario en Core 1 (`ESP32-P4 v1.3`, RV32IMAFC).
//!
//! **Mapa PMP de Core 0 durante ejecución de `/bin` en U-mode (Fase 33):**
//! - `pmp00..02`: bloqueadas (`L=1`) por la ROM de arranque (preservadas intactas).
//! - `pmp03..04`: `TOR -R-X` sobre segmentos no escribibles (`APP_CODE` `.text`/`.rodata`, W^X)
//!                o `TOR -RWX` para ELFs heredados de un solo segmento.
//! - `pmp05..06`: `TOR -RW-` sobre segmentos escribibles (`APP_CODE` `.data`/`.bss`, NX).
//! - `pmp07`:     `NAPOT -RW-` sobre `APP_HEAP` (`2 MiB`, `0x4860_0000..0x4880_0000`, NX).
//! - `pmp08..09`: `TOR -RW-` sobre `APP_STACK` útil (`[stack_base+256 .. stack_end)`, NX;
//!                los 256 B inferiores quedan sin acceso en PMP + watchpoint `tselect=1`).
//! - `pmp10`:     `NAPOT -R-X` sobre página vDSO de 4 KiB (`PIZZA_VDSO_START`).
//! - `pmp11`:     `NAPOT -RW-` dinámico sobre `APP_SHADOW_FB` (`2 MiB`, habilitado solo tras `disp->acquire()`).
//! - `pmp12`:     `NAPOT ----` (DENY-ALL, `L=0`) sobre `0x5000_0000..0x5010_0000` (anula `pmp13`
//!                en U-mode por prioridad de índice, sin restringir al kernel en M-mode).
//! - `pmp13`:     bloqueada (`L=1`) por la ROM (`0x5000_0000..0x5010_0000`, preservada).
//! - `pmp14..15`: `OFF` (2 entradas libres de reserva).

#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use crate::platform::{console, smp, system};

/// Código de retorno interno entregado por `pizza_app_fault_unwind` cuando ocurre un fallo síncrono,
/// violación PMP o preempción por trigger hardware.
pub const APP_RC_FAULT: i32 = -11;

/// ID reservado de syscall vDSO para retorno limpio de `pizza_main` desde U-mode (`pizza_vdso_exit`).
pub const SYSCALL_EXIT: u32 = 70;

/// Argumentos `a0..a7` empaquetados por `pizza_app_trap_entry` al despachar un `ecall` de U-mode.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SyscallArgs {
    pub regs: [usize; 8],
}

/// Firma del router de syscalls ABI v1 (registrado por `src/abi/vdso.rs`).
pub type SyscallHandlerFn = extern "C" fn(id: u32, args: *const SyscallArgs) -> u64;

/// Firma del router de syscalls seguros en Core 1 (`uptime_*`, `alloc`, `arena_*`, `hart_id`).
pub type Core1SyscallHandlerFn = extern "C" fn(id: u32, a0: usize, a1: usize) -> u64;

/// Parámetros de memoria de la app para programar las regiones PMP de U-mode.
#[derive(Clone, Copy)]
pub struct UmodePmpRegions {
    pub load_min: usize,
    pub load_max: usize,
    pub ro_min: usize,
    pub ro_max: usize,
    pub rw_min: usize,
    pub rw_max: usize,
    pub has_wx_split: bool,
    pub heap_base: usize,
    pub heap_size: usize,
    pub stack_guard_end: usize,
    pub stack_end: usize,
    pub vdso_base: usize,
    pub vdso_size: usize,
    pub shadow_fb_base: usize,
    pub shadow_fb_size: usize,
}

/// Registro capturado por `pizza_app_trap_entry` ante una excepción síncrona en U-mode.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct AppFaultInfo {
    pub valid: u32,
    pub mcause: u32,
    pub mepc: u32,
    pub mtval: u32,
    pub sp: u32,
    pub ra: u32,
    pub mstatus: u32,
}

impl AppFaultInfo {
    pub const fn empty() -> Self {
        Self {
            valid: 0,
            mcause: 0,
            mepc: 0,
            mtval: 0,
            sp: 0,
            ra: 0,
            mstatus: 0,
        }
    }
}

/// Contexto completo callee-saved + punteros de runtime del kernel en Core 0.
#[repr(C, align(16))]
pub struct AppJmpBuf {
    pub regs: [usize; 16], // 0:ra, 4:sp, 8:gp, 12:tp, 16..60:s0..s11
    pub fcsr: u32,         // 64: fcsr
    pub _pad0: u32,        // 68
    pub fregs: [u32; 12],  // 72..116: fs0..fs11
    pub _pad1: [u32; 2],   // 120..124 -> 128 B
}

impl AppJmpBuf {
    const fn empty() -> Self {
        Self {
            regs: [0; 16],
            fcsr: 0,
            _pad0: 0,
            fregs: [0; 12],
            _pad1: [0; 2],
        }
    }
}

/// Snapshot de las entradas PMP desbloqueadas de la ROM para restaurarlas al salir de `/bin`.
#[derive(Clone, Copy)]
struct SavedPmp {
    valid: bool,
    cfg: [u32; 4],
    addr: [u32; 16],
}

impl SavedPmp {
    const fn empty() -> Self {
        Self {
            valid: false,
            cfg: [0; 4],
            addr: [0; 16],
        }
    }
}

const _: () = {
    assert!(core::mem::size_of::<AppJmpBuf>() == 128);
    assert!(core::mem::offset_of!(AppJmpBuf, fcsr) == 64);
    assert!(core::mem::offset_of!(AppJmpBuf, fregs) == 72);
    assert!(core::mem::size_of::<AppFaultInfo>() == 28);
    assert!(core::mem::size_of::<SyscallArgs>() == 32);
};

// Configuración PMP (L = 0: aplica en U-mode, ignorado en M-mode)
const PMP_OFF: u8 = 0x00;
const PMP_TOR_RX: u8 = 0x0D;    // A=TOR (0x08) | R | X
const PMP_TOR_RW: u8 = 0x0B;    // A=TOR (0x08) | R | W
const PMP_TOR_RWX: u8 = 0x0F;   // A=TOR (0x08) | R | W | X
const PMP_NAPOT_RX: u8 = 0x1D;  // A=NAPOT (0x18) | R | X
const PMP_NAPOT_RW: u8 = 0x1B;  // A=NAPOT (0x18) | R | W
const PMP_NAPOT_DENY: u8 = 0x18; // A=NAPOT (0x18) | --- (bloquea en U-mode, ignora en M-mode)

/// Periféricos HP MMIO bloqueados en U-mode vía `pmp12` (anula `pmp13` de la ROM).
const HP_PERIPH_BASE: usize = 0x5000_0000;
const HP_PERIPH_SIZE: usize = 0x0010_0000; // 1 MiB

/// `1` únicamente mientras Core 0 ejecuta instrucciones del binario `/bin` en U-mode.
/// `0` dentro del kernel (incluyendo dentro de syscalls `ecall` y teardown).
#[unsafe(no_mangle)]
pub static PIZZA_APP_IN_USER_CODE: AtomicU8 = AtomicU8::new(0);

#[unsafe(no_mangle)]
pub static mut PIZZA_APP_JMP_BUF: AppJmpBuf = AppJmpBuf::empty();

#[unsafe(no_mangle)]
pub static mut PIZZA_APP_FAULT_INFO: AppFaultInfo = AppFaultInfo::empty();

#[unsafe(no_mangle)]
pub static mut PIZZA_KERNEL_ABI_SP: usize = 0;

#[unsafe(no_mangle)]
pub static mut PIZZA_ORIG_MTVEC: usize = 0;

#[unsafe(no_mangle)]
pub static mut PIZZA_ORIG_MTVT: usize = 0;

#[unsafe(no_mangle)]
pub static mut PIZZA_APP_EXIT_RC: i32 = 0;

#[unsafe(no_mangle)]
pub static PIZZA_SYSCALL_HANDLER: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub static PIZZA_CORE1_SYSCALL_HANDLER: AtomicUsize = AtomicUsize::new(0);

/// Tamaño del stack aislado de usuario para trabajos `IFACE_SMP` en HP Core 1 (8 KiB en `.bss`).
pub const CORE1_APP_STACK_BYTES: usize = 8 * 1024;
/// Zona roja inferior de `CORE1_APP_STACK` (256 B, excluida del PMP + watchpoint `tselect=1`).
pub const CORE1_APP_STACK_GUARD_BYTES: usize = 256;

#[repr(C, align(256))]
struct Core1AppStack {
    words: [u32; CORE1_APP_STACK_BYTES / 4],
}

static mut CORE1_APP_STACK: Core1AppStack = Core1AppStack {
    words: [0; CORE1_APP_STACK_BYTES / 4],
};

#[unsafe(no_mangle)]
pub static mut PIZZA_CORE1_JMP_BUF: AppJmpBuf = AppJmpBuf::empty();

#[unsafe(no_mangle)]
pub static mut PIZZA_CORE1_FAULT_INFO: AppFaultInfo = AppFaultInfo::empty();

#[unsafe(no_mangle)]
pub static mut PIZZA_CORE1_ORIG_MTVEC: usize = 0;

#[unsafe(no_mangle)]
pub static mut PIZZA_CORE1_ORIG_MTVT: usize = 0;

#[unsafe(no_mangle)]
pub static mut PIZZA_CORE1_EXIT_VAL: u32 = 0;

#[unsafe(no_mangle)]
pub static PIZZA_CORE1_USER_ACTIVE: AtomicU8 = AtomicU8::new(0);

static mut SAVED_ROM_PMP: SavedPmp = SavedPmp::empty();
static mut CORE1_SAVED_ROM_PMP: SavedPmp = SavedPmp::empty();
static mut ACTIVE_UMODE_PMP: Option<UmodePmpRegions> = None;
static ACTIVE_UMODE_PMP_READY: AtomicBool = AtomicBool::new(false);
static SHADOW_FB_PMP_ADDR: AtomicUsize = AtomicUsize::new(0);
static SHADOW_FB_ALLOWED: AtomicBool = AtomicBool::new(false);
static APP_TRAP_INSTALLED: AtomicBool = AtomicBool::new(false);
static APP_PREEMPT_READY: AtomicBool = AtomicBool::new(false);
static APP_PREEMPT_ARMED: AtomicBool = AtomicBool::new(false);
static CORE1_PREEMPT_REQ: AtomicBool = AtomicBool::new(false);
static CORE1_PREEMPT_APPLIED: AtomicBool = AtomicBool::new(false);
static CORE1_LAST_FAULT_PREEMPT: AtomicBool = AtomicBool::new(false);
static CORE1_FAULT_SEQ: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

core::arch::global_asm!(
    // -----------------------------------------------------------------------
    // Tabla CLIC `mtvt` de 48 entradas en RAM (.rwtext, 64 B alineado)
    // Todas las IRQs hardware 1..=47 pasan por `pizza_umode_irq_entry` con `mscratchcsw`.
    // -----------------------------------------------------------------------
    ".section .rwtext.pizza_app_trap, \"ax\", @progbits",
    ".balign 64",
    ".globl PIZZA_UMODE_MTVT",
    "PIZZA_UMODE_MTVT:",
    "    .word 0",
    "    .rept 47",
    "    .word pizza_umode_irq_entry",
    "    .endr",

    // Entrada única de interrupciones CLIC mientras corre una app en U-mode:
    // - Si llegó desde U-mode (`mcause.MPP == 0`): `csrrw sp, 0x348, sp` conmuta a kernel stack.
    // - Si llegó desde M-mode (IRQ anidada o syscall, `mcause.MPP == 3`): `mscratchcsw` es NO-OP.
    ".balign 4",
    ".globl pizza_umode_irq_entry",
    "pizza_umode_irq_entry:",
    "    csrrw sp, 0x348, sp",
    "    addi  sp, sp, -80",
    "    sw    ra,  0(sp)",
    "    sw    t0,  4(sp)",
    "    sw    t1,  8(sp)",
    "    sw    t2, 12(sp)",
    "    sw    t3, 16(sp)",
    "    sw    t4, 20(sp)",
    "    sw    t5, 24(sp)",
    "    sw    t6, 28(sp)",
    "    sw    a0, 32(sp)",
    "    sw    a1, 36(sp)",
    "    sw    a2, 40(sp)",
    "    sw    a3, 44(sp)",
    "    sw    a4, 48(sp)",
    "    sw    a5, 52(sp)",
    "    sw    a6, 56(sp)",
    "    sw    a7, 60(sp)",
    "    sw    gp, 64(sp)",
    "    sw    tp, 68(sp)",
    "    la    t0, PIZZA_APP_JMP_BUF",
    "    lw    gp,  8(t0)",
    "    lw    tp, 12(t0)",
    "    csrr  a0, mcause",
    "    slli  a0, a0, 20",
    "    srli  a0, a0, 20",
    "    call  handle_interrupts",
    "    lw    ra,  0(sp)",
    "    lw    t0,  4(sp)",
    "    lw    t1,  8(sp)",
    "    lw    t2, 12(sp)",
    "    lw    t3, 16(sp)",
    "    lw    t4, 20(sp)",
    "    lw    t5, 24(sp)",
    "    lw    t6, 28(sp)",
    "    lw    a0, 32(sp)",
    "    lw    a1, 36(sp)",
    "    lw    a2, 40(sp)",
    "    lw    a3, 44(sp)",
    "    lw    a4, 48(sp)",
    "    lw    a5, 52(sp)",
    "    lw    a6, 56(sp)",
    "    lw    a7, 60(sp)",
    "    lw    gp, 64(sp)",
    "    lw    tp, 68(sp)",
    "    addi  sp, sp, 80",
    "    csrrw sp, 0x348, sp",
    "    mret",

    // -----------------------------------------------------------------------
    // Entrada de excepciones síncronas (`mtvec` en modo CLIC `0b11`, 64 B alineado)
    // Despacha: (1) `ecall` de U-mode (ABI v1 vDSO y SYSCALL_EXIT=70),
    //           (2) Fallos CPU / PMP / Watchpoint / Preempción de U-mode (recuperable sin reboot),
    //           (3) Fallos del kernel M-mode -> delega intacto a `_start_trap` de esp-hal.
    // -----------------------------------------------------------------------
    ".balign 64",
    ".globl pizza_app_trap_entry",
    "pizza_app_trap_entry:",
    "    csrrw sp, 0x348, sp",                  // U->M: sp = kernel_sp, mscratch = user_sp; M->M: NO-OP
    "    addi  sp, sp, -16",
    "    sw    t0,  0(sp)",
    "    sw    t1,  4(sp)",
    "    csrr  t0, mcause",
    "    bltz  t0, .Lpizza_trap_nonvec_irq",    // bit 31 == 1 -> IRQ no vectorizada
    "    la    t1, PIZZA_APP_IN_USER_CODE",
    "    lbu   t1, 0(t1)",
    "    beqz  t1, .Lpizza_trap_kernel_fallback", // fallo en código del kernel -> panic esp-hal
    "    slli  t1, t0, 20",
    "    srli  t1, t1, 20",
    "    li    t0, 8",                          // mcause == 8 -> UserEnvCall (`ecall`)
    "    beq   t1, t0, .Lpizza_trap_user_ecall",

    // --- Fallo síncrono / Violación PMP / Watchpoint / Preempción en U-mode ---
    "    la    t0, PIZZA_APP_IN_USER_CODE",
    "    sb    zero, 0(t0)",
    // Desarmar triggers 1 y 2 sin tocar trigger 0 (`esp-hal`)
    "    li    t0, 1",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 1f",
    "    csrw  tdata1, zero",
    "1:",
    "    li    t0, 2",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 2f",
    "    csrw  tdata1, zero",
    "2:",
    // Guardar diagnóstico completo (el sp real de usuario está en mscratch)
    "    la    t0, PIZZA_APP_FAULT_INFO",
    "    li    t1, 1",
    "    sw    t1,  0(t0)",
    "    csrr  t1, mcause",
    "    sw    t1,  4(t0)",
    "    csrr  t1, mepc",
    "    sw    t1,  8(t0)",
    "    csrr  t1, mtval",
    "    sw    t1, 12(t0)",
    "    csrr  t1, mscratch",
    "    sw    t1, 16(t0)",                     // user sp real
    "    sw    ra, 20(t0)",                     // user ra real
    "    csrr  t1, mstatus",
    "    sw    t1, 24(t0)",
    // Restaurar mtvec y mtvt originales del kernel antes de mret
    "    la    t0, PIZZA_ORIG_MTVEC",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 3f",
    "    csrw  mtvec, t1",
    "3:",
    "    la    t0, PIZZA_ORIG_MTVT",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 4f",
    "    csrw  0x307, t1",
    "4:",
    "    la    t0, pizza_app_fault_unwind",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",                   // limpiar mpil/minhv antes de mret
    "    li    t1, 0x1880",                     // MPP=0b11 (M-mode) | MPIE=1
    "    csrs  mstatus, t1",
    "    li    t1, 0x88",                       // tcontrol mte=1, mpte=1
    "    csrw  tcontrol, t1",
    "    mret",

    // --- Camino rápido: User ECALL (ABI v1 vDSO) ---
    ".Lpizza_trap_user_ecall:",
    "    lw    t0, 0(sp)",                      // t0 = syscall_id
    "    li    t1, 70",                         // SYSCALL_EXIT (`pizza_vdso_exit`)
    "    beq   t0, t1, .Lpizza_trap_user_exit",
    // Expandir frame a 64 B (ya restamos 16 B, restamos 48 B más):
    //   0..32: SyscallArgs { regs: [a0..a7] }
    //   32: user_sp | 36: user_mepc_next | 40: user_ra | 44: user_gp | 48: user_tp
    "    addi  sp, sp, -48",
    "    sw    a0,  0(sp)",
    "    sw    a1,  4(sp)",
    "    sw    a2,  8(sp)",
    "    sw    a3, 12(sp)",
    "    sw    a4, 16(sp)",
    "    sw    a5, 20(sp)",
    "    sw    a6, 24(sp)",
    "    sw    a7, 28(sp)",
    "    csrr  t1, mscratch",
    "    sw    t1, 32(sp)",
    "    csrr  t1, mepc",
    "    addi  t1, t1, 4",                      // saltar `ecall` (32-bit) hacia `ret` del vDSO
    "    sw    t1, 36(sp)",
    "    sw    ra, 40(sp)",
    "    sw    gp, 44(sp)",
    "    sw    tp, 48(sp)",
    "    la    t1, PIZZA_APP_IN_USER_CODE",
    "    sb    zero, 0(t1)",
    "    la    t1, PIZZA_APP_JMP_BUF",
    "    lw    gp,  8(t1)",
    "    lw    tp, 12(t1)",
    "    li    t1, 0x88",                       // mantener tcontrol mte=1 & mpte=1 en kernel y tras mret
    "    csrw  tcontrol, t1",
    "    csrsi mstatus, 8",                     // habilitar IRQs locales durante el syscall
    "    mv    a0, t0",                         // arg0 = syscall_id
    "    mv    a1, sp",                         // arg1 = &SyscallArgs
    "    la    t1, PIZZA_SYSCALL_HANDLER",
    "    lw    t1, 0(t1)",
    "    beqz  t1, .Lpizza_syscall_no_handler",
    "    jalr  ra, t1, 0",
    "    j     .Lpizza_syscall_return",
    ".Lpizza_syscall_no_handler:",
    "    li    a0, -8",                         // PIZZA_ERR_UNSUPPORTED
    "    li    a1, 0",
    ".Lpizza_syscall_return:",
    "    csrci mstatus, 8",
    "    lw    t0, 36(sp)",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",                   // limpiar mpil/minhv de posibles IRQs durante el syscall
    "    li    t0, 0x1800",
    "    csrc  mstatus, t0",                    // MPP = 0b00 (U-mode)
    "    li    t0, 0x80",
    "    csrs  mstatus, t0",                    // MPIE = 1
    "    li    t0, 0x88",
    "    csrw  tcontrol, t0",                   // preservar mte=1, mpte=1
    "    lw    ra, 40(sp)",
    "    lw    gp, 44(sp)",
    "    lw    tp, 48(sp)",
    "    lw    t1, 32(sp)",                     // user_sp
    "    addi  sp, sp, 64",                     // sp == PIZZA_KERNEL_ABI_SP exacto
    "    csrw  mscratch, sp",                   // refrescar mscratch para próximo trap/IRQ
    "    la    t0, PIZZA_APP_IN_USER_CODE",
    "    li    t2, 1",
    "    sb    t2, 0(t0)",
    "    mv    sp, t1",
    "    mret",

    // --- Retorno normal de `pizza_main` desde U-mode (`pizza_vdso_exit`, SYSCALL_EXIT=70) ---
    ".Lpizza_trap_user_exit:",
    "    la    t0, PIZZA_APP_IN_USER_CODE",
    "    sb    zero, 0(t0)",
    "    la    t0, PIZZA_APP_EXIT_RC",
    "    sw    a0, 0(t0)",
    "    li    t0, 1",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 5f",
    "    csrw  tdata1, zero",
    "5:",
    "    li    t0, 2",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 6f",
    "    csrw  tdata1, zero",
    "6:",
    "    la    t0, PIZZA_ORIG_MTVEC",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 7f",
    "    csrw  mtvec, t1",
    "7:",
    "    la    t0, PIZZA_ORIG_MTVT",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 8f",
    "    csrw  0x307, t1",
    "8:",
    "    la    t0, pizza_app_exit_unwind",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",                   // limpiar mpil/minhv antes de mret
    "    li    t1, 0x1880",                     // MPP=0b11 (M-mode) | MPIE=1
    "    csrs  mstatus, t1",
    "    li    t1, 0x88",
    "    csrw  tcontrol, t1",
    "    mret",

    ".Lpizza_trap_nonvec_irq:",
    "    lw    t0, 0(sp)",
    "    lw    t1, 4(sp)",
    "    addi  sp, sp, 16",
    "    csrrw sp, 0x348, sp",
    "    j     pizza_umode_irq_entry",

    ".Lpizza_trap_kernel_fallback:",
    "    lw    t0, 0(sp)",
    "    lw    t1, 4(sp)",
    "    addi  sp, sp, 16",
    "    j     _start_trap",

    // Stubs M-mode tras mret desde fallo/preempción o salida normal de U-mode
    ".balign 4",
    ".globl pizza_app_fault_unwind",
    "pizza_app_fault_unwind:",
    "    li    a0, -11",                        // APP_RC_FAULT
    "    j     pizza_app_abort_jump",

    ".balign 4",
    ".globl pizza_app_exit_unwind",
    "pizza_app_exit_unwind:",
    "    la    t0, PIZZA_APP_EXIT_RC",
    "    lw    a0, 0(t0)",
    "    j     pizza_app_abort_jump",

    // Trap temporal de 1 instrucción para sondear CSRs opcionales (`mscratchcsw`) sin panic
    ".balign 64",
    ".globl pizza_probe_trap_entry",
    "pizza_probe_trap_entry:",
    "    csrw  mscratch, t0",
    "    csrr  t0, mepc",
    "    addi  t0, t0, 4",
    "    csrw  mepc, t0",
    "    csrr  t0, mscratch",
    "    li    a0, 0",
    "    li    a1, 0",
    "    mret",

    // -----------------------------------------------------------------------
    // Trampolín principal de entrada a U-mode por hardware (`mret`)
    // fn(entry: usize, vdso_api: usize, argc: i32, argv: usize, app_sp_top: usize, exit_ra: usize) -> i32
    // -----------------------------------------------------------------------
    ".balign 4",
    ".globl pizza_app_exec_trampoline",
    "pizza_app_exec_trampoline:",
    "    la    t0, PIZZA_APP_JMP_BUF",
    "    sw    ra,   0(t0)",
    "    sw    sp,   4(t0)",
    "    sw    gp,   8(t0)",
    "    sw    tp,  12(t0)",
    "    sw    s0,  16(t0)",
    "    sw    s1,  20(t0)",
    "    sw    s2,  24(t0)",
    "    sw    s3,  28(t0)",
    "    sw    s4,  32(t0)",
    "    sw    s5,  36(t0)",
    "    sw    s6,  40(t0)",
    "    sw    s7,  44(t0)",
    "    sw    s8,  48(t0)",
    "    sw    s9,  52(t0)",
    "    sw    s10, 56(t0)",
    "    sw    s11, 60(t0)",
    "    li    t1, 0x6000",                     // Asegurar mstatus.FS = Dirty
    "    csrs  mstatus, t1",
    "    frcsr t1",
    "    sw    t1,  64(t0)",
    "    fsw   fs0,  72(t0)",
    "    fsw   fs1,  76(t0)",
    "    fsw   fs2,  80(t0)",
    "    fsw   fs3,  84(t0)",
    "    fsw   fs4,  88(t0)",
    "    fsw   fs5,  92(t0)",
    "    fsw   fs6,  96(t0)",
    "    fsw   fs7, 100(t0)",
    "    fsw   fs8, 104(t0)",
    "    fsw   fs9, 108(t0)",
    "    fsw   fs10,112(t0)",
    "    fsw   fs11,116(t0)",
    // Preparar stack del kernel para mscratchcsw (alineado a 16 B, -16 B de resguardo)
    "    addi  t1, sp, -16",
    "    andi  t1, t1, -16",
    "    la    t2, PIZZA_KERNEL_ABI_SP",
    "    sw    t1, 0(t2)",
    // Transición atómica a RISC-V U-mode vía mret
    "    csrci mstatus, 8",
    "    csrw  mscratch, t1",
    "    csrw  mepc, a0",                       // mepc = entry_addr
    "    csrw  mcause, zero",                   // limpiar mpil/minhv
    "    li    t0, 0x1800",
    "    csrc  mstatus, t0",                    // MPP = 0b00 (U-mode)
    "    li    t0, 0x6080",
    "    csrs  mstatus, t0",                    // FS=Dirty | MPIE=1
    "    li    t0, 0x88",
    "    csrw  tcontrol, t0",                   // mte=1 | mpte=1
    "    mv    a0, a1",                         // a0 = PIZZA_VDSO_ROOT
    "    mv    a1, a2",                         // a1 = argc
    "    mv    a2, a3",                         // a2 = argv
    "    mv    sp, a4",                         // sp = app_sp_top
    "    mv    ra, a5",                         // ra = pizza_vdso_exit (en vDSO -R-X)
    "    li    gp, 0",
    "    li    tp, 0",
    "    la    t2, PIZZA_APP_IN_USER_CODE",
    "    li    t0, 1",
    "    sb    t0, 0(t2)",
    "    li    t0, 0",
    "    li    t1, 0",
    "    li    t2, 0",
    "    mret",

    // -----------------------------------------------------------------------
    // Salto de retorno / aborto limpio hacia `exec_elf_request` (`a0 = rc`)
    // -----------------------------------------------------------------------
    ".balign 4",
    ".globl pizza_app_abort_jump",
    "pizza_app_abort_jump:",
    "    csrci mstatus, 8",
    "    la    t2, PIZZA_APP_IN_USER_CODE",
    "    sb    zero, 0(t2)",
    "    la    t0, PIZZA_APP_JMP_BUF",
    "    lw    ra,   0(t0)",
    "    lw    sp,   4(t0)",
    "    lw    gp,   8(t0)",
    "    lw    tp,  12(t0)",
    "    lw    s0,  16(t0)",
    "    lw    s1,  20(t0)",
    "    lw    s2,  24(t0)",
    "    lw    s3,  28(t0)",
    "    lw    s4,  32(t0)",
    "    lw    s5,  36(t0)",
    "    lw    s6,  40(t0)",
    "    lw    s7,  44(t0)",
    "    lw    s8,  48(t0)",
    "    lw    s9,  52(t0)",
    "    lw    s10, 56(t0)",
    "    lw    s11, 60(t0)",
    "    li    t1, 0x6000",
    "    csrs  mstatus, t1",
    "    lw    t1,  64(t0)",
    "    fscsr t1",
    "    flw   fs0,  72(t0)",
    "    flw   fs1,  76(t0)",
    "    flw   fs2,  80(t0)",
    "    flw   fs3,  84(t0)",
    "    flw   fs4,  88(t0)",
    "    flw   fs5,  92(t0)",
    "    flw   fs6,  96(t0)",
    "    flw   fs7, 100(t0)",
    "    flw   fs8, 104(t0)",
    "    flw   fs9, 108(t0)",
    "    flw   fs10,112(t0)",
    "    flw   fs11,116(t0)",
    "    li    t1, 0x88",
    "    csrw  tcontrol, t1",
    "    csrsi mstatus, 8",
    "    ret",

    // -----------------------------------------------------------------------
    // Tabla CLIC `mtvt` de Core 1 (48 entradas en `.rwtext`, 64 B alineado)
    // Conmuta atómicamente `sp <-> mscratch` (0x348) en IRQs recibidas en U-mode de Core 1.
    // -----------------------------------------------------------------------
    ".balign 64",
    ".globl PIZZA_CORE1_UMODE_MTVT",
    "PIZZA_CORE1_UMODE_MTVT:",
    "    .word 0",
    "    .rept 47",
    "    .word pizza_core1_umode_irq_entry",
    "    .endr",

    ".balign 4",
    ".globl pizza_core1_umode_irq_entry",
    "pizza_core1_umode_irq_entry:",
    "    csrrw sp, 0x348, sp",
    "    addi  sp, sp, -80",
    "    sw    ra,  0(sp)",
    "    sw    t0,  4(sp)",
    "    sw    t1,  8(sp)",
    "    sw    t2, 12(sp)",
    "    sw    t3, 16(sp)",
    "    sw    t4, 20(sp)",
    "    sw    t5, 24(sp)",
    "    sw    t6, 28(sp)",
    "    sw    a0, 32(sp)",
    "    sw    a1, 36(sp)",
    "    sw    a2, 40(sp)",
    "    sw    a3, 44(sp)",
    "    sw    a4, 48(sp)",
    "    sw    a5, 52(sp)",
    "    sw    a6, 56(sp)",
    "    sw    a7, 60(sp)",
    "    sw    gp, 64(sp)",
    "    sw    tp, 68(sp)",
    "    la    t0, PIZZA_CORE1_JMP_BUF",
    "    lw    gp,  8(t0)",
    "    lw    tp, 12(t0)",
    "    csrr  a0, mcause",
    "    slli  a0, a0, 20",
    "    srli  a0, a0, 20",
    "    call  handle_interrupts",
    "    lw    ra,  0(sp)",
    "    lw    t0,  4(sp)",
    "    lw    t1,  8(sp)",
    "    lw    t2, 12(sp)",
    "    lw    t3, 16(sp)",
    "    lw    t4, 20(sp)",
    "    lw    t5, 24(sp)",
    "    lw    t6, 28(sp)",
    "    lw    a0, 32(sp)",
    "    lw    a1, 36(sp)",
    "    lw    a2, 40(sp)",
    "    lw    a3, 44(sp)",
    "    lw    a4, 48(sp)",
    "    lw    a5, 52(sp)",
    "    lw    a6, 56(sp)",
    "    lw    a7, 60(sp)",
    "    lw    gp, 64(sp)",
    "    lw    tp, 68(sp)",
    "    addi  sp, sp, 80",
    "    csrrw sp, 0x348, sp",
    "    mret",

    // -----------------------------------------------------------------------
    // Guardia U-mode de HP Core 1 para trabajos `/bin` (`IFACE_SMP`, Fase 34):
    // - `mscratchcsw` (0x348) conmuta atómicamente `CORE1_APP_STACK <-> CORE1_STACK`.
    // - Atiende `ecall` de U-mode (`mcause=8`): `SYSCALL_EXIT=70` (`pizza_vdso_exit`)
    //   y subconjunto lock-free (`uptime_*`, `alloc`, `arena_*`, `hart_id`).
    // - Recupera cualquier fallo PMP/CPU/watchpoint/preempción PMP-NX devolviendo 0.
    // -----------------------------------------------------------------------
    ".balign 64",
    ".globl pizza_core1_trap_entry",
    "pizza_core1_trap_entry:",
    "    csrrw sp, 0x348, sp",
    "    addi  sp, sp, -16",
    "    sw    t0,  0(sp)",
    "    sw    t1,  4(sp)",
    "    csrr  t0, mcause",
    "    bltz  t0, .Lcore1_trap_nonvec_irq",
    "    la    t1, PIZZA_CORE1_USER_ACTIVE",
    "    lbu   t1, 0(t1)",
    "    beqz  t1, .Lcore1_trap_fallback",
    "    slli  t1, t0, 20",
    "    srli  t1, t1, 20",
    "    li    t0, 8",                          // UserEnvCall (`ecall` en U-mode)
    "    beq   t1, t0, .Lcore1_user_ecall",

    // --- Fallo síncrono / Violación PMP / Watchpoint / Preempción PMP-NX en Core 1 U-mode ---
    "    la    t0, PIZZA_CORE1_USER_ACTIVE",
    "    sb    zero, 0(t0)",
    "    li    t0, 1",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 1f",
    "    csrw  tdata1, zero",
    "1:",
    "    la    t0, PIZZA_CORE1_FAULT_INFO",
    "    li    t1, 1",
    "    sw    t1,  0(t0)",
    "    csrr  t1, mcause",
    "    sw    t1,  4(t0)",
    "    csrr  t1, mepc",
    "    sw    t1,  8(t0)",
    "    csrr  t1, mtval",
    "    sw    t1, 12(t0)",
    "    csrr  t1, mscratch",
    "    sw    t1, 16(t0)",                     // Core 1 user sp real
    "    sw    ra, 20(t0)",                     // Core 1 user ra real
    "    csrr  t1, mstatus",
    "    sw    t1, 24(t0)",
    "    la    t0, PIZZA_CORE1_ORIG_MTVEC",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 2f",
    "    csrw  mtvec, t1",
    "2:",
    "    la    t0, PIZZA_CORE1_ORIG_MTVT",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 3f",
    "    csrw  0x307, t1",
    "3:",
    "    la    t0, pizza_core1_fault_unwind",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",
    "    li    t1, 0x1880",                     // MPP=0b11 (M-mode) | MPIE=1
    "    csrs  mstatus, t1",
    "    li    t1, 0x88",
    "    csrw  tcontrol, t1",
    "    mret",

    // --- Camino rápido: User ECALL en Core 1 (`SYSCALL_EXIT=70` o vDSO seguro) ---
    ".Lcore1_user_ecall:",
    "    lw    t0, 0(sp)",                      // t0 = syscall_id del stub vDSO
    "    li    t1, 70",                         // SYSCALL_EXIT (`pizza_vdso_exit`)
    "    beq   t0, t1, .Lcore1_user_exit",
    "    addi  sp, sp, -48",                    // total 64 B sobre CORE1_STACK
    "    sw    a2,  0(sp)",
    "    sw    a3,  4(sp)",
    "    sw    a4,  8(sp)",
    "    sw    a5, 12(sp)",
    "    sw    a6, 16(sp)",
    "    sw    a7, 20(sp)",
    "    csrr  t1, mscratch",
    "    sw    t1, 24(sp)",                     // user_sp
    "    csrr  t1, mepc",
    "    addi  t1, t1, 4",
    "    sw    t1, 28(sp)",                     // mepc + 4 (`ret` del vDSO)
    "    sw    ra, 32(sp)",
    "    sw    gp, 36(sp)",
    "    sw    tp, 40(sp)",
    "    la    t1, PIZZA_CORE1_USER_ACTIVE",
    "    sb    zero, 0(t1)",
    "    mv    a2, a1",                         // arg2 = user a1
    "    mv    a1, a0",                         // arg1 = user a0
    "    mv    a0, t0",                         // arg0 = syscall_id
    "    la    t1, PIZZA_CORE1_JMP_BUF",
    "    lw    gp,  8(t1)",
    "    lw    tp, 12(t1)",
    "    la    t1, PIZZA_CORE1_SYSCALL_HANDLER",
    "    lw    t1, 0(t1)",
    "    beqz  t1, .Lcore1_ecall_nop",
    "    jalr  ra, t1, 0",
    "    j     .Lcore1_ecall_ret",
    ".Lcore1_ecall_nop:",
    "    li    a0, -3",                         // PIZZA_ERR_NO_PERM
    "    li    a1, 0",
    ".Lcore1_ecall_ret:",
    "    lw    t0, 28(sp)",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",
    "    li    t0, 0x1800",
    "    csrc  mstatus, t0",                    // MPP = 0b00 (U-mode)
    "    li    t0, 0x80",
    "    csrs  mstatus, t0",                    // MPIE = 1
    "    li    t0, 0x88",
    "    csrw  tcontrol, t0",
    "    lw    a2,  0(sp)",
    "    lw    a3,  4(sp)",
    "    lw    a4,  8(sp)",
    "    lw    a5, 12(sp)",
    "    lw    a6, 16(sp)",
    "    lw    a7, 20(sp)",
    "    lw    ra, 32(sp)",
    "    lw    gp, 36(sp)",
    "    lw    tp, 40(sp)",
    "    lw    t1, 24(sp)",                     // user_sp
    "    addi  sp, sp, 64",                     // sp == core1_kernel_sp exacto
    "    csrw  mscratch, sp",
    "    la    t0, PIZZA_CORE1_USER_ACTIVE",
    "    li    t2, 1",
    "    sb    t2, 0(t0)",
    "    mv    sp, t1",
    "    mret",

    // --- Retorno limpio de `PizzaCore1Fn` desde U-mode (`pizza_vdso_exit`, SYSCALL_EXIT=70) ---
    ".Lcore1_user_exit:",
    "    la    t0, PIZZA_CORE1_USER_ACTIVE",
    "    sb    zero, 0(t0)",
    "    la    t0, PIZZA_CORE1_EXIT_VAL",
    "    sw    a0, 0(t0)",
    "    li    t0, 1",
    "    csrw  tselect, t0",
    "    csrr  t1, tselect",
    "    bne   t1, t0, 4f",
    "    csrw  tdata1, zero",
    "4:",
    "    la    t0, PIZZA_CORE1_ORIG_MTVEC",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 5f",
    "    csrw  mtvec, t1",
    "5:",
    "    la    t0, PIZZA_CORE1_ORIG_MTVT",
    "    lw    t1, 0(t0)",
    "    beqz  t1, 6f",
    "    csrw  0x307, t1",
    "6:",
    "    la    t0, pizza_core1_exit_unwind",
    "    csrw  mepc, t0",
    "    csrw  mcause, zero",
    "    li    t1, 0x1880",                     // MPP=0b11 (M-mode) | MPIE=1
    "    csrs  mstatus, t1",
    "    li    t1, 0x88",
    "    csrw  tcontrol, t1",
    "    mret",

    ".Lcore1_trap_nonvec_irq:",
    "    lw    t0, 0(sp)",
    "    lw    t1, 4(sp)",
    "    addi  sp, sp, 16",
    "    csrrw sp, 0x348, sp",
    "    j     pizza_core1_umode_irq_entry",

    ".Lcore1_trap_fallback:",
    "    lw    t0, 0(sp)",
    "    lw    t1, 4(sp)",
    "    addi  sp, sp, 16",
    "    j     _start_trap",

    // Trampolín de entrada a U-mode en HP Core 1:
    // fn(func: usize, a0: usize, a1: usize, a2: usize, app_sp_top: usize, exit_ra: usize) -> u32
    ".balign 4",
    ".globl pizza_core1_exec_trampoline",
    "pizza_core1_exec_trampoline:",
    "    la    t0, PIZZA_CORE1_JMP_BUF",
    "    sw    ra,   0(t0)",
    "    sw    sp,   4(t0)",
    "    sw    gp,   8(t0)",
    "    sw    tp,  12(t0)",
    "    sw    s0,  16(t0)",
    "    sw    s1,  20(t0)",
    "    sw    s2,  24(t0)",
    "    sw    s3,  28(t0)",
    "    sw    s4,  32(t0)",
    "    sw    s5,  36(t0)",
    "    sw    s6,  40(t0)",
    "    sw    s7,  44(t0)",
    "    sw    s8,  48(t0)",
    "    sw    s9,  52(t0)",
    "    sw    s10, 56(t0)",
    "    sw    s11, 60(t0)",
    "    li    t1, 0x6000",                     // Asegurar mstatus.FS = Dirty
    "    csrs  mstatus, t1",
    "    frcsr t1",
    "    sw    t1,  64(t0)",
    "    fsw   fs0,  72(t0)",
    "    fsw   fs1,  76(t0)",
    "    fsw   fs2,  80(t0)",
    "    fsw   fs3,  84(t0)",
    "    fsw   fs4,  88(t0)",
    "    fsw   fs5,  92(t0)",
    "    fsw   fs6,  96(t0)",
    "    fsw   fs7, 100(t0)",
    "    fsw   fs8, 104(t0)",
    "    fsw   fs9, 108(t0)",
    "    fsw   fs10,112(t0)",
    "    fsw   fs11,116(t0)",
    "    addi  t1, sp, -16",
    "    andi  t1, t1, -16",
    "    csrci mstatus, 8",
    "    csrw  mscratch, t1",
    "    csrw  mepc, a0",                       // mepc = func_addr
    "    csrw  mcause, zero",
    "    li    t0, 0x1800",
    "    csrc  mstatus, t0",                    // MPP = 0b00 (U-mode)
    "    li    t0, 0x6080",
    "    csrs  mstatus, t0",                    // FS=Dirty | MPIE=1
    "    li    t0, 0x88",
    "    csrw  tcontrol, t0",
    "    mv    a0, a1",
    "    mv    a1, a2",
    "    mv    a2, a3",
    "    mv    sp, a4",                         // sp = CORE1_APP_STACK top
    "    mv    ra, a5",                         // ra = pizza_vdso_exit (en vDSO -R-X)
    "    li    gp, 0",
    "    li    tp, 0",
    "    la    t2, PIZZA_CORE1_USER_ACTIVE",
    "    li    t0, 1",
    "    sb    t0, 0(t2)",
    "    li    t0, 0",
    "    li    t1, 0",
    "    li    t2, 0",
    "    mret",

    ".balign 4",
    ".globl pizza_core1_exit_unwind",
    "pizza_core1_exit_unwind:",
    "    la    t0, PIZZA_CORE1_EXIT_VAL",
    "    lw    a0, 0(t0)",
    "    j     pizza_core1_unwind_common",

    ".balign 4",
    ".globl pizza_core1_fault_unwind",
    "pizza_core1_fault_unwind:",
    "    li    a0, 0",
    "pizza_core1_unwind_common:",
    "    csrci mstatus, 8",
    "    la    t2, PIZZA_CORE1_USER_ACTIVE",
    "    sb    zero, 0(t2)",
    "    la    t0, PIZZA_CORE1_JMP_BUF",
    "    lw    ra,   0(t0)",
    "    lw    sp,   4(t0)",
    "    lw    gp,   8(t0)",
    "    lw    tp,  12(t0)",
    "    lw    s0,  16(t0)",
    "    lw    s1,  20(t0)",
    "    lw    s2,  24(t0)",
    "    lw    s3,  28(t0)",
    "    lw    s4,  32(t0)",
    "    lw    s5,  36(t0)",
    "    lw    s6,  40(t0)",
    "    lw    s7,  44(t0)",
    "    lw    s8,  48(t0)",
    "    lw    s9,  52(t0)",
    "    lw    s10, 56(t0)",
    "    lw    s11, 60(t0)",
    "    li    t1, 0x6000",
    "    csrs  mstatus, t1",
    "    lw    t1,  64(t0)",
    "    fscsr t1",
    "    flw   fs0,  72(t0)",
    "    flw   fs1,  76(t0)",
    "    flw   fs2,  80(t0)",
    "    flw   fs3,  84(t0)",
    "    flw   fs4,  88(t0)",
    "    flw   fs5,  92(t0)",
    "    flw   fs6,  96(t0)",
    "    flw   fs7, 100(t0)",
    "    flw   fs8, 104(t0)",
    "    flw   fs9, 108(t0)",
    "    flw   fs10,112(t0)",
    "    flw   fs11,116(t0)",
    "    li    t1, 0x88",
    "    csrw  tcontrol, t1",
    "    csrsi mstatus, 8",
    "    ret",
    ".previous",
);

unsafe extern "C" {
    static PIZZA_UMODE_MTVT: [u32; 48];
    static PIZZA_CORE1_UMODE_MTVT: [u32; 48];
    fn pizza_app_trap_entry();
    fn pizza_probe_trap_entry();
    fn pizza_core1_trap_entry();
    fn pizza_app_exec_trampoline(
        entry: usize,
        vdso_api: usize,
        argc: i32,
        argv: usize,
        app_sp_top: usize,
        exit_ra: usize,
    ) -> i32;
    fn pizza_app_abort_jump(rc: i32) -> !;
    fn pizza_core1_exec_trampoline(
        func: usize,
        a0: usize,
        a1: usize,
        a2: usize,
        app_sp_top: usize,
        exit_ra: usize,
    ) -> u32;
}

/// Registra los despachadores `ecall` de Core 0 (ABI v1 completo) y Core 1 (subconjunto seguro).
pub fn register_syscall_handlers(core0: SyscallHandlerFn, core1: Core1SyscallHandlerFn) {
    PIZZA_SYSCALL_HANDLER.store(core0 as usize, Ordering::Release);
    PIZZA_CORE1_SYSCALL_HANDLER.store(core1 as usize, Ordering::Release);
}

#[inline]
pub fn is_in_user_code() -> bool {
    PIZZA_APP_IN_USER_CODE.load(Ordering::Acquire) != 0
}

/// Guardia ligera de entrada ABI en Core 0: bajo U-mode cada `ecall` ya conmutó a stack del kernel
/// y cargó `gp`/`tp` en `pizza_app_trap_entry`; aquí rechazamos cualquier llamada desde Core 1.
#[inline]
pub fn enter_kernel_abi<R, F: FnOnce() -> R>(f: F) -> Option<R> {
    if smp::hart_id() != 0 {
        return None;
    }
    Some(f())
}

/// Aborta inmediatamente la app actual y vuelve a `exec_elf_request` con código `rc`.
pub fn abort_to_exec(rc: i32) -> ! {
    unsafe { pizza_app_abort_jump(rc) }
}

/// Ejecuta `pizza_main` en **RISC-V U-mode** (vía `mret`) con `ra = exit_ra` en el vDSO.
pub unsafe fn run_umode_trampoline(
    entry: usize,
    vdso_api: usize,
    argc: i32,
    argv: usize,
    app_sp_top: usize,
    exit_ra: usize,
) -> i32 {
    unsafe { pizza_app_exec_trampoline(entry, vdso_api, argc, argv, app_sp_top, exit_ra) }
}

/// Ejecuta una función de usuario (`PizzaCore1Fn`) en **RISC-V U-mode + 16 PMP + stack aislado (8 KiB)**
/// en HP Core 1, con `mscratchcsw` CLIC, vDSO `ecall` lock-free y preempción PMP-NX vía `SW_TO_CORE1`.
pub unsafe fn run_core1_user_fn(
    func_addr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    exit_ra: usize,
) -> u32 {
    if !ACTIVE_UMODE_PMP_READY.load(Ordering::Acquire)
        || CORE1_PREEMPT_REQ.load(Ordering::Acquire)
    {
        return 0;
    }
    let Some(base_pmp) = (unsafe { ACTIVE_UMODE_PMP }) else {
        return 0;
    };

    let c1_stack_base = unsafe { (&raw mut CORE1_APP_STACK.words) as usize };
    let c1_stack_guard_end = c1_stack_base + CORE1_APP_STACK_GUARD_BYTES;
    let c1_stack_end = c1_stack_base + CORE1_APP_STACK_BYTES;

    let c1_pmp = UmodePmpRegions {
        stack_guard_end: c1_stack_guard_end,
        stack_end: c1_stack_end,
        ..base_pmp
    };

    let saved_irq = system::local_irq_disable();
    if CORE1_PREEMPT_REQ.load(Ordering::Acquire) {
        system::local_irq_restore(saved_irq);
        return 0;
    }

    unsafe {
        PIZZA_CORE1_FAULT_INFO = AppFaultInfo::empty();
        PIZZA_CORE1_EXIT_VAL = 0;
        // Inicializar gp/tp del kernel en PIZZA_CORE1_JMP_BUF antes de instalar mtvt
        let cur_gp: usize;
        let cur_tp: usize;
        core::arch::asm!(
            "mv {0}, gp",
            "mv {1}, tp",
            out(reg) cur_gp,
            out(reg) cur_tp,
            options(nomem, nostack),
        );
        PIZZA_CORE1_JMP_BUF.regs[2] = cur_gp;
        PIZZA_CORE1_JMP_BUF.regs[3] = cur_tp;
    }
    CORE1_PREEMPT_APPLIED.store(false, Ordering::Release);

    let allow_fb = SHADOW_FB_ALLOWED.load(Ordering::Acquire);
    let saved_pmp = unsafe { install_pmp_on_hart(&c1_pmp, allow_fb) };
    unsafe {
        CORE1_SAVED_ROM_PMP = saved_pmp;
    }

    let orig_mtvec: usize;
    let orig_mtvt: usize;
    unsafe {
        core::arch::asm!(
            "csrr {0}, mtvec",
            "csrr {1}, 0x307",
            out(reg) orig_mtvec,
            out(reg) orig_mtvt,
            options(nomem, nostack),
        );
        PIZZA_CORE1_ORIG_MTVEC = orig_mtvec;
        PIZZA_CORE1_ORIG_MTVT = orig_mtvt;

        let trap_addr = (pizza_core1_trap_entry as *const () as usize) & !0x3Fusize;
        let new_mtvec = trap_addr | (orig_mtvec & 0x3);
        let new_mtvt = (&raw const PIZZA_CORE1_UMODE_MTVT) as usize;
        core::arch::asm!(
            "csrw mtvec, {0}",
            "csrw 0x307, {1}",
            in(reg) new_mtvec,
            in(reg) new_mtvt,
            options(nomem, nostack),
        );
    }

    // Watchpoint hardware adicional en la zona roja de 256 B de CORE1_APP_STACK
    let _ = write_napot_trigger(1, c1_stack_base, CORE1_APP_STACK_GUARD_BYTES, 0xCA);

    // Último chequeo de cancelación antes de bajar a U-mode con mret
    let res = if CORE1_PREEMPT_REQ.load(Ordering::Acquire) {
        0
    } else {
        unsafe {
            pizza_core1_exec_trampoline(func_addr, a0, a1, a2, c1_stack_end, exit_ra)
        }
    };

    let _ = system::local_irq_disable();
    PIZZA_CORE1_USER_ACTIVE.store(0, Ordering::Release);
    disarm_trigger(1);
    unsafe {
        core::arch::asm!(
            "csrw mtvec, {0}",
            "csrw 0x307, {1}",
            "csrw tcontrol, {2}",
            in(reg) orig_mtvec,
            in(reg) orig_mtvt,
            in(reg) 0x88u32,
            options(nomem, nostack),
        );
        let c1_saved = CORE1_SAVED_ROM_PMP;
        CORE1_SAVED_ROM_PMP.valid = false;
        restore_pmp_on_hart(&c1_saved);

        if PIZZA_CORE1_FAULT_INFO.valid != 0 {
            CORE1_LAST_FAULT_PREEMPT.store(
                CORE1_PREEMPT_APPLIED.load(Ordering::Acquire),
                Ordering::Release,
            );
            CORE1_FAULT_SEQ.fetch_add(1, Ordering::Release);
        }
    }
    system::local_irq_restore(saved_irq);
    res
}

/// Solicita preempción PMP-NX de cualquier trabajo U-mode en ejecución sobre HP Core 1.
pub fn request_core1_preempt() {
    CORE1_PREEMPT_REQ.store(true, Ordering::Release);
}

/// Limpia la bandera de preempción de HP Core 1 una vez drenado.
pub fn clear_core1_preempt() {
    CORE1_PREEMPT_REQ.store(false, Ordering::Release);
}

/// Gancho determinista llamado desde la ISR `on_swi_to_core1` en HP Core 1:
/// - Si Core 0 pidió preempción (`drain_app_jobs`), revoca el bit `X` de `pmp04` en Core 1.
/// - Mantiene `pmp11` (`APP_SHADOW_FB`) sincronizado con `disp->acquire()`/`release()` de Core 0.
/// Seguro para ISR: cero locks, cero heap, cero print.
#[inline]
pub fn on_core1_swi_from_isr() {
    if PIZZA_CORE1_USER_ACTIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    if CORE1_PREEMPT_REQ.load(Ordering::Acquire)
        && !CORE1_PREEMPT_APPLIED.swap(true, Ordering::AcqRel)
    {
        let cur_cfg1: u32;
        unsafe {
            core::arch::asm!("csrr {}, pmpcfg1", out(reg) cur_cfg1, options(nomem, nostack));
            let nx_cfg1 = cur_cfg1 & !0x04u32;
            core::arch::asm!(
                "csrw pmpcfg1, {}",
                "fence rw, rw",
                "fence.i",
                in(reg) nx_cfg1,
                options(nostack),
            );
        }
    }
    // Sincronizar pmp11 (APP_SHADOW_FB) en Core 1 si Core 0 adquirió o liberó pantalla
    let allow_fb = SHADOW_FB_ALLOWED.load(Ordering::Acquire);
    let fb_addr = SHADOW_FB_PMP_ADDR.load(Ordering::Acquire) as u32;
    let pmp11_cfg = if allow_fb && fb_addr != 0 {
        PMP_NAPOT_RW
    } else {
        PMP_OFF
    };
    let cur_cfg2: u32;
    unsafe {
        core::arch::asm!("csrr {}, pmpcfg2", out(reg) cur_cfg2, options(nomem, nostack));
        let next_cfg2 = (cur_cfg2 & 0x00FF_FFFF) | ((pmp11_cfg as u32) << 24);
        if next_cfg2 != cur_cfg2 {
            if allow_fb && fb_addr != 0 {
                core::arch::asm!("csrw pmpaddr11, {}", in(reg) fb_addr, options(nomem, nostack));
            }
            core::arch::asm!(
                "csrw pmpcfg2, {}",
                "fence rw, rw",
                in(reg) next_cfg2,
                options(nostack),
            );
        }
    }
}

/// Toma el último fallo U-mode registrado en HP Core 1 junto con si fue preempción PMP-NX y si cayó en zona roja de stack.
pub fn take_core1_fault_info() -> Option<(AppFaultInfo, bool, bool)> {
    let info = unsafe { PIZZA_CORE1_FAULT_INFO };
    if info.valid == 0 {
        return None;
    }
    unsafe {
        PIZZA_CORE1_FAULT_INFO.valid = 0;
    }
    let was_preempt = CORE1_LAST_FAULT_PREEMPT.swap(false, Ordering::AcqRel);
    let c1_base = unsafe { (&raw const CORE1_APP_STACK.words) as usize };
    let cause = info.mcause & 0xFFF;
    let is_stack_guard = matches!(cause, 3 | 5 | 7)
        && (info.mtval as usize) >= c1_base
        && (info.mtval as usize) < c1_base + CORE1_APP_STACK_GUARD_BYTES;
    Some((info, was_preempt, is_stack_guard))
}

// ---------------------------------------------------------------------------
// Gestión hardware de las 16 entradas PMP (RV32)
// ---------------------------------------------------------------------------

#[inline]
const fn pmp_napot_addr(base: usize, size: usize) -> u32 {
    ((base >> 2) | ((size >> 3) - 1)) as u32
}

#[inline]
const fn pmp_tor_addr(addr: usize) -> u32 {
    (addr >> 2) as u32
}

#[inline]
const fn pack_cfg(b0: u8, b1: u8, b2: u8, b3: u8) -> u32 {
    (b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24)
}

unsafe fn read_all_pmp() -> ([u32; 4], [u32; 16]) {
    let mut cfg = [0u32; 4];
    let mut addr = [0u32; 16];
    unsafe {
        core::arch::asm!(
            "csrr {0}, pmpcfg0",
            "csrr {1}, pmpcfg1",
            "csrr {2}, pmpcfg2",
            "csrr {3}, pmpcfg3",
            out(reg) cfg[0],
            out(reg) cfg[1],
            out(reg) cfg[2],
            out(reg) cfg[3],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrr {0}, pmpaddr0",
            "csrr {1}, pmpaddr1",
            "csrr {2}, pmpaddr2",
            "csrr {3}, pmpaddr3",
            out(reg) addr[0],
            out(reg) addr[1],
            out(reg) addr[2],
            out(reg) addr[3],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrr {0}, pmpaddr4",
            "csrr {1}, pmpaddr5",
            "csrr {2}, pmpaddr6",
            "csrr {3}, pmpaddr7",
            out(reg) addr[4],
            out(reg) addr[5],
            out(reg) addr[6],
            out(reg) addr[7],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrr {0}, pmpaddr8",
            "csrr {1}, pmpaddr9",
            "csrr {2}, pmpaddr10",
            "csrr {3}, pmpaddr11",
            out(reg) addr[8],
            out(reg) addr[9],
            out(reg) addr[10],
            out(reg) addr[11],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrr {0}, pmpaddr12",
            "csrr {1}, pmpaddr13",
            "csrr {2}, pmpaddr14",
            "csrr {3}, pmpaddr15",
            out(reg) addr[12],
            out(reg) addr[13],
            out(reg) addr[14],
            out(reg) addr[15],
            options(nomem, nostack),
        );
    }
    (cfg, addr)
}

#[inline]
const fn align_down(addr: usize, gran: usize) -> usize {
    addr & !(gran - 1)
}

#[inline]
const fn align_up(addr: usize, gran: usize) -> usize {
    addr.saturating_add(gran - 1) & !(gran - 1)
}

/// Detecta la granularidad real del PMP del silicio (en bytes, potencia de 2 >= 4)
/// escribiendo `0xFFFF_FFFF` en `pmpaddr15` (entrada libre en modo `OFF`) y midiendo
/// los bits LSB WARL cableados a 0 según RISC-V Privileged Spec §3.7.1.
pub fn pmp_granularity_bytes() -> usize {
    let saved = system::local_irq_disable();
    let orig_cfg3: u32;
    let orig_addr15: u32;
    let read_back: u32;
    unsafe {
        core::arch::asm!(
            "csrr {c3}, pmpcfg3",
            "csrr {a15}, pmpaddr15",
            c3 = out(reg) orig_cfg3,
            a15 = out(reg) orig_addr15,
            options(nomem, nostack),
        );
        // Solo sondear si pmp15 no está bloqueada (bit 31 = L de pmp15 en pmpcfg3)
        if (orig_cfg3 & 0x8000_0000) == 0 {
            let off_cfg3 = orig_cfg3 & 0x00FF_FFFF;
            core::arch::asm!(
                "csrw pmpcfg3, {off}",
                "csrw pmpaddr15, {ones}",
                "csrr {rb}, pmpaddr15",
                "csrw pmpaddr15, {a15}",
                "csrw pmpcfg3, {c3}",
                off = in(reg) off_cfg3,
                ones = in(reg) 0xFFFF_FFFFu32,
                rb = out(reg) read_back,
                a15 = in(reg) orig_addr15,
                c3 = in(reg) orig_cfg3,
                options(nomem, nostack),
            );
        } else {
            read_back = 0;
        }
    }
    system::local_irq_restore(saved);

    if read_back == 0 {
        return 256;
    }
    let g = read_back.trailing_zeros();
    if g >= 12 {
        4096
    } else {
        4usize << g
    }
}

unsafe fn install_pmp_on_hart(r: &UmodePmpRegions, allow_shadow_fb: bool) -> SavedPmp {
    let hw_gran = pmp_granularity_bytes();
    // Usar al menos 256 B cuando no solapa W^X para cubrir cualquier granularidad TOR <= 256 B
    let safe_gran = hw_gran.max(256);
    let code_limit = r.heap_base; // fin exacto de APP_CODE (0x4860_0000, alineado a 2 MiB)

    let (rom_cfg, rom_addr) = unsafe { read_all_pmp() };
    let saved = SavedPmp {
        valid: true,
        cfg: rom_cfg,
        addr: rom_addr,
    };

    // Construir pmp03..06 para APP_CODE alineando a la granularidad real de PMP (sin truncar extremos)
    let (a3, a4, c4, a5, a6, c6) = if r.has_wx_split && r.ro_min < r.ro_max {
        let try_wx = |gran: usize| -> Option<(u32, u32, u8, u32, u32, u8)> {
            let ro_s = align_down(r.ro_min, gran);
            let ro_e = align_up(r.ro_max, gran).min(code_limit);
            if r.rw_min < r.rw_max {
                let rw_s = align_down(r.rw_min, gran);
                let rw_e = align_up(r.rw_max, gran).min(code_limit);
                if ro_e <= rw_s && ro_s < ro_e && rw_s < rw_e {
                    Some((
                        pmp_tor_addr(ro_s),
                        pmp_tor_addr(ro_e),
                        PMP_TOR_RX,
                        pmp_tor_addr(rw_s),
                        pmp_tor_addr(rw_e),
                        PMP_TOR_RW,
                    ))
                } else {
                    None
                }
            } else if ro_s < ro_e {
                Some((
                    pmp_tor_addr(ro_s),
                    pmp_tor_addr(ro_e),
                    PMP_TOR_RX,
                    0,
                    0,
                    PMP_OFF,
                ))
            } else {
                None
            }
        };

        if let Some(wx) = try_wx(safe_gran).or_else(|| try_wx(hw_gran)) {
            wx
        } else {
            let s = align_down(r.load_min, safe_gran);
            let e = align_up(r.load_max, safe_gran).min(code_limit);
            (pmp_tor_addr(s), pmp_tor_addr(e), PMP_TOR_RWX, 0, 0, PMP_OFF)
        }
    } else {
        let s = align_down(r.load_min, safe_gran);
        let e = align_up(r.load_max, safe_gran).min(code_limit);
        (pmp_tor_addr(s), pmp_tor_addr(e), PMP_TOR_RWX, 0, 0, PMP_OFF)
    };

    // pmp07: APP_HEAP (2 MiB NAPOT, RW-)
    let a7 = pmp_napot_addr(r.heap_base, r.heap_size);
    // pmp08..09: stack útil del hart (excluye zona roja inferior de 256 B, RW-, alineado a hw_gran)
    let stack_lo = align_up(r.stack_guard_end, hw_gran);
    let stack_hi = align_down(r.stack_end, hw_gran);
    let a8 = pmp_tor_addr(stack_lo);
    let a9 = pmp_tor_addr(stack_hi);
    // pmp10: página vDSO (4 KiB NAPOT, R-X)
    let a10 = pmp_napot_addr(r.vdso_base, r.vdso_size);
    // pmp11: APP_SHADOW_FB (2 MiB NAPOT, habilitado según `allow_shadow_fb`)
    let a11 = if r.shadow_fb_base != 0 && r.shadow_fb_size >= 8 {
        pmp_napot_addr(r.shadow_fb_base, r.shadow_fb_size)
    } else {
        0
    };
    let c11 = if allow_shadow_fb && a11 != 0 {
        PMP_NAPOT_RW
    } else {
        PMP_OFF
    };
    // pmp12: DENY-ALL sobre periféricos HP 0x5000_0000..0x5010_0000 (anula pmp13 en U-mode)
    let a12 = pmp_napot_addr(HP_PERIPH_BASE, HP_PERIPH_SIZE);

    // Preservar bytes bloqueados de la ROM: pmp00..02 en pmpcfg0 y pmp13 en pmpcfg3
    let new_cfg0 = (rom_cfg[0] & 0x00FF_FFFF) | ((PMP_OFF as u32) << 24);
    let new_cfg1 = pack_cfg(c4, PMP_OFF, c6, PMP_NAPOT_RW);
    let new_cfg2 = pack_cfg(PMP_OFF, PMP_TOR_RW, PMP_NAPOT_RX, c11);
    let new_cfg3 = (rom_cfg[3] & 0x0000_FF00)
        | (PMP_NAPOT_DENY as u32)
        | ((PMP_OFF as u32) << 16)
        | ((PMP_OFF as u32) << 24);

    unsafe {
        // Primero escribir pmpaddr3..12, 14..15 y luego pmpcfg0..3
        core::arch::asm!(
            "csrw pmpaddr3,  {0}",
            "csrw pmpaddr4,  {1}",
            "csrw pmpaddr5,  {2}",
            "csrw pmpaddr6,  {3}",
            in(reg) a3,
            in(reg) a4,
            in(reg) a5,
            in(reg) a6,
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpaddr7,  {0}",
            "csrw pmpaddr8,  {1}",
            "csrw pmpaddr9,  {2}",
            "csrw pmpaddr10, {3}",
            in(reg) a7,
            in(reg) a8,
            in(reg) a9,
            in(reg) a10,
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpaddr11, {0}",
            "csrw pmpaddr12, {1}",
            "csrw pmpaddr14, zero",
            "csrw pmpaddr15, zero",
            in(reg) a11,
            in(reg) a12,
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpcfg0, {0}",
            "csrw pmpcfg1, {1}",
            "csrw pmpcfg2, {2}",
            "csrw pmpcfg3, {3}",
            "fence rw, rw",
            "fence.i",
            in(reg) new_cfg0,
            in(reg) new_cfg1,
            in(reg) new_cfg2,
            in(reg) new_cfg3,
            options(nostack),
        );
    }
    saved
}

unsafe fn restore_pmp_on_hart(saved: &SavedPmp) {
    if !saved.valid {
        return;
    }
    unsafe {
        core::arch::asm!(
            "csrw pmpaddr3,  {0}",
            "csrw pmpaddr4,  {1}",
            "csrw pmpaddr5,  {2}",
            "csrw pmpaddr6,  {3}",
            in(reg) saved.addr[3],
            in(reg) saved.addr[4],
            in(reg) saved.addr[5],
            in(reg) saved.addr[6],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpaddr7,  {0}",
            "csrw pmpaddr8,  {1}",
            "csrw pmpaddr9,  {2}",
            "csrw pmpaddr10, {3}",
            in(reg) saved.addr[7],
            in(reg) saved.addr[8],
            in(reg) saved.addr[9],
            in(reg) saved.addr[10],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpaddr11, {0}",
            "csrw pmpaddr12, {1}",
            "csrw pmpaddr14, {2}",
            "csrw pmpaddr15, {3}",
            in(reg) saved.addr[11],
            in(reg) saved.addr[12],
            in(reg) saved.addr[14],
            in(reg) saved.addr[15],
            options(nomem, nostack),
        );
        core::arch::asm!(
            "csrw pmpcfg0, {0}",
            "csrw pmpcfg1, {1}",
            "csrw pmpcfg2, {2}",
            "csrw pmpcfg3, {3}",
            "fence rw, rw",
            "fence.i",
            in(reg) saved.cfg[0],
            in(reg) saved.cfg[1],
            in(reg) saved.cfg[2],
            in(reg) saved.cfg[3],
            options(nostack),
        );
    }
}

unsafe fn install_umode_pmp(r: &UmodePmpRegions) {
    let a11 = if r.shadow_fb_base != 0 && r.shadow_fb_size >= 8 {
        pmp_napot_addr(r.shadow_fb_base, r.shadow_fb_size)
    } else {
        0
    };
    SHADOW_FB_PMP_ADDR.store(a11 as usize, Ordering::Release);
    SHADOW_FB_ALLOWED.store(false, Ordering::Release);
    unsafe {
        ACTIVE_UMODE_PMP = Some(*r);
    }
    ACTIVE_UMODE_PMP_READY.store(true, Ordering::Release);

    let saved = unsafe { install_pmp_on_hart(r, false) };
    unsafe {
        SAVED_ROM_PMP = saved;
    }
}

/// Habilita o revoca dinámicamente el acceso PMP (`pmp11`) de U-mode al shadow framebuffer RGB565
/// (`APP_SHADOW_FB`, 2 MiB) en Core 0 y sincroniza Core 1 si tiene un trabajo U-mode activo.
pub fn set_umode_shadow_fb_access(allow: bool) {
    if smp::hart_id() != 0 {
        return;
    }
    let fb_addr = SHADOW_FB_PMP_ADDR.load(Ordering::Acquire) as u32;
    if allow && fb_addr == 0 {
        return;
    }
    SHADOW_FB_ALLOWED.store(allow, Ordering::Release);
    let saved = system::local_irq_disable();
    let cur_cfg2: u32;
    unsafe {
        core::arch::asm!("csrr {}, pmpcfg2", out(reg) cur_cfg2, options(nomem, nostack));
        let pmp11_cfg = if allow { PMP_NAPOT_RW } else { PMP_OFF };
        let next_cfg2 = (cur_cfg2 & 0x00FF_FFFF) | ((pmp11_cfg as u32) << 24);
        if allow {
            core::arch::asm!("csrw pmpaddr11, {}", in(reg) fb_addr, options(nomem, nostack));
        }
        core::arch::asm!(
            "csrw pmpcfg2, {}",
            "fence rw, rw",
            in(reg) next_cfg2,
            options(nostack),
        );
    }
    system::local_irq_restore(saved);
    if PIZZA_CORE1_USER_ACTIVE.load(Ordering::Acquire) != 0 {
        smp::notify_core1();
    }
}

unsafe fn restore_rom_pmp() {
    let saved = unsafe { SAVED_ROM_PMP };
    unsafe {
        SAVED_ROM_PMP.valid = false;
        restore_pmp_on_hart(&saved);
    }
    ACTIVE_UMODE_PMP_READY.store(false, Ordering::Release);
    SHADOW_FB_ALLOWED.store(false, Ordering::Release);
    SHADOW_FB_PMP_ADDR.store(0, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Triggers hardware (`tselect = 1` watchpoint, `tselect = 2` preempción)
// ---------------------------------------------------------------------------

fn write_napot_trigger(idx: u32, addr: usize, size: usize, tdata1: u32) -> bool {
    if size < 4 || !size.is_power_of_two() || (addr & (size - 1)) != 0 {
        return false;
    }
    let napot = (addr | ((size >> 1) - 1)) as u32;
    let actual_idx: u32;
    let read_t1: u32;
    unsafe {
        core::arch::asm!(
            "csrw tselect, {idx}",
            "csrr {actual}, tselect",
            idx = in(reg) idx,
            actual = out(reg) actual_idx,
            options(nomem, nostack),
        );
        if actual_idx != idx {
            return false;
        }
        core::arch::asm!(
            "csrw tdata1, zero",
            "csrw tdata2, {t2}",
            "csrw tcontrol, {tc}",
            "csrw tdata1, {t1}",
            "csrr {rt1}, tdata1",
            t2 = in(reg) napot,
            tc = in(reg) 0x88u32, // mte = 1 | mpte = 1
            t1 = in(reg) tdata1,
            rt1 = out(reg) read_t1,
            options(nomem, nostack),
        );
    }
    (read_t1 & 0x7) != 0
}

fn disarm_trigger(idx: u32) {
    if idx == 0 {
        return; // Nunca tocar el watchpoint del stack del kernel de esp-hal (`tselect = 0`)
    }
    let actual: u32;
    unsafe {
        core::arch::asm!(
            "csrw tselect, {idx}",
            "csrr {actual}, tselect",
            idx = in(reg) idx,
            actual = out(reg) actual,
            options(nomem, nostack),
        );
        if actual == idx {
            core::arch::asm!("csrw tdata1, zero", options(nomem, nostack));
        }
    }
}

/// Instala PMP de U-mode, `mtvec` (`pizza_app_trap_entry`), `mtvt` (`PIZZA_UMODE_MTVT` con `mscratchcsw`),
/// watchpoint `tselect = 1` en la zona roja de `APP_STACK` y habilita preempción PMP-NX sobre `pmp04`.
pub fn arm_umode_guards(
    pmp: &UmodePmpRegions,
    stack_guard_base: usize,
    stack_guard_size: usize,
    _code_base: usize,
    _code_size: usize,
) -> bool {
    let saved = system::local_irq_disable();

    unsafe {
        PIZZA_APP_FAULT_INFO = AppFaultInfo::empty();
        PIZZA_APP_EXIT_RC = 0;
        PIZZA_CORE1_FAULT_INFO = AppFaultInfo::empty();
        let cur_gp: usize;
        let cur_tp: usize;
        core::arch::asm!(
            "mv {0}, gp",
            "mv {1}, tp",
            out(reg) cur_gp,
            out(reg) cur_tp,
            options(nomem, nostack),
        );
        PIZZA_APP_JMP_BUF.regs[2] = cur_gp;
        PIZZA_APP_JMP_BUF.regs[3] = cur_tp;
    }
    CORE1_PREEMPT_REQ.store(false, Ordering::Release);
    CORE1_PREEMPT_APPLIED.store(false, Ordering::Release);
    CORE1_LAST_FAULT_PREEMPT.store(false, Ordering::Release);
    APP_PREEMPT_ARMED.store(false, Ordering::Release);
    disarm_trigger(2);

    // 1) Programar PMP (L=0: protege U-mode sin afectar al kernel M-mode)
    unsafe { install_umode_pmp(pmp) };

    // 2) Instalar mtvec (CLIC modo 0b11) y mtvt (IRQs con mscratchcsw)
    let orig_mtvec: usize;
    let orig_mtvt: usize;
    unsafe {
        core::arch::asm!(
            "csrr {0}, mtvec",
            "csrr {1}, 0x307",
            out(reg) orig_mtvec,
            out(reg) orig_mtvt,
            options(nomem, nostack),
        );
        PIZZA_ORIG_MTVEC = orig_mtvec;
        PIZZA_ORIG_MTVT = orig_mtvt;

        let trap_addr = (pizza_app_trap_entry as *const () as usize) & !0x3Fusize;
        let new_mtvec = trap_addr | (orig_mtvec & 0x3);
        let new_mtvt = (&raw const PIZZA_UMODE_MTVT) as usize;
        core::arch::asm!(
            "csrw mtvec, {0}",
            "csrw 0x307, {1}",
            in(reg) new_mtvec,
            in(reg) new_mtvt,
            options(nomem, nostack),
        );
    }
    APP_TRAP_INSTALLED.store(true, Ordering::Release);

    // 3) Armar watchpoint store NAPOT en tselect = 1 (refuerzo adicional al gap PMP de 256 B)
    let wp_ok = write_napot_trigger(1, stack_guard_base, stack_guard_size, 0xCA);
    APP_PREEMPT_READY.store(true, Ordering::Release);

    system::local_irq_restore(saved);
    wp_ok
}

/// Preempciona cualquier bucle infinito en U-mode revocando el bit `X` de `pmp04` (`APP_CODE`)
/// desde la ISR de `TIMG0`. Cubre el 100 % de los 2 MiB de `APP_CODE` (sin límite `maskmax=8` de
/// triggers NAPOT); como `L = 0`, no afecta a M-mode y al volver a U-mode el fetch dispara
/// inmediatamente `InstructionAccessFault (PMP)`. Seguro para ISR: cero locks, cero heap, cero print.
#[inline]
pub fn arm_preempt_from_isr() {
    if !APP_PREEMPT_READY.load(Ordering::Acquire) {
        return;
    }
    if APP_PREEMPT_ARMED.swap(true, Ordering::AcqRel) {
        return;
    }
    let saved = system::local_irq_disable();
    let cur_cfg1: u32;
    unsafe {
        core::arch::asm!("csrr {}, pmpcfg1", out(reg) cur_cfg1, options(nomem, nostack));
        // Byte 0 de pmpcfg1 es pmp04 (región ejecutable de APP_CODE); limpiar bit 2 (X)
        let nx_cfg1 = cur_cfg1 & !0x04u32;
        core::arch::asm!(
            "csrw pmpcfg1, {}",
            "fence rw, rw",
            "fence.i",
            in(reg) nx_cfg1,
            options(nostack),
        );
    }
    system::local_irq_restore(saved);
}

/// Desarma triggers hardware (`tselect = 1, 2`), restaura `mtvec`, `mtvt` y las entradas PMP de la ROM.
pub fn disarm_app_guards() {
    let saved = system::local_irq_disable();
    APP_PREEMPT_READY.store(false, Ordering::Release);
    APP_PREEMPT_ARMED.store(false, Ordering::Release);
    PIZZA_APP_IN_USER_CODE.store(0, Ordering::Release);

    disarm_trigger(2);
    disarm_trigger(1);

    if APP_TRAP_INSTALLED.swap(false, Ordering::AcqRel) {
        let orig_mtvec = unsafe { PIZZA_ORIG_MTVEC };
        let orig_mtvt = unsafe { PIZZA_ORIG_MTVT };
        if orig_mtvec != 0 {
            unsafe {
                core::arch::asm!("csrw mtvec, {}", in(reg) orig_mtvec, options(nomem, nostack));
            }
        }
        if orig_mtvt != 0 {
            unsafe {
                core::arch::asm!("csrw 0x307, {}", in(reg) orig_mtvt, options(nomem, nostack));
            }
        }
    }

    unsafe {
        restore_rom_pmp();
        core::arch::asm!("csrw tcontrol, {}", in(reg) 0x88u32, options(nomem, nostack));
        PIZZA_KERNEL_ABI_SP = 0;
    }
    system::local_irq_restore(saved);
}

/// Devuelve el último fallo capturado por `pizza_app_trap_entry` (si existió).
pub fn take_fault_info() -> Option<AppFaultInfo> {
    let info = unsafe { PIZZA_APP_FAULT_INFO };
    unsafe {
        PIZZA_APP_FAULT_INFO.valid = 0;
    }
    if info.valid != 0 { Some(info) } else { None }
}

/// Nombre legible del código de excepción síncrona RISC-V (`mcause & 0xFFF`).
pub fn exception_name(mcause: u32) -> &'static str {
    match mcause & 0xFFF {
        0 => "InstructionAddressMisaligned",
        1 => "InstructionAccessFault(PMP)",
        2 => "IllegalInstruction",
        3 => "Breakpoint/Watchpoint",
        4 => "LoadAddressMisaligned",
        5 => "LoadAccessFault(PMP)",
        6 => "StoreAddressMisaligned",
        7 => "StoreAccessFault(PMP)",
        8 => "UserEnvCall",
        11 => "MachineEnvCall",
        _ => "UnknownException",
    }
}

// ---------------------------------------------------------------------------
// Diagnóstico de hardware PMP / CLIC / Triggers (`pmp`)
// ---------------------------------------------------------------------------

fn probe_csr_readable(csr_id: u32) -> (bool, u32) {
    let saved = system::local_irq_disable();
    let orig_mtvec: usize;
    let orig_mscratch: u32;
    let ok: u32;
    let val: u32;

    unsafe {
        core::arch::asm!(
            "csrr {mtv}, mtvec",
            "csrr {msc}, mscratch",
            mtv = out(reg) orig_mtvec,
            msc = out(reg) orig_mscratch,
            options(nomem, nostack),
        );
        let probe_vec =
            ((pizza_probe_trap_entry as *const () as usize) & !0x3Fusize) | (orig_mtvec & 0x3);
        core::arch::asm!("csrw mtvec, {}", in(reg) probe_vec, options(nomem, nostack));

        match csr_id {
            0x348 => {
                core::arch::asm!(
                    ".option push",
                    ".option norvc",
                    "li a1, 1",
                    "csrrs a0, 0x348, zero",
                    ".option pop",
                    out("a0") val,
                    out("a1") ok,
                    options(nomem, nostack),
                );
            }
            0x349 => {
                core::arch::asm!(
                    ".option push",
                    ".option norvc",
                    "li a1, 1",
                    "csrrs a0, 0x349, zero",
                    ".option pop",
                    out("a0") val,
                    out("a1") ok,
                    options(nomem, nostack),
                );
            }
            _ => {
                ok = 0;
                val = 0;
            }
        }

        core::arch::asm!(
            "csrw mscratch, {msc}",
            "csrw mtvec, {mtv}",
            msc = in(reg) orig_mscratch,
            mtv = in(reg) orig_mtvec,
            options(nomem, nostack),
        );
    }

    system::local_irq_restore(saved);
    (ok != 0, val)
}

#[derive(Clone, Copy)]
struct Core1ProbeSnapshot {
    valid: bool,
    mtvec: u32,
    mtvt: u32,
    mstatus: u32,
    has_csw: bool,
    csw_val: u32,
    gran: usize,
    active: u32,
    locked: u32,
    free: u32,
    cfg: [u32; 4],
    addr: [u32; 16],
}

impl Core1ProbeSnapshot {
    const fn empty() -> Self {
        Self {
            valid: false,
            mtvec: 0,
            mtvt: 0,
            mstatus: 0,
            has_csw: false,
            csw_val: 0,
            gran: 0,
            active: 0,
            locked: 0,
            free: 0,
            cfg: [0; 4],
            addr: [0; 16],
        }
    }
}

static mut CORE1_PROBE_SNAP: Core1ProbeSnapshot = Core1ProbeSnapshot::empty();

fn core1_probe_task(_args: [usize; 4]) -> u32 {
    let mtvec: u32;
    let mtvt: u32;
    let mstatus: u32;
    unsafe {
        core::arch::asm!(
            "csrr {0}, mtvec",
            "csrr {1}, 0x307",
            "csrr {2}, mstatus",
            out(reg) mtvec,
            out(reg) mtvt,
            out(reg) mstatus,
            options(nomem, nostack),
        );
    }
    let (cfg, addr) = unsafe { read_all_pmp() };
    let (has_csw, csw_val) = probe_csr_readable(0x348);
    let gran = pmp_granularity_bytes();
    let mut locked = 0u32;
    let mut active = 0u32;
    let mut free = 0u32;
    for i in 0..16usize {
        let byte = ((cfg[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8;
        let a_mode = (byte >> 3) & 0x3;
        let is_locked = (byte & 0x80) != 0;
        if is_locked {
            locked += 1;
        }
        if a_mode != 0 {
            active += 1;
        }
        if !is_locked && a_mode == 0 {
            free += 1;
        }
    }
    unsafe {
        CORE1_PROBE_SNAP = Core1ProbeSnapshot {
            valid: true,
            mtvec,
            mtvt,
            mstatus,
            has_csw,
            csw_val,
            gran,
            active,
            locked,
            free,
            cfg,
            addr,
        };
    }
    1
}

/// Lee y reporta en consola el estado real de PMP, CLIC (`mtvec`, `mtvt`, `mscratchcsw`)
/// y triggers hardware (`tselect 0..2`) en HP Core 0 y HP Core 1 (ESP32-P4 v1.3).
pub fn log_hw_security_probe() {
    let mtvec: u32;
    let mtvt: u32;
    let mstatus: u32;
    unsafe {
        core::arch::asm!(
            "csrr {0}, mtvec",
            "csrr {1}, 0x307",
            "csrr {2}, mstatus",
            out(reg) mtvec,
            out(reg) mtvt,
            out(reg) mstatus,
            options(nomem, nostack),
        );
    }
    let (cfg, addr) = unsafe { read_all_pmp() };

    let (has_csw, csw_val) = probe_csr_readable(0x348);
    let (has_cswl, cswl_val) = probe_csr_readable(0x349);

    console::info!(
        "pmp",
        "CLIC: mtvec=0x{:08X} (mode={}) | mtvt=0x{:08X} | mstatus=0x{:08X}",
        mtvec,
        mtvec & 0x3,
        mtvt,
        mstatus,
    );
    console::info!(
        "pmp",
        "CLIC swap: mscratchcsw(0x348)={} (0x{:08X}) | mscratchcswl(0x349)={} (0x{:08X})",
        if has_csw { "SI" } else { "NO" },
        csw_val,
        if has_cswl { "SI" } else { "NO" },
        cswl_val,
    );

    let mut trig_count = 0u32;
    let saved = system::local_irq_disable();
    let tcontrol: u32;
    unsafe {
        core::arch::asm!("csrr {}, tcontrol", out(reg) tcontrol, options(nomem, nostack));
    }
    let mut trig_info = [(0u32, 0u32); 4];
    for idx in 0u32..4 {
        let actual: u32;
        let t1: u32;
        let t2: u32;
        unsafe {
            core::arch::asm!(
                "csrw tselect, {idx}",
                "csrr {act}, tselect",
                "csrr {t1}, tdata1",
                "csrr {t2}, tdata2",
                idx = in(reg) idx,
                act = out(reg) actual,
                t1 = out(reg) t1,
                t2 = out(reg) t2,
                options(nomem, nostack),
            );
        }
        if actual == idx {
            trig_count += 1;
            trig_info[idx as usize] = (t1, t2);
        } else {
            break;
        }
    }
    system::local_irq_restore(saved);

    console::info!(
        "pmp",
        "HW Triggers: {} disponibles | tcontrol=0x{:08X} | T0=(0x{:08X}, 0x{:08X})",
        trig_count,
        tcontrol,
        trig_info[0].0,
        trig_info[0].1,
    );

    let mut locked = 0u32;
    let mut active = 0u32;
    let mut free = 0u32;
    for i in 0..16usize {
        let byte = ((cfg[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8;
        let a_mode = (byte >> 3) & 0x3;
        let is_locked = (byte & 0x80) != 0;
        if is_locked {
            locked += 1;
        }
        if a_mode != 0 {
            active += 1;
        }
        if !is_locked && a_mode == 0 {
            free += 1;
        }
    }
    let pmp_gran = pmp_granularity_bytes();
    console::info!(
        "pmp",
        "PMP (16 entradas, gran={} B): activas={} | bloqueadas(L=1)={} | libres={} | U-mode + vDSO: ACTIVO",
        pmp_gran,
        active,
        locked,
        free,
    );
    for i in 0..16usize {
        let byte = ((cfg[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8;
        if byte == 0 && addr[i] == 0 {
            continue;
        }
        let mode = match (byte >> 3) & 0x3 {
            0 => "OFF",
            1 => "TOR",
            2 => "NA4",
            _ => "NAPOT",
        };
        let r = if (byte & 1) != 0 { 'R' } else { '-' };
        let w = if (byte & 2) != 0 { 'W' } else { '-' };
        let x = if (byte & 4) != 0 { 'X' } else { '-' };
        let l = if (byte & 0x80) != 0 { 'L' } else { '-' };
        console::info!(
            "pmp",
            "  pmp{:02}: cfg=0x{:02X} [{}{}{}{} {:5}] addr=0x{:08X} (phys=0x{:08X})",
            i,
            byte,
            l,
            r,
            w,
            x,
            mode,
            addr[i],
            addr[i] << 2,
        );
    }

    // Auditar también HP Core 1 vía IPC para verificar su mapa PMP/CLIC de arranque
    unsafe {
        CORE1_PROBE_SNAP.valid = false;
    }
    if let Some(seq) = smp::submit_fn(smp::Core1Job::Custom, core1_probe_task, [0; 4], false) {
        if smp::wait_seq(seq, 250) == Some(1) {
            let s = unsafe { CORE1_PROBE_SNAP };
            if s.valid {
                console::info!(
                    "pmp",
                    "Core 1 CLIC: mtvec=0x{:08X} (mode={}) | mtvt=0x{:08X} | mstatus=0x{:08X} | mscratchcsw={} (0x{:08X})",
                    s.mtvec,
                    s.mtvec & 0x3,
                    s.mtvt,
                    s.mstatus,
                    if s.has_csw { "SI" } else { "NO" },
                    s.csw_val,
                );
                console::info!(
                    "pmp",
                    "Core 1 PMP (16 entradas, gran={} B): activas={} | bloqueadas(L=1)={} | libres={} | U-mode + vDSO: ACTIVO",
                    s.gran,
                    s.active,
                    s.locked,
                    s.free,
                );
                for i in 0..16usize {
                    let byte = ((s.cfg[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8;
                    if byte == 0 && s.addr[i] == 0 {
                        continue;
                    }
                    let mode = match (byte >> 3) & 0x3 {
                        0 => "OFF",
                        1 => "TOR",
                        2 => "NA4",
                        _ => "NAPOT",
                    };
                    let r = if (byte & 1) != 0 { 'R' } else { '-' };
                    let w = if (byte & 2) != 0 { 'W' } else { '-' };
                    let x = if (byte & 4) != 0 { 'X' } else { '-' };
                    let l = if (byte & 0x80) != 0 { 'L' } else { '-' };
                    console::info!(
                        "pmp",
                        "  c1 pmp{:02}: cfg=0x{:02X} [{}{}{}{} {:5}] addr=0x{:08X} (phys=0x{:08X})",
                        i,
                        byte,
                        l,
                        r,
                        w,
                        x,
                        mode,
                        s.addr[i],
                        s.addr[i] << 2,
                    );
                }
            }
        }
    }
}
