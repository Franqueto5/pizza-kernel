//! Congelamiento en tiempo de compilación del contrato binario **PizzaOS ABI v1** (`v0.3`).
//!
//! Este módulo no genera código en runtime: solo fija invariantes de constantes, tamaños,
//! alineaciones y offsets en `riscv32` (`target_pointer_width = "32"`).
//! Si un cambio futuro reordena campos, altera tamaños o rompe offsets de ABI v1,
//! la compilación fallará de inmediato.

use core::mem::{align_of, offset_of, size_of};

use crate::abi::{
    IFACE_AUDIO, IFACE_DEVICE, IFACE_DISPLAY, IFACE_FS, IFACE_INPUT, IFACE_NET, IFACE_SMP,
    IFACE_TELEMETRY, MAX_GPIOS, PIN_FREE, PIN_OWNER_APP, PIN_OWNER_KERNEL, PIZZA_ABI_MAGIC,
    PIZZA_ABI_VERSION, PIZZA_ERR_BUSY, PIZZA_ERR_INVALID, PIZZA_ERR_IO, PIZZA_ERR_NO_MEM,
    PIZZA_ERR_NO_PERM, PIZZA_ERR_NOT_FOUND, PIZZA_ERR_NOT_READY, PIZZA_ERR_TOO_MANY,
    PIZZA_ERR_UNSUPPORTED, PIZZA_OK, PIZZA_TCP_CLOSED, PIZZA_TCP_CLOSE_WAIT, PIZZA_TCP_CLOSING,
    PIZZA_TCP_CONNECTING, PIZZA_TCP_ESTABLISHED, PIZZA_TCP_LISTEN, PizzaApi, PizzaAudioApi,
    PizzaDeviceApi,
    PizzaDirEntry, PizzaDisplayApi, PizzaFileStat, PizzaFsApi, PizzaInputApi, PizzaNetApi,
    PizzaSmpApi, PizzaTelemetryApi,
};
use crate::kernel::runtime::{AppSurface, InputEvent, NetInfo, TelemetrySnapshot};
use crate::platform::psram::map;

// Invariantes independientes de arquitectura (constantes y códigos)
const _: () = {
    assert!(PIZZA_ABI_MAGIC == 0x505A_4131);
    assert!(PIZZA_ABI_VERSION == 1);

    assert!(PIZZA_OK == 0);
    assert!(PIZZA_ERR_INVALID == -1);
    assert!(PIZZA_ERR_NOT_FOUND == -2);
    assert!(PIZZA_ERR_NO_PERM == -3);
    assert!(PIZZA_ERR_BUSY == -4);
    assert!(PIZZA_ERR_NO_MEM == -5);
    assert!(PIZZA_ERR_IO == -6);
    assert!(PIZZA_ERR_NOT_READY == -7);
    assert!(PIZZA_ERR_UNSUPPORTED == -8);
    assert!(PIZZA_ERR_TOO_MANY == -9);

    assert!(IFACE_DISPLAY == 0x0001);
    assert!(IFACE_INPUT == 0x0002);
    assert!(IFACE_FS == 0x0003);
    assert!(IFACE_TELEMETRY == 0x0004);
    assert!(IFACE_AUDIO == 0x0005);
    assert!(IFACE_SMP == 0x0006);
    assert!(IFACE_DEVICE == 0x0007);
    assert!(IFACE_NET == 0x0008);

    assert!(PIZZA_TCP_CLOSED == 0);
    assert!(PIZZA_TCP_CONNECTING == 1);
    assert!(PIZZA_TCP_ESTABLISHED == 2);
    assert!(PIZZA_TCP_CLOSE_WAIT == 3);
    assert!(PIZZA_TCP_CLOSING == 4);
    assert!(PIZZA_TCP_LISTEN == 5);

    assert!(MAX_GPIOS == 55);
    assert!(PIN_FREE == 0);
    assert!(PIN_OWNER_KERNEL == 1);
    assert!(PIN_OWNER_APP == 2);

    // Particiones PSRAM congeladas para /bin
    assert!(map::APP_CODE_OFFSET == 4 * 1024 * 1024);
    assert!(map::APP_CODE_MAX == 2 * 1024 * 1024);
    assert!(map::APP_HEAP_OFFSET == 6 * 1024 * 1024);
    assert!(map::APP_HEAP_MAX == 2 * 1024 * 1024);
};

// Invariantes de layout binario exacto para target RV32 (ILP32 / punteros de 4 bytes)
#[cfg(target_pointer_width = "32")]
const _: () = {
    // --- Tipos de datos C (`#[repr(C)]`) ---
    assert!(size_of::<InputEvent>() == 20);
    assert!(align_of::<InputEvent>() == 4);
    assert!(offset_of!(InputEvent, kind) == 0);
    assert!(offset_of!(InputEvent, x) == 4);
    assert!(offset_of!(InputEvent, y) == 8);
    assert!(offset_of!(InputEvent, key) == 12);
    assert!(offset_of!(InputEvent, flags) == 16);

    assert!(size_of::<AppSurface>() == 12);
    assert!(align_of::<AppSurface>() == 4);
    assert!(offset_of!(AppSurface, fb_ptr) == 0);
    assert!(offset_of!(AppSurface, width) == 4);
    assert!(offset_of!(AppSurface, height) == 6);
    assert!(offset_of!(AppSurface, stride_px) == 8);
    assert!(offset_of!(AppSurface, orientation) == 10);
    assert!(offset_of!(AppSurface, ready) == 11);

    assert!(size_of::<PizzaFileStat>() == 8);
    assert!(align_of::<PizzaFileStat>() == 4);
    assert!(offset_of!(PizzaFileStat, size) == 0);
    assert!(offset_of!(PizzaFileStat, is_dir) == 4);

    assert!(size_of::<PizzaDirEntry>() == 88);
    assert!(align_of::<PizzaDirEntry>() == 4);
    assert!(offset_of!(PizzaDirEntry, name) == 0);
    assert!(offset_of!(PizzaDirEntry, name_len) == 80);
    assert!(offset_of!(PizzaDirEntry, is_dir) == 81);
    assert!(offset_of!(PizzaDirEntry, size) == 84);

    assert!(size_of::<TelemetrySnapshot>() == 52);
    assert!(align_of::<TelemetrySnapshot>() == 4);
    assert!(offset_of!(TelemetrySnapshot, valid_mask) == 0);
    assert!(offset_of!(TelemetrySnapshot, rtc_year) == 4);
    assert!(offset_of!(TelemetrySnapshot, rtc_ok) == 11);
    assert!(offset_of!(TelemetrySnapshot, vbus_mv) == 16);
    assert!(offset_of!(TelemetrySnapshot, vbat_mv) == 20);
    assert!(offset_of!(TelemetrySnapshot, bat_pct) == 24);
    assert!(offset_of!(TelemetrySnapshot, accel_mg) == 28);
    assert!(offset_of!(TelemetrySnapshot, temp_dc) == 34);
    assert!(offset_of!(TelemetrySnapshot, gyro_mdps) == 36);
    assert!(offset_of!(TelemetrySnapshot, updated_ms) == 48);

    // --- Vtable raíz `PizzaApi` ---
    assert!(size_of::<PizzaApi>() == 60);
    assert!(align_of::<PizzaApi>() == 4);
    assert!(offset_of!(PizzaApi, magic) == 0);
    assert!(offset_of!(PizzaApi, abi_version) == 4);
    assert!(offset_of!(PizzaApi, struct_size) == 8);
    assert!(offset_of!(PizzaApi, _reserved) == 12);
    assert!(offset_of!(PizzaApi, query_interface) == 16);
    assert!(offset_of!(PizzaApi, log_write) == 20);
    assert!(offset_of!(PizzaApi, uptime_ms) == 24);
    assert!(offset_of!(PizzaApi, uptime_us) == 28);
    assert!(offset_of!(PizzaApi, sleep_ms) == 32);
    assert!(offset_of!(PizzaApi, yield_kernel) == 36);
    assert!(offset_of!(PizzaApi, alloc) == 40);
    assert!(offset_of!(PizzaApi, arena_used) == 44);
    assert!(offset_of!(PizzaApi, arena_free) == 48);
    assert!(offset_of!(PizzaApi, led_set) == 52);
    assert!(offset_of!(PizzaApi, backlight_set) == 56);

    // --- Sub-interfaces versionadas ---
    assert!(size_of::<PizzaDisplayApi>() == 64);
    assert!(align_of::<PizzaDisplayApi>() == 4);
    assert!(offset_of!(PizzaDisplayApi, acquire) == 8);
    assert!(offset_of!(PizzaDisplayApi, draw_text) == 36);
    assert!(offset_of!(PizzaDisplayApi, present_rect) == 40);
    assert!(offset_of!(PizzaDisplayApi, draw_text_bg) == 44);
    assert!(offset_of!(PizzaDisplayApi, measure_text) == 48);
    assert!(offset_of!(PizzaDisplayApi, blit_rgb565) == 52);
    assert!(offset_of!(PizzaDisplayApi, blit_rgb565_scaled) == 56);
    assert!(offset_of!(PizzaDisplayApi, present_scaled_rgb565) == 60);

    assert!(size_of::<PizzaInputApi>() == 20);
    assert!(align_of::<PizzaInputApi>() == 4);
    assert!(offset_of!(PizzaInputApi, poll) == 8);
    assert!(offset_of!(PizzaInputApi, pending) == 16);

    assert!(size_of::<PizzaFsApi>() == 52);
    assert!(align_of::<PizzaFsApi>() == 4);
    assert!(offset_of!(PizzaFsApi, open) == 8);
    assert!(offset_of!(PizzaFsApi, close) == 40);
    assert!(offset_of!(PizzaFsApi, rename) == 44);
    assert!(offset_of!(PizzaFsApi, mkdir) == 48);

    assert!(size_of::<PizzaTelemetryApi>() == 16);
    assert!(align_of::<PizzaTelemetryApi>() == 4);
    assert!(offset_of!(PizzaTelemetryApi, snapshot) == 8);
    assert!(offset_of!(PizzaTelemetryApi, rtc_set) == 12);

    assert!(size_of::<PizzaAudioApi>() == 44);
    assert!(align_of::<PizzaAudioApi>() == 4);
    assert!(offset_of!(PizzaAudioApi, init) == 8);
    assert!(offset_of!(PizzaAudioApi, stop) == 24);
    assert!(offset_of!(PizzaAudioApi, pcm_open) == 28);
    assert!(offset_of!(PizzaAudioApi, pcm_write) == 32);
    assert!(offset_of!(PizzaAudioApi, pcm_queued) == 36);
    assert!(offset_of!(PizzaAudioApi, pcm_close) == 40);

    assert!(size_of::<PizzaSmpApi>() == 20);
    assert!(align_of::<PizzaSmpApi>() == 4);
    assert!(offset_of!(PizzaSmpApi, hart_id) == 8);
    assert!(offset_of!(PizzaSmpApi, wait) == 16);

    assert!(size_of::<PizzaDeviceApi>() == 40);
    assert!(align_of::<PizzaDeviceApi>() == 4);
    assert!(offset_of!(PizzaDeviceApi, dev_open) == 8);
    assert!(offset_of!(PizzaDeviceApi, pin_status) == 28);
    assert!(offset_of!(PizzaDeviceApi, pin_claim) == 32);
    assert!(offset_of!(PizzaDeviceApi, pin_release) == 36);

    assert!(size_of::<NetInfo>() == 20);
    assert!(align_of::<NetInfo>() == 1);
    assert!(offset_of!(NetInfo, bound) == 0);
    assert!(offset_of!(NetInfo, ip) == 4);
    assert!(offset_of!(NetInfo, dns) == 16);

    assert!(size_of::<PizzaNetApi>() == 68);
    assert!(align_of::<PizzaNetApi>() == 4);
    assert!(offset_of!(PizzaNetApi, status) == 8);
    assert!(offset_of!(PizzaNetApi, http_get_to_file) == 20);
    assert!(offset_of!(PizzaNetApi, tcp_connect) == 24);
    assert!(offset_of!(PizzaNetApi, udp_close) == 56);
    assert!(offset_of!(PizzaNetApi, tcp_listen) == 60);
    assert!(offset_of!(PizzaNetApi, tcp_accept) == 64);
};
