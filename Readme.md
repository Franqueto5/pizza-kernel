# pizza-kernel

Firmware *bare-metal* en Rust (`no_std`) para **ESP32-P4 revisión de silicio `v1.3`**.

## Hardware objetivo

* **MCU:** ESP32-P4 (revisión `v1.3`, dual-core RISC-V `riscv32imafc`)
* **Cristal:** 40 MHz
* **Flash:** 32 MB (SPI DIO @ 40 MHz)
* **Consola / Flasheo:** USB-Serial-JTAG integrado

## Requisitos del entorno

1. **Toolchain de Rust con el target RISC-V:**
   ```bash
   rustup target add riscv32imafc-unknown-none-elf
   ```
2. **`espflash` versión exacta `4.2.0`:**
   ```bash
   cargo install espflash --version 4.2.0 --locked
   ```
   > **Importante:** No usar `espflash` `3.x` (trae un bootloader pre-silicio de FPGA) ni `4.7.0+` (exige revisión mínima de chip `v3.0`).

## Compilación y flasheo

1. Ajustá el puerto serial en `.cargo/config.toml` si tu placa no aparece en `COM4` (en Linux/macOS, por ejemplo `/dev/ttyACM0`).
2. Compilá, flasheá y abrí el monitor serial:
   ```bash
   cargo run --release
   ```
3. Si Windows cierra el puerto serial (`os error 22`) durante el cambio de relojes al iniciar, reconectá el monitor sin reiniciar el chip:
   ```bash
   espflash monitor --port COM4 --no-reset
   ```

## Particularidades del ESP32-P4 v1.3 (pre-v3.0)

Esta base incorpora tres ajustes obligatorios para evitar fallos de arranque y excepciones en silicio pre-v3.0:

* **Revisión de chip en compilación (`.cargo/config.toml`):** Se define `ESP_HAL_CONFIG_MIN_CHIP_REVISION = "103"` (`major * 100 + minor`). Sin esta variable, `esp-sync-p4-pre-v3` y `esp-hal-p4-pre-v3` compilan el *workaround* de `Zcmp` para `v3.0+` que accede al CSR `0x347` (`mintthresh`), inexistente en `v1.3`, disparando `Illegal instruction (2)`.
* **ESP-IDF App Descriptor (`app_desc.x` + `src/main.rs`):** El linker script `app_desc.x` fuerza la sección `.rodata_desc` (exportada como símbolo `esp_app_desc`) al inicio de `RODATA` (`0x40000020`) para que `espflash 4.2.0` y el bootloader ESP-IDF v5.4.1 validen la imagen correctamente.
* **Salida serial por USB-JTAG (`Cargo.toml`):** `esp-println` se compila con `default-features = false` y la feature `"jtag-serial"` para emitir logs por el puerto USB integrado en lugar de UART0.

## Estructura del proyecto

* `src/main.rs` — Punto de entrada (`#[esp_hal::main]`) y definición manual de `ESP_APP_DESC`.
* `app_desc.x` — Script de enlazado para ubicar `.rodata_desc` antes de `.rodata`.
* `.cargo/config.toml` — Target, *runner* de `espflash`, `rustflags` y `ESP_HAL_CONFIG_MIN_CHIP_REVISION`.
* `Cargo.toml` / `Cargo.lock` — Dependencias fijadas (`esp-hal-p4-pre-v3`, `esp-println`).