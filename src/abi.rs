//! Capa ABI C estable (`PizzaApi` v1) para binarios nativos RISC-V cargados desde `/bin`.
//!
//! Submódulos internos (DAG acíclico, cero dependencias hacia `drivers/` o `esp_hal`):
//! - `types`: constantes ABI y vtables `#[repr(C)]` congeladas.
//! - `bounds`: validación pura de rangos de memoria ABI/DMA y rutas protegidas (testeable en host).
//! - `contract`: aserciones RV32 en compilación (`size_of`, `align_of`, `offset_of!`).
//! - `elf`: cargador y validador estricto ELF32 RISC-V W^X.
//! - `vdso`: página Flash de 4 KiB (`-R-X`) con 70 stubs `ecall` y las 9 tablas C v1.
//! - `registry`: registro dinámico de interfaces, dispositivos (`PizzaDeviceApi`), pines y `FsBackend`.
//! - `guard`: `AppExecGuard`, `APP_STACK` de 24 KiB, validación de punteros y `exec_elf_request`.
//! - `sys_display`, `sys_fs`, `sys_net`, `sys_misc`: implementaciones `extern "C"` de las syscalls.

#![allow(dead_code)]

pub(crate) mod bounds;
mod contract;
pub mod elf;
mod guard;
mod registry;
mod sys_display;
mod sys_fs;
mod sys_misc;
mod sys_net;
mod types;
mod vdso;

pub use guard::exec_elf_request;
pub use registry::{
    DeviceOps, init_board_pins, init_fs_backend, pin_owner, register_device,
    register_pin_reset_hook,
};
pub use types::*;

pub(crate) use sys_display::*;
pub(crate) use sys_fs::*;
pub(crate) use sys_misc::*;
pub(crate) use sys_net::*;

/// Puntero a la tabla raíz `PizzaApi` en la página vDSO (4 KiB `-R-X`) entregada a `pizza_main` en U-mode.
pub fn root_api() -> *const PizzaApi {
    vdso::root_api_ptr()
}
