//! Página vDSO de 4 KiB en Flash (`-R-X`, mapeada por PMP `pmp10`) + router `ecall` ABI v1.
//!
//! Mantiene **100% compatibilidad binaria** con todos los binarios `/bin` ABI v1 existentes:
//! - Cada puntero de función en `PizzaApi` y las 8 sub-interfaces (`0x0001..=0x0008`) apunta a un
//!   stub de 3 instrucciones (`addi t0, zero, ID; ecall; ret`) dentro de la misma página de 4 KiB.
//! - Todas las tablas viven en Flash de solo lectura (0 bytes de L2MEM y 0 bytes de PSRAM).
//! - Incluye `pizza_vdso_exit` (`SYSCALL_EXIT = 70`), usado como `ra` inicial de `pizza_main` para
//!   retornar limpiamente desde U-mode hacia M-mode sin acceder al código del kernel.

use core::ffi::c_void;

use crate::abi::{
    self, IFACE_AUDIO, IFACE_DEVICE, IFACE_DISPLAY, IFACE_FS, IFACE_INPUT, IFACE_NET, IFACE_SMP,
    IFACE_TELEMETRY, PIZZA_ERR_NO_PERM, PIZZA_ERR_UNSUPPORTED, PizzaApi, PizzaCore1Fn,
    PizzaDirEntry, PizzaFileStat,
};
use crate::kernel::runtime::{AppSurface, InputEvent, NetInfo, TelemetrySnapshot};
use crate::platform::{
    app_guard::{self, SyscallArgs},
    psram::app_arena,
    smp, system,
};

pub const VDSO_PAGE_SIZE: usize = 4096;

core::arch::global_asm!(
    ".section .text.pizza_vdso, \"ax\", @progbits",
    ".balign 4096",
    ".globl PIZZA_VDSO_START",
    "PIZZA_VDSO_START:",
    ".option push",
    ".option norvc",
    ".macro PIZZA_VDSO_STUB id",
    ".globl pizza_vdso_stub_\\id",
    "pizza_vdso_stub_\\id:",
    "    addi t0, zero, \\id",
    "    ecall",
    "    jalr zero, ra, 0",
    ".endm",

    // Root PizzaApi (0..=10)
    "PIZZA_VDSO_STUB 0",
    "PIZZA_VDSO_STUB 1",
    "PIZZA_VDSO_STUB 2",
    "PIZZA_VDSO_STUB 3",
    "PIZZA_VDSO_STUB 4",
    "PIZZA_VDSO_STUB 5",
    "PIZZA_VDSO_STUB 6",
    "PIZZA_VDSO_STUB 7",
    "PIZZA_VDSO_STUB 8",
    "PIZZA_VDSO_STUB 9",
    "PIZZA_VDSO_STUB 10",
    // IFACE_DISPLAY v2 (11..=22)
    "PIZZA_VDSO_STUB 11",
    "PIZZA_VDSO_STUB 12",
    "PIZZA_VDSO_STUB 13",
    "PIZZA_VDSO_STUB 14",
    "PIZZA_VDSO_STUB 15",
    "PIZZA_VDSO_STUB 16",
    "PIZZA_VDSO_STUB 17",
    "PIZZA_VDSO_STUB 18",
    "PIZZA_VDSO_STUB 19",
    "PIZZA_VDSO_STUB 20",
    "PIZZA_VDSO_STUB 21",
    "PIZZA_VDSO_STUB 22",
    // IFACE_INPUT v1 (23..=25)
    "PIZZA_VDSO_STUB 23",
    "PIZZA_VDSO_STUB 24",
    "PIZZA_VDSO_STUB 25",
    // IFACE_FS v3 (26..=36)
    "PIZZA_VDSO_STUB 26",
    "PIZZA_VDSO_STUB 27",
    "PIZZA_VDSO_STUB 28",
    "PIZZA_VDSO_STUB 29",
    "PIZZA_VDSO_STUB 30",
    "PIZZA_VDSO_STUB 31",
    "PIZZA_VDSO_STUB 32",
    "PIZZA_VDSO_STUB 33",
    "PIZZA_VDSO_STUB 34",
    "PIZZA_VDSO_STUB 35",
    "PIZZA_VDSO_STUB 36",
    // IFACE_TELEMETRY v2 (37..=38)
    "PIZZA_VDSO_STUB 37",
    "PIZZA_VDSO_STUB 38",
    // IFACE_AUDIO v1 (39..=43)
    "PIZZA_VDSO_STUB 39",
    "PIZZA_VDSO_STUB 40",
    "PIZZA_VDSO_STUB 41",
    "PIZZA_VDSO_STUB 42",
    "PIZZA_VDSO_STUB 43",
    // IFACE_SMP v1 (44..=46)
    "PIZZA_VDSO_STUB 44",
    "PIZZA_VDSO_STUB 45",
    "PIZZA_VDSO_STUB 46",
    // IFACE_DEVICE v1 (47..=54)
    "PIZZA_VDSO_STUB 47",
    "PIZZA_VDSO_STUB 48",
    "PIZZA_VDSO_STUB 49",
    "PIZZA_VDSO_STUB 50",
    "PIZZA_VDSO_STUB 51",
    "PIZZA_VDSO_STUB 52",
    "PIZZA_VDSO_STUB 53",
    "PIZZA_VDSO_STUB 54",
    // IFACE_NET v3 (55..=69)
    "PIZZA_VDSO_STUB 55",
    "PIZZA_VDSO_STUB 56",
    "PIZZA_VDSO_STUB 57",
    "PIZZA_VDSO_STUB 58",
    "PIZZA_VDSO_STUB 59",
    "PIZZA_VDSO_STUB 60",
    "PIZZA_VDSO_STUB 61",
    "PIZZA_VDSO_STUB 62",
    "PIZZA_VDSO_STUB 63",
    "PIZZA_VDSO_STUB 64",
    "PIZZA_VDSO_STUB 65",
    "PIZZA_VDSO_STUB 66",
    "PIZZA_VDSO_STUB 67",
    "PIZZA_VDSO_STUB 68",
    "PIZZA_VDSO_STUB 69",
    // Extensiones Fase 38: IFACE_DISPLAY v3 (71..=72) e IFACE_AUDIO v2 (73..=76)
    "PIZZA_VDSO_STUB 71",
    "PIZZA_VDSO_STUB 72",
    "PIZZA_VDSO_STUB 73",
    "PIZZA_VDSO_STUB 74",
    "PIZZA_VDSO_STUB 75",
    "PIZZA_VDSO_STUB 76",

    // Trampolín de retorno normal de `pizza_main` desde U-mode (ra inicial = pizza_vdso_exit)
    ".globl pizza_vdso_exit",
    "pizza_vdso_exit:",
    "    addi t0, zero, 70",                    // SYSCALL_EXIT (rc ya está en a0)
    "    ecall",
    "    jal zero, pizza_vdso_exit",
    ".option pop",

    // -----------------------------------------------------------------------
    // 9 tablas C ABI v1 inmutables dentro de la misma página de 4 KiB
    // -----------------------------------------------------------------------
    ".balign 4",
    ".globl PIZZA_VDSO_ROOT",
    "PIZZA_VDSO_ROOT:",
    "    .word 0x505A4131, 1, 60, 0",
    "    .word pizza_vdso_stub_0, pizza_vdso_stub_1, pizza_vdso_stub_2, pizza_vdso_stub_3",
    "    .word pizza_vdso_stub_4, pizza_vdso_stub_5, pizza_vdso_stub_6, pizza_vdso_stub_7",
    "    .word pizza_vdso_stub_8, pizza_vdso_stub_9, pizza_vdso_stub_10",

    ".globl PIZZA_VDSO_DISPLAY",
    "PIZZA_VDSO_DISPLAY:",
    "    .word 3, 64",
    "    .word pizza_vdso_stub_11, pizza_vdso_stub_12, pizza_vdso_stub_13, pizza_vdso_stub_14",
    "    .word pizza_vdso_stub_15, pizza_vdso_stub_16, pizza_vdso_stub_17, pizza_vdso_stub_18",
    "    .word pizza_vdso_stub_19, pizza_vdso_stub_20, pizza_vdso_stub_21, pizza_vdso_stub_22",
    "    .word pizza_vdso_stub_71, pizza_vdso_stub_72",

    ".globl PIZZA_VDSO_INPUT",
    "PIZZA_VDSO_INPUT:",
    "    .word 1, 20",
    "    .word pizza_vdso_stub_23, pizza_vdso_stub_24, pizza_vdso_stub_25",

    ".globl PIZZA_VDSO_FS",
    "PIZZA_VDSO_FS:",
    "    .word 3, 52",
    "    .word pizza_vdso_stub_26, pizza_vdso_stub_27, pizza_vdso_stub_28, pizza_vdso_stub_29",
    "    .word pizza_vdso_stub_30, pizza_vdso_stub_31, pizza_vdso_stub_32, pizza_vdso_stub_33",
    "    .word pizza_vdso_stub_34, pizza_vdso_stub_35, pizza_vdso_stub_36",

    ".globl PIZZA_VDSO_TELEMETRY",
    "PIZZA_VDSO_TELEMETRY:",
    "    .word 2, 16",
    "    .word pizza_vdso_stub_37, pizza_vdso_stub_38",

    ".globl PIZZA_VDSO_AUDIO",
    "PIZZA_VDSO_AUDIO:",
    "    .word 2, 44",
    "    .word pizza_vdso_stub_39, pizza_vdso_stub_40, pizza_vdso_stub_41, pizza_vdso_stub_42",
    "    .word pizza_vdso_stub_43, pizza_vdso_stub_73, pizza_vdso_stub_74, pizza_vdso_stub_75",
    "    .word pizza_vdso_stub_76",

    ".globl PIZZA_VDSO_SMP",
    "PIZZA_VDSO_SMP:",
    "    .word 1, 20",
    "    .word pizza_vdso_stub_44, pizza_vdso_stub_45, pizza_vdso_stub_46",

    ".globl PIZZA_VDSO_DEVICE",
    "PIZZA_VDSO_DEVICE:",
    "    .word 1, 40",
    "    .word pizza_vdso_stub_47, pizza_vdso_stub_48, pizza_vdso_stub_49, pizza_vdso_stub_50",
    "    .word pizza_vdso_stub_51, pizza_vdso_stub_52, pizza_vdso_stub_53, pizza_vdso_stub_54",

    ".globl PIZZA_VDSO_NET",
    "PIZZA_VDSO_NET:",
    "    .word 3, 68",
    "    .word pizza_vdso_stub_55, pizza_vdso_stub_56, pizza_vdso_stub_57, pizza_vdso_stub_58",
    "    .word pizza_vdso_stub_59, pizza_vdso_stub_60, pizza_vdso_stub_61, pizza_vdso_stub_62",
    "    .word pizza_vdso_stub_63, pizza_vdso_stub_64, pizza_vdso_stub_65, pizza_vdso_stub_66",
    "    .word pizza_vdso_stub_67, pizza_vdso_stub_68, pizza_vdso_stub_69",

    // Rellenar hasta completar exactamente 4096 B (1 entrada PMP NAPOT limpia sin código vecino)
    ".balign 4096",
    ".globl PIZZA_VDSO_END",
    "PIZZA_VDSO_END:",
    ".previous",
);

unsafe extern "C" {
    static PIZZA_VDSO_START: u8;
    static PIZZA_VDSO_END: u8;
    static PIZZA_VDSO_ROOT: PizzaApi;
    static PIZZA_VDSO_DISPLAY: u32;
    static PIZZA_VDSO_INPUT: u32;
    static PIZZA_VDSO_FS: u32;
    static PIZZA_VDSO_TELEMETRY: u32;
    static PIZZA_VDSO_AUDIO: u32;
    static PIZZA_VDSO_SMP: u32;
    static PIZZA_VDSO_DEVICE: u32;
    static PIZZA_VDSO_NET: u32;
    fn pizza_vdso_exit();
}

#[inline]
pub fn page_base() -> usize {
    (&raw const PIZZA_VDSO_START) as usize
}

#[inline]
pub fn page_size() -> usize {
    ((&raw const PIZZA_VDSO_END) as usize).saturating_sub(page_base())
}

#[inline]
pub fn root_api_ptr() -> *const PizzaApi {
    &raw const PIZZA_VDSO_ROOT
}

#[inline]
pub fn exit_trampoline_addr() -> usize {
    pizza_vdso_exit as *const () as usize
}

/// Devuelve el puntero inmutable dentro de la página vDSO para las 8 interfaces integradas ABI v1.
pub fn query_builtin_interface(iface_id: u32, min_version: u32) -> *const c_void {
    match iface_id {
        IFACE_DISPLAY if min_version <= 3 => (&raw const PIZZA_VDSO_DISPLAY) as *const c_void,
        IFACE_INPUT if min_version <= 1 => (&raw const PIZZA_VDSO_INPUT) as *const c_void,
        IFACE_FS if min_version <= 3 => (&raw const PIZZA_VDSO_FS) as *const c_void,
        IFACE_TELEMETRY if min_version <= 2 => (&raw const PIZZA_VDSO_TELEMETRY) as *const c_void,
        IFACE_AUDIO if min_version <= 2 => (&raw const PIZZA_VDSO_AUDIO) as *const c_void,
        IFACE_SMP if min_version <= 1 => (&raw const PIZZA_VDSO_SMP) as *const c_void,
        IFACE_DEVICE if min_version <= 1 => (&raw const PIZZA_VDSO_DEVICE) as *const c_void,
        IFACE_NET if min_version <= 3 => (&raw const PIZZA_VDSO_NET) as *const c_void,
        _ => core::ptr::null(),
    }
}

/// Registra los routers `ecall` de Core 0 y Core 1 en `platform::app_guard`.
pub fn init() {
    app_guard::register_syscall_handlers(syscall_dispatch_core0, syscall_dispatch_core1);
}

#[inline]
fn ret_i32(v: i32) -> u64 {
    (v as u32) as u64
}

#[inline]
fn ret_usize(v: usize) -> u64 {
    (v as u32) as u64
}

/// Router principal de syscalls ABI v1 (`0..=69`) invocado desde `pizza_app_trap_entry` en Core 0.
extern "C" fn syscall_dispatch_core0(id: u32, args_ptr: *const SyscallArgs) -> u64 {
    let r = unsafe { (*args_ptr).regs };
    match id {
        // --- Root PizzaApi (0..=10) ---
        0 => ret_usize(abi::abi_query_interface(r[0] as u32, r[1] as u32) as usize),
        1 => {
            abi::abi_log_write(
                r[0] as u32,
                r[1] as *const u8,
                r[2],
                r[3] as *const u8,
                r[4],
            );
            0
        }
        2 => abi::abi_uptime_ms(),
        3 => abi::abi_uptime_us(),
        4 => {
            abi::abi_sleep_ms(r[0] as u32);
            0
        }
        5 => {
            abi::abi_yield_kernel();
            0
        }
        6 => ret_usize(abi::abi_alloc(r[0], r[1]) as usize),
        7 => ret_usize(abi::abi_arena_used()),
        8 => ret_usize(abi::abi_arena_free()),
        9 => ret_i32(abi::abi_led_set(r[0] as u32)),
        10 => ret_i32(abi::abi_backlight_set(r[0] as u8)),

        // --- IFACE_DISPLAY v2 (11..=22) ---
        11 => ret_i32(abi::abi_display_acquire(r[0] as *mut AppSurface)),
        12 => ret_i32(abi::abi_display_release()),
        13 => ret_i32(abi::abi_display_surface(r[0] as *mut AppSurface)),
        14 => ret_i32(abi::abi_display_present(r[0] as u32, r[1] as u32)),
        15 => ret_i32(abi::abi_display_set_orientation(r[0] as u8)),
        16 => ret_i32(abi::abi_gfx_clear(r[0] as u8, r[1] as u8, r[2] as u8)),
        17 => ret_i32(abi::abi_gfx_fill_rect(
            r[0] as i32,
            r[1] as i32,
            r[2] as i32,
            r[3] as i32,
            r[4] as u8,
            r[5] as u8,
            r[6] as u8,
        )),
        18 => ret_i32(abi::abi_gfx_draw_text(
            r[0] as i32,
            r[1] as i32,
            r[2] as *const u8,
            r[3],
            r[4] as i32,
            r[5] as u8,
            r[6] as u8,
            r[7] as u8,
        )),
        19 => ret_i32(abi::abi_display_present_rect(
            r[0] as i32,
            r[1] as i32,
            r[2] as i32,
            r[3] as i32,
        )),
        20 => ret_i32(abi::abi_gfx_draw_text_bg(
            r[0] as i32,
            r[1] as i32,
            r[2] as *const u8,
            r[3],
            r[4] as i32,
            r[5] as u16,
            r[6] as u16,
        )),
        21 => ret_i32(abi::abi_gfx_measure_text(
            r[0] as *const u8,
            r[1],
            r[2] as i32,
            r[3] as *mut i32,
            r[4] as *mut i32,
        )),
        22 => ret_i32(abi::abi_gfx_blit_rgb565(
            r[0] as i32,
            r[1] as i32,
            r[2] as i32,
            r[3] as i32,
            r[4] as *const u16,
            r[5] as u32,
        )),

        // --- IFACE_INPUT v1 (23..=25) ---
        23 => ret_i32(abi::abi_input_poll(r[0] as *mut InputEvent)),
        24 => {
            abi::abi_input_clear();
            0
        }
        25 => u64::from(abi::abi_input_pending()),

        // --- IFACE_FS v3 (26..=36) ---
        26 => ret_i32(abi::abi_fs_open(r[0] as *const u8, r[1], r[2] as u32)),
        27 => ret_i32(abi::abi_fs_open_dir(r[0] as *const u8, r[1])),
        28 => ret_i32(abi::abi_fs_read(r[0] as i32, r[1] as *mut u8, r[2])),
        29 => ret_i32(abi::abi_fs_write(r[0] as i32, r[1] as *const u8, r[2])),
        30 => ret_i32(abi::abi_fs_seek(r[0] as i32, r[1] as i32, r[2] as u32)),
        31 => ret_i32(abi::abi_fs_readdir(r[0] as i32, r[1] as *mut PizzaDirEntry)),
        32 => ret_i32(abi::abi_fs_stat(
            r[0] as *const u8,
            r[1],
            r[2] as *mut PizzaFileStat,
        )),
        33 => ret_i32(abi::abi_fs_remove(r[0] as *const u8, r[1])),
        34 => ret_i32(abi::abi_fs_close(r[0] as i32)),
        35 => ret_i32(abi::abi_fs_rename(
            r[0] as *const u8,
            r[1],
            r[2] as *const u8,
            r[3],
        )),
        36 => ret_i32(abi::abi_fs_mkdir(r[0] as *const u8, r[1])),

        // --- IFACE_TELEMETRY v2 (37..=38) ---
        37 => ret_i32(abi::abi_telemetry_snapshot(r[0] as *mut TelemetrySnapshot)),
        38 => ret_i32(abi::abi_telemetry_rtc_set(
            r[0] as u16,
            r[1] as u8,
            r[2] as u8,
            r[3] as u8,
            r[4] as u8,
            r[5] as u8,
        )),

        // --- IFACE_AUDIO v1 (39..=43) ---
        39 => ret_i32(abi::abi_audio_init()),
        40 => ret_i32(abi::abi_audio_set_volume(r[0] as u8)),
        41 => ret_i32(abi::abi_audio_set_mute(r[0] as u8)),
        42 => ret_i32(abi::abi_audio_beep(r[0] as u16, r[1] as u16)),
        43 => ret_i32(abi::abi_audio_stop()),

        // --- IFACE_SMP v1 (44..=46) ---
        44 => u64::from(abi::abi_smp_hart_id()),
        45 => {
            if r[0] == 0 {
                ret_i32(abi::PIZZA_ERR_INVALID)
            } else {
                let func: PizzaCore1Fn = unsafe { core::mem::transmute(r[0]) };
                ret_i32(abi::abi_smp_submit(func, r[1], r[2], r[3]))
            }
        }
        46 => ret_i32(abi::abi_smp_wait(
            r[0] as u32,
            r[1] as u32,
            r[2] as *mut u32,
        )),

        // --- IFACE_DEVICE v1 (47..=54) ---
        47 => ret_i32(abi::abi_dev_open(r[0] as *const u8, r[1])),
        48 => ret_i32(abi::abi_dev_close(r[0] as i32)),
        49 => ret_i32(abi::abi_dev_ioctl(
            r[0] as i32,
            r[1] as u32,
            r[2] as *mut u8,
            r[3],
        )),
        50 => ret_i32(abi::abi_dev_read(r[0] as i32, r[1] as *mut u8, r[2])),
        51 => ret_i32(abi::abi_dev_write(r[0] as i32, r[1] as *const u8, r[2])),
        52 => ret_i32(abi::abi_pin_status(r[0] as u32)),
        53 => ret_i32(abi::abi_pin_claim(r[0] as u32)),
        54 => ret_i32(abi::abi_pin_release(r[0] as u32)),

        // --- IFACE_NET v3 (55..=69) ---
        55 => ret_i32(abi::abi_net_status(r[0] as *mut NetInfo)),
        56 => ret_i32(abi::abi_net_dns_resolve(
            r[0] as *const u8,
            r[1],
            r[2] as u32,
            r[3] as *mut u8,
        )),
        57 => ret_i32(abi::abi_net_ping(r[0] as *const u8, r[1] as u32)),
        58 => ret_i32(abi::abi_net_http_get_to_file(
            r[0] as *const u8,
            r[1],
            r[2] as *const u8,
            r[3],
            r[4] as u32,
        )),
        59 => ret_i32(abi::abi_net_tcp_connect(
            r[0] as *const u8,
            r[1] as u16,
            r[2] as u32,
        )),
        60 => ret_i32(abi::abi_net_tcp_send(r[0] as i32, r[1] as *const u8, r[2])),
        61 => ret_i32(abi::abi_net_tcp_recv(r[0] as i32, r[1] as *mut u8, r[2])),
        62 => ret_i32(abi::abi_net_tcp_close(r[0] as i32)),
        63 => ret_i32(abi::abi_net_tcp_state(r[0] as i32)),
        64 => ret_i32(abi::abi_net_udp_open(r[0] as u16)),
        65 => ret_i32(abi::abi_net_udp_send_to(
            r[0] as i32,
            r[1] as *const u8,
            r[2] as u16,
            r[3] as *const u8,
            r[4],
        )),
        66 => ret_i32(abi::abi_net_udp_recv_from(
            r[0] as i32,
            r[1] as *mut u8,
            r[2],
            r[3] as *mut u8,
            r[4] as *mut u16,
        )),
        67 => ret_i32(abi::abi_net_udp_close(r[0] as i32)),
        68 => ret_i32(abi::abi_net_tcp_listen(r[0] as u16)),
        69 => ret_i32(abi::abi_net_tcp_accept(
            r[0] as i32,
            r[1] as *mut u8,
            r[2] as *mut u16,
        )),

        // --- IFACE_DISPLAY v3 (71..=72) ---
        71 => ret_i32(abi::abi_gfx_blit_rgb565_scaled(
            r[0] as i32,
            r[1] as i32,
            r[2] as i32,
            r[3] as i32,
            r[4] as *const u16,
            r[5] as u16,
            r[6] as u16,
            r[7] as u16,
        )),
        72 => ret_i32(abi::abi_display_present_scaled_rgb565(
            r[0] as *const u16,
            r[1] as u16,
            r[2] as u16,
            r[3] as u16,
            r[4] as u32,
        )),

        // --- IFACE_AUDIO v2 (73..=76) ---
        73 => ret_i32(abi::abi_audio_pcm_open(
            r[0] as u32,
            r[1] as u8,
            r[2] as u8,
        )),
        74 => ret_i32(abi::abi_audio_pcm_write(r[0] as *const u8, r[1])),
        75 => ret_i32(abi::abi_audio_pcm_queued()),
        76 => ret_i32(abi::abi_audio_pcm_close()),

        _ => ret_i32(PIZZA_ERR_UNSUPPORTED),
    }
}

/// Router mínimo de `ecall` para trabajos `/bin` corriendo en HP Core 1:
/// solo permite llamadas lock-free (`uptime_ms`, `uptime_us`, `alloc`, `arena_used`, `arena_free`, `hart_id`).
extern "C" fn syscall_dispatch_core1(id: u32, a0: usize, a1: usize) -> u64 {
    match id {
        2 => system::uptime_ms(),
        3 => system::uptime_us(),
        6 => ret_usize(app_arena::alloc(a0, a1) as usize),
        7 => ret_usize(app_arena::used()),
        8 => ret_usize(app_arena::free()),
        44 => u64::from(smp::hart_id()),
        _ => ret_i32(PIZZA_ERR_NO_PERM),
    }
}
