# Contexto técnico y reglas de desarrollo — `pizza-kernel`

**Objetivo:** Microkernel *bare-metal* modular en Rust (`#![no_std]`, `#![no_main]`, edición 2024) para la **Seeed Studio reTerminal D1001** (**ESP32-P4 v1.3 / eco2**), priorizando arquitectura limpia, comprensión de *internals* de SO/hardware, ABI C estable para binarios `/bin` y cero dependencias externas de protocolos o códecs.

---

## Hardware y toolchain

- **MCU:** ESP32-P4 dual-core RISC-V (`riscv32imafc-unknown-none-elf`, silicio `v1.3`, 360 MHz, 40 MHz XTAL).
- **Memoria:** 32 MB QSPI Flash, 32 MiB PSRAM (mapa fijo en `src/platform/psram.rs`), 768 KiB L2MEM (incluye arena de heap estática de 64 KiB `LlffHeap`).
- **Dependencias fijadas (`Cargo.toml`):** `esp-hal = { package = "esp-hal-p4-pre-v3", version = "1.1.0-p4v13.2", features = ["esp32p4", "unstable"] }`, `critical-section = "1.2"`, `embedded-alloc = "0.7"`, `esp-println = "0.19"`.
  - **Regla estricta:** Cero crates externos de protocolos de red o códecs multimedia.
  - En `esp-hal-p4-pre-v3`, `UsbSerialJtag::write` devuelve `Result<(), _>` (no `Result<usize, _>`), por lo que el TX binario fragmenta en bloques de 64 B.
- **Compilación y flasheo:** Windows PowerShell con `cargo run --release` (`espflash 4.2.0` exacto en `COM4`). Exigir siempre **0 errores y 0 warnings**.

---

## Invariantes de arquitectura (obligatorias en cada fase)

1. **DAG acíclico (0 ciclos):**
   - `platform -> []`
   - `media -> [platform]`
   - `kernel -> [platform]`
   - `gfx -> [kernel]`
   - `net -> [kernel, platform]`
   - `fs -> [kernel, media, platform]`
   - `abi -> [gfx, kernel, net, platform]`
   - `drivers -> [abi, fs, gfx, kernel, media, net, platform]`
   - `services -> [gfx, kernel, media, net, platform]`
   - **`services/` y `abi/` NUNCA importan `drivers/` ni `esp_hal`.** Los puentes síncronos viajan por `kernel::runtime` + `Event` (`FsCommand::FdSync`, `NetCommand::SocketSync`).
2. **Tamaño de `Event`:** `size_of::<Event>() <= 72 B` (payloads grandes van en `Box<...>` o en `kernel::runtime`).
3. **ISRs deterministas:** Jamás allocar en heap ni imprimir desde una ISR; solo limpiar flags HW y empujar a atómicos o ring buffers estáticos.
4. **Dual-core y `wfi`:** Nunca sostener `critical_section` global cruzando `wfi()` ni a través de I/O bloqueante.
5. **Rust 2024:** En patrones sobre `&Event` usar `&Event::...`; evitar paréntesis redundantes en `if let` (solo usarlos cuando `let ... else` los requiera).
6. **Heap de 64 KiB:** Buffers grandes (>1 KiB) de red, audio o video deben vivir en `.bss` (L2MEM) o en su partición dedicada de PSRAM, nunca dentro de structs en el heap de 64 KiB.
7. **Sincronización de documentación:** En **cada actualización o fase nueva**, actualizar en el mismo parche todos los archivos `.md` del repositorio (`Readme.md`, `Agents.md`, `docs/ABI_V1.md` y `docs/BIN_DEV_GUIDE.md`) manteniendo una única numeración lineal de fases.

---

## Mapa fijo de PSRAM (32 MiB, alineado a 64 B)

- `0..4 MiB`: `FB0` (`0 MiB`) y `FB1` (`2 MiB`) — MIPI-DSI RGB565 (`800×1280×2 = 2_048_000 B` c/u).
- `4..8 MiB`: `APP_CODE` (`4..6 MiB`) y `APP_HEAP` (`6..8 MiB`, reseteable en `AppExecGuard`).
- `8..16 MiB`: `NET_DL` (staging HTTP `wget`).
- `16..24 MiB`: `MEDIA_RAW` (incluye `VIDEO_FRAME_BUF`, `VIDEO_PCM_STAGE` y `VIDEO_PCM_RING` de 1 MiB).
- `24..32 MiB`: `MEDIA_RGB` (2 slots de 4 MiB en video; primeros 2 MiB reutilizados como `APP_SHADOW_FB_OFFSET` persistente para apps `/bin` para eliminar parpadeo por ping-pong `FB0`/`FB1`).

---

## Estado actual (Fase 21 completada — numeración unificada)

- **Fases 1–15 (Hardware & Media):** Bring-up, TIMG0, Heap 64 KiB, EventBus, Shell USB-JTAG + GPIO, I2C0/I2C1 + PCA9535/RTC/IMU/Power, PSRAM + Touch GSL3670, MIPI-DSI RGB565 + GFX 2D + Dashboard, Screen + Terminal táctil, SMP Core 1, microSD 4-bit + FAT32 + VFS (6 carpetas), Arbiter + ESP32-C6 SDIO Wi-Fi + TCP/IP + HTTP `wget`, Visor `/img`, Audio ES8311 + I2S0 + WAV `/aud`, Video `/vid` AVI MJPEG + HW JPEG/PPA.
- **Fase 16:** Refactorización modular (58/58 ítems, DAG 0 ciclos), loader ELF32 RISC-V (`src/abi/elf.rs`), `FdTable`, ABI C v1 (`src/abi.rs`, `sdk/pizza_api.h`, `sdk/pizza_app.ld`).
- **Fase 17:** Guardias en compilación `src/abi/contract.rs`, `docs/ABI_V1.md`, `argc`/`argv` reales (16 args con comillas) y crate `sdk/pizza-sdk`.
- **Fase 18:** Dispositivos `"i2c0"`, `"i2c1"`, `"gpio"` (`PIN_OWNER_APP`) vía `PizzaDeviceApi` + `IFACE_NET` v1 (`status`, `dns_resolve`, `ping`, `http_get_to_file`).
- **Fase 19:** Auto-montaje microSD al arranque + runner no bloqueante `/cfg/init.rc` (`sleep`, `initrc`).
- **Fase 20:** Dispositivo `"usb_serial"` (ISR ring 2 KiB + RX ring 4 KiB + TX 64 B), `sdk/pizza_helpers.h` (C11/C++17), shadow framebuffer persistente (`APP_SHADOW_FB_OFFSET`) y auto-reintento Wi-Fi (4 intentos, `1200 ms`).
- **Fase 21 (actual):** Sockets **TCP/UDP bidireccionales no bloqueantes** (`src/net/sockets.rs`, 4 TCP + 4 UDP en `.bss`), `IFACE_NET` v2 append-only (`PizzaNetApi` = 60 B en RV32, offsets v1 intactos), cierre automático de sockets en `AppExecGuard::drop`, helpers en `sdk/pizza_helpers.h`, `TcpStream`/`UdpSocket` RAII en `sdk/pizza-sdk`, sincronización total de `.md` y endurecimiento de `ActiveView::App` (escape por hardware `POWER >= 3 s` en `TIMG0` ISR, rescate in-band `5× Ctrl+C` en `on_usb_rx`, bombeo cooperativo acotado cada 5 ms en `present()`/`usb_serial_read` y sincronización inicial limpia en `AppSyncSurface`).

---

## Próximos pasos posibles (Fase 22+)

1. **Audio PCM personalizado para `/bin`:** Dispositivo `"audio_pcm"` (o `IFACE_AUDIO` v2) reutilizando el ring DMA I2S0/ES8311 para reproducción WAV/síntesis desde apps nativas.
2. **Buses físicos adicionales en pines libres:** `"uart"`, `"pwm"` (LEDC), `"spi"` y `"adc"` registrados vía `abi::register_device` respetando la tabla de propiedad de los 19 pines `PIN_FREE`.
3. **HTTPS / TLS (decisión abierta):** Evaluar si habilitar excepción para un crate `#![no_std]` auditado (`embedded-tls`) o delegar TLS al coprocesador ESP32-C6.