# pizza-kernel

Kernel monolítico modular *bare-metal* en Rust (`#![no_std]`, `#![no_main]`, edición 2024) con bus de eventos cooperativo en Core 0 y *sandbox* por hardware RISC-V U-mode/PMP + *bounce buffers* DMA para ejecutables nativos `/bin`, construido desde cero para la **Seeed Studio reTerminal D1001** (**ESP32-P4 rev `v1.3`**) sin crates externos de red ni códecs.

> **Alcance arquitectónico real:** Drivers, FAT32, display/compositor y el stack TCP/IP embebido corren en M-mode dentro del mismo binario en Core 0 (separados por un DAG acíclico de módulos). El aislamiento por hardware (**RISC-V U-mode + 16 PMP + vDSO `ecall` + bounce buffers DMA**) protege al kernel frente a binarios `/bin` en Core 0 y trabajos `IFACE_SMP` en Core 1.

## Qué corre hoy en la placa (ESP32-P4 v1.3)

| Capacidad | Estado | Evidencia / Medida |
| :--- | :--- | :--- |
| Arranque + SMP Core 1 + 21 slices | **Verificado en silicio** | Boot `264 ms`, Core 1 en `267 ms` (`stack=8 KiB`), heap `13.5 / 64 KiB` |
| microSD 4-bit + FAT32 + `/cfg/init.rc` | **Verificado en silicio** | SDXC `64 GB` (`58.2 GiB`) auto-montada en `622 ms` |
| ESP32-C6 Wi-Fi + DHCP + DNS + SNTP → RTC | **Verificado en silicio** | SDIO 4-bit @ 10 MHz (`v2.3.2`), DNS `52 ms`, SNTP `12 ms` → RTC PCF8563 |
| Display MIPI-DSI 800×1280 + Touch GSL3670 | **Verificado en silicio** | JD9365 `1200 Mbps / 40 MHz` RGB565, FW táctil `22.9 KB` en `963 ms` |
| HTTP OTA `wget` → FAT32 | **Verificado en silicio** | `13,720 B` en `89 ms` (~154 KB/s) directo a `/bin` |
| Video `/vid` AVI MJPEG + Audio ES8311 | **Verificado en silicio** | **`26 fps` a `1280×720` con audio** (`hw_jpeg` + `hw_ppa` + `I2S0`) |
| Sandbox CPU U-mode + 16 PMP (Core 0 + Core 1) | **Verificado en silicio** | **`bin pmp_test` 23/23 PASS** sin reiniciar + `smp ping 134 µs` |
| Frontera DMA / ABI (PPA + FS + Net + Device) | **Verificado en silicio** | **`bin pmp_test dma` 21/21 PASS** en `182 ms` (`APP_DMA_BOUNCE` + `sdhost::DMA_BUF`) |
| Apps `/bin` reales (`/bin/elev_wifi`, `/bin/ui_demo`) | **Verificado en silicio** | `elev_wifi` (`43.9 KB`, UDP+HTTP+SD+PPA) y `ui_demo` (`78.8 KB`, UI C 4 pestañas) |
| Tests unitarios de host (sin hardware) | **Verificado en host (`x86_64`)** | **30/30 PASS** sobre `bounds.rs`, `elf.rs`, `fat32.rs`, `net.rs`, `bus.rs`, `touch_tracker.rs` y `pizza-sdk` (UI + Game SDK) |

### Qué NO está probado todavía y límites conocidos

- **Pendiente de re-verificación en placa (compilado y validado en host):** mejoras táctiles de Fase 39 (tracker multitouch 5 dedos + `FallingEdge` + release ~22 ms + key rollover), `/bin/ui_demo_rs` (`68.9 KiB` ELF32 Rust) y `/bin/raycast_demo` (`21.8 KiB` ELF32 C — ya arrancado en placa, pendiente re-prueba con multitouch real).
- **Experimental / NO probado en hardware:** `"uart1"` / RS-485 (`src/drivers/uart1.rs`), desconectado por defecto (`PIZZA_ERR_NOT_READY`) hasta asignar 2 pines `PIN_FREE` en `src/main.rs`.
- **Stack de red de laboratorio (solo LAN):** pool estático en `.bss` de 4 TCP + 4 UDP, MSS `440 B`, ventana fija, backoff RTO hasta `8 s`, sin TLS ni control de congestión completo. Sirve para OTA/telemetría en LAN local; **no es una frontera de seguridad de red**.

Capturas literales de consola `COM4` y auditoría de los 5 motores DMA en [`docs/HARDWARE_VERIFICATION.md`](docs/HARDWARE_VERIFICATION.md).

---

## Compilación, flasheo y tests de host

```bash
# 1) Requisitos (espflash 4.2.0 exacto: 3.x es pre-silicio FPGA y 4.7+ exige ESP32-P4 v3.0)
rustup target add riscv32imafc-unknown-none-elf
cargo install espflash --version 4.2.0 --locked

# 2) Compilar, flashear y abrir monitor (auto-detecta puerto; usar ESPFLASH_PORT=COM4 si hay varios)
cargo run --release

# 3) Tests unitarios en host (sin hardware, 30/30 PASS; en Linux usar --target x86_64-unknown-linux-gnu)
cargo test --manifest-path sdk/pizza-sdk/Cargo.toml --target x86_64-pc-windows-msvc
cargo test --manifest-path tests/host-tests/Cargo.toml --target x86_64-pc-windows-msvc
```

---

## Arquitectura en resumen

* **DAG acíclico de 9 capas (0 ciclos):** `platform`, `media`, `kernel`, `gfx`, `net`, `fs`, `abi`, `drivers`, `services`. `services/` y `abi/` nunca importan `drivers/` ni `esp_hal`.
* **Bus cooperativo en Core 0 (`src/kernel/bus.rs`):** `EventBus` (64 slots, `Event <= 72 B`) es exclusivo de Core 0 fuera de ISR; las ISRs y Core 1 empujan a atómicos/ring buffers propios drenados en `Kernel::poll_once()`. `DROPPED_EVENTS` cuenta descartes sin locks ni consola dentro de `emit()`.
* **Mapa fijo de 32 MiB PSRAM (`src/platform/psram.rs`, alineado a 64 B):** `0..4 MiB` `FB0`/`FB1` MIPI-DSI, `4..6 MiB` `APP_CODE`, `6..8 MiB` `APP_HEAP`, `8..16 MiB` `NET_DL`, `16..24 MiB` `MEDIA_RAW`, `24..26 MiB` `APP_SHADOW_FB` (`pmp11`), `26..28 MiB` `APP_DMA_BOUNCE` (exclusivo DMA del kernel, fuera de PMP U-mode).
* **Aislamiento CPU + DMA para `/bin`:** Ejecución en RISC-V U-mode en Core 0 y Core 1 con 16 entradas PMP (`gran=128 B`), página vDSO `ecall` de 4 KiB en Flash (`-R-X`), stacks aislados (`24 KiB` Core 0 / `8 KiB` Core 1 con zona roja de 256 B) y **cero punteros de usuario en descriptores DMA** (`APP_DMA_BOUNCE` en PPA, `DMA_BUF` 32 KiB en SDHOST/microSD/Wi-Fi C6, `BUFS` en I2S0, offsets fijos en MIPI-DSI y `hw_jpeg` no expuesto a `/bin`).
* **ABI C v1 congelada + SDK freestanding (UI + Juegos):** `sdk/pizza_api.h` (`IFACE_DISPLAY` v3 PPA escalado, `IFACE_AUDIO` v2 PCM streaming), `sdk/pizza_helpers.h`, `sdk/pizza_contracts.h`, `sdk/pizza_http.h`, `sdk/pizza_ui.h`, `sdk/pizza_game.h` + `sdk/pizza_libc_shim.h` (C99/C++17) y `sdk/pizza-sdk` (Rust `#![no_std]` con paridad 1-a-1 en `ui` y `game`).

---

## Hardware objetivo (reTerminal D1001)

| Subsistema | Chip / Bus | Pines ESP32-P4 |
| :--- | :--- | :--- |
| **MCU / Memoria** | ESP32-P4 v1.3 RV32IMAFC @ 360 MHz | 32 MB QSPI Flash · 32 MiB PSRAM · 64 KiB heap L2MEM |
| **LED RGB / POWER** | GPIO + IRQ | R=`22`, G=`36`, B=`23` · POWER=`GPIO3` |
| **I2C0 / I2C1** | Master *bare-metal* | I2C0: `37`/`38` · I2C1: `20`/`21` |
| **Expansor / RTC / IMU** | PCA9535 (`0x20`), PCF8563 (`0x51`), LSM6DS3TR-C (`0x6A`) | I2C1 · INT=`GPIO14` |
| **Energía / Touch** | LP\_ADC SAR1 · GSL3670 (I2C1) | Power=`17, 18, 4, 15` · Touch INT=`GPIO16` |
| **Display LCD** | MIPI-DSI 2-lane JD9365DA-H3 | 800×1280 RGB565 LE, 1200 Mbps + VDMA CH0 |
| **microSD (Slot 0)** | `SDHOST` 4-bit + IDMAC | CLK=`43`, CMD=`44`, D0..3=`39..42`, DET=`45`, PWR=`46`, `LDO_VO4` |
| **Wi-Fi (Slot 1)** | ESP32-C6 SDIO 4-bit @ 10 MHz | CLK=`11`, CMD=`6`, D0..3=`7..10`, BOOT=`12`, PU=`13` |
| **Audio** | ES8311 (`0x18`) + NS4150B + `I2S0` + GDMA CH0 | MCLK=`33`, SCLK=`32`, LRCK=`31`, SDIN=`30` |
| **Pines libres (`/bin`)** | `PIN_FREE` (`PizzaDeviceApi`) | `0, 1, 2, 5, 19, 24..29, 34, 35, 49..54` |

*(Particularidades `v1.3`: `ESP_HAL_CONFIG_MIN_CHIP_REVISION="103"`, `app_desc.x` en `0x40000020`, `LDO_VO4` re-habilitado para SDHOST y reloj I2S0 `40 MHz / (3 + 271/499)` = `44099.97 Hz`.)*

---

## Comandos principales de consola (USB-JTAG y terminal táctil)

* **Sistema / Diagnóstico:** `help`, `info`, `mem`, `uptime`, `pmp`, `psram <info|test>`, `sleep <ms>`, `initrc <show|run|set|add|clear>`, `reboot`
* **Hardware / Pantalla:** `led`, `i2c`, `exp`, `bl`, `rtc`, `imu`, `power`, `touch`, `disp <init|demo|rot>`, `dash`, `term`, `smp <status|ping|bench|bg>`, `arbiter`
* **Storage / Media / `/bin`:** `sd <init|info|format confirm>`, `ls`, `cat`, `write`, `rm`, `bin <app> [args...]`, `img`, `aud`, `vid`, `audio`
* **Red LAN:** `c6`, `wifi`, `net`, `ping`, `dns`, `ntp`, `wget <url> <carpeta>`
* **Rescate ante apps `/bin`:** `3× Ctrl+C` en USB-JTAG o **POWER >= 1.5 s** abortan limpiamente sin reiniciar (`MWDT0` hardware a `8 s`).

---

## Documentación y estructura

* [`docs/HARDWARE_VERIFICATION.md`](docs/HARDWARE_VERIFICATION.md) — Logs reales de `COM4`, auditoría de los 5 motores DMA y comandos de host tests.
* [`docs/ABI_V1.md`](docs/ABI_V1.md) — Contrato binario congelado ABI C v1 (`IFACE_DISPLAY` v3, `IFACE_FS` v3, `IFACE_NET` v3, `IFACE_AUDIO` v2, `IFACE_TELEMETRY` v2).
* [`docs/BIN_DEV_GUIDE.md`](docs/BIN_DEV_GUIDE.md) — Guía autocontenida para escribir apps `/bin` y juegos en Rust, C y C++17.
* [`docs/CHANGELOG.md`](docs/CHANGELOG.md) — Historial completo de desarrollo (Fases 1–39).
* [`Agents.md`](Agents.md) — Reglas de arquitectura e invariantes de desarrollo.

```text
├── .cargo/config.toml        # Target riscv32imafc, runner auto-detect y MIN_CHIP_REVISION=103
├── docs/                     # HARDWARE_VERIFICATION, ABI_V1, BIN_DEV_GUIDE, CHANGELOG
├── sdk/                      # pizza_api.h, helpers, contracts, http, ui/, game/, libc_shim, pizza-sdk/ (13 tests), examples/
├── tests/host-tests/         # 17 tests de host sobre bounds.rs, elf.rs, fat32.rs, net.rs, bus.rs y touch_tracker.rs reales
└── src/
    ├── abi/                  # types, bounds, registry, guard, sys_{display,fs,net,misc}, contract, elf, vdso
    ├── kernel/               # EventBus (Core 0, sin ISR), Slice, Event, Arbiter, runtime, touch_tracker
    ├── platform/             # app_guard (U-mode/PMP), boot, console, system, timer, memory, psram, smp, cache
    ├── drivers/              # gpio, i2c, expander, sensors, touch, display, hw_jpeg, hw_ppa, sdhost, sd, c6, audio, uart1
    ├── fs/  gfx/  net/  media/  services/
```
