# pizza-kernel

Microkernel *bare-metal* modular en Rust (`#![no_std]`, `#![no_main]`, edición 2024) construido desde cero para la **Seeed Studio reTerminal D1001** (**ESP32-P4** revisión de silicio `v1.3`), priorizando arquitectura limpia, comprensión de *internals* de SO/hardware, ABI binaria C estable para apps nativas `/bin` y drivers reutilizables sin crates externos de protocolo o códec.

---

## Hardware objetivo (Seeed Studio reTerminal D1001)

* **MCU:** ESP32-P4 dual-core RISC-V (`riscv32imafc`, silicio `v1.3` / eco2 @ 360 MHz, cristal 40 MHz)
* **Memoria:** 32 MB QSPI Flash + 32 MiB PSRAM externa (particionada fija y verificada en compilación) + arena de heap estática de 64 KiB en L2MEM
* **Consola / Flasheo:** USB-Serial-JTAG integrado (shell interactiva + canal binario `"usb_serial"` para `/bin`) y terminal táctil en pantalla

| Subsistema | Chip / Bus | Pines ESP32-P4 |
| :--- | :--- | :--- |
| **LED RGB** | GPIO | R=`GPIO22`, G=`GPIO36`, B=`GPIO23` |
| **Botón POWER** | GPIO + IRQ | `GPIO3` (sleep/wake pantalla + touch) |
| **I2C0 / I2C1** | Master *bare-metal* | I2C0: `GPIO37`/`GPIO38` · I2C1: `GPIO20`/`GPIO21` |
| **Expansor GPIO** | PCA9535 (`0x20`, I2C1) | INT=`GPIO14` (backlight, `LCD_3V3`, `LCD_RST`, touch reset, `EXP_GPO11` = `CTRL` amp NS4150B) |
| **RTC** | PCF8563 (`0x51`, I2C1) | Hora y fecha persistente |
| **IMU 6 ejes** | LSM6DS3TR-C (`0x6A`, I2C1) | Acelerómetro, giroscopio y temperatura |
| **Energía / Batería** | LP\_ADC SAR1 + GPIO | `GPIO17`, `GPIO18`, `GPIO4`, `GPIO15` (VBUS, VBAT, carga) |
| **Panel táctil** | GSL3670 (I2C1) | INT=`GPIO16` (multitouch hasta 3 dedos) |
| **Pantalla LCD** | MIPI-DSI 2-lane JD9365DA-H3 | 800×1280 RGB565 LE (`2 B/px`), 1200 Mbps / 60 MHz + VDMA CH0 |
| **microSD (64 GB SDXC)** | `SDHOST` Slot 0 (4-bit + IDMAC) | CLK=`GPIO43`, CMD=`GPIO44`, D0..3=`GPIO39..42`, DET=`GPIO45`, PWR=`GPIO46`, `LDO_VO4` |
| **Wi-Fi (Coprocesador)** | ESP32-C6 (`SDHOST` Slot 1, SDIO 4-bit @ 10 MHz) | CLK=`GPIO11`, CMD=`GPIO6`, D0..3=`GPIO7..10`, BOOT=`GPIO12`, PU=`GPIO13`, RX=`GPIO47`, TX=`GPIO48` (ESP-Hosted-MCU v2.3.2) |
| **Audio** | ES8311 DAC (`0x18`, I2C1) + NS4150B + `I2S0` + `AHB-GDMA CH0` | MCLK=`GPIO33` (sig 26), SCLK=`GPIO32` (sig 25), LRCK=`GPIO31` (sig 27), SDIN=`GPIO30` (sig 28) |
| **Pines libres (`/bin`)** | `PIN_FREE` (`PizzaDeviceApi`) | `0, 1, 2, 5, 19, 24, 25, 26, 27, 28, 29, 34, 35, 49, 50, 51, 52, 53, 54` |

---

## Arquitectura

* **Patrón *Slices + EventBus* con DAG acíclico (0 ciclos):** Cada subsistema implementa `Slice` (`name()`, `on_event(&mut self, event: &Event, bus: &mut EventBus)`). `services/` y `abi/` nunca importan `drivers/` ni `esp_hal`; toda coordinación viaja por `Event` (`<= 72 B`) en `src/kernel/`.
* **ISRs deterministas:** Ninguna interrupción toca el heap ni imprime por consola; solo limpian flags de hardware y actualizan atómicos o *ring buffers* estáticos protegidos con `critical_section::Mutex`.
* **Mapa fijo de 32 MiB PSRAM (alineado a 64 B, verificado por `const _` en `src/platform/psram.rs`):**
  * `0..4 MiB`: Doble framebuffer MIPI-DSI RGB565 (`FB0` @ `0 MiB`, `FB1` @ `2 MiB`, `2_048_000 B` c/u).
  * `4..8 MiB`: Zona exclusiva para binarios nativos `/bin` (`4..6 MiB` `APP_CODE`, `6..8 MiB` `APP_HEAP` reseteable).
  * `8..16 MiB`: `NET_DL` (staging HTTP `wget`).
  * `16..24 MiB`: `MEDIA_RAW` (imagen/audio crudo o sub-particiones de video + `VIDEO_PCM_RING` de 1 MiB).
  * `24..32 MiB`: `MEDIA_RGB` (2 slots de 4 MiB en video; primeros 2 MiB reutilizados como `APP_SHADOW_FB_OFFSET` estable para apps `/bin`).
* **Runtime `/bin` y ABI C v1 (`src/abi.rs`, `src/abi/contract.rs`, `docs/ABI_V1.md`):** Loader ELF32 RISC-V estricto (`PT_LOAD`), `argc`/`argv` reales (hasta 16 args), `FdTable` (8 FDs), `PizzaDeviceApi` (`"i2c0"`, `"i2c1"`, `"gpio"`, `"usb_serial"`), `IFACE_NET` v2 (sockets TCP/UDP no bloqueantes) y SDK en Rust (`sdk/pizza-sdk`) + C/C++ (`sdk/pizza_api.h`, `sdk/pizza_helpers.h`).
* **VFS tipado sobre FAT32 (`PIZZAOS`):** 6 carpetas raíz (`/bin`, `/img`, `/aud`, `/vid`, `/cfg`, `/logs`), auto-montaje al arranque y script de inicio `/cfg/init.rc`.
* **Red y Multimedia sin crates externos:** Stack TCP/IP *bare-metal* (`Eth`, `ARP`, `IPv4`, `UDP`, `DHCP`, `ICMP`, `DNS`, `TCP`, `HTTP/1.0 wget` + pool de 4 sockets TCP y 4 UDP en `.bss`), auto-reintento Wi-Fi (hasta 4 intentos) y decoders en `src/media/` (`bmp`, `jpeg`, `wav`, `avi` + aceleradores HW JPEG/PPA).

---

## Estado del proyecto (Fases unificadas 1–21)

### Etapa I — Bring-up de Hardware y Subsistemas Base (Fases 1–15)
- [x] **Fase 1 — Bring-up:** `boot`, `console` con timestamps, `system` (`uptime_ms`, `wfi`, `reboot`).
- [x] **Fase 2 — Timer / IRQ:** `TIMG0` (`FastTick` 25 ms, `MediaTick` 5 ms bajo demanda y tick de sistema 1 Hz).
- [x] **Fase 3 — Memoria:** Arena estática de 64 KiB (`LlffHeap`) + `MemoryMonitor`.
- [x] **Fase 4 — EventBus:** Cola de eventos en `kernel/` + `Heartbeat`.
- [x] **Fase 5 — Shell USB-Serial-JTAG y GPIO:** RX por IRQ + LED RGB + botón POWER con IRQ.
- [x] **Fase 6 — I2C, Expansor y Sensores:** Master I2C0/I2C1 *bare-metal*, PCA9535, PCF8563 (RTC), LSM6DS3TR-C (IMU) y monitor de batería/VBUS (LP\_ADC).
- [x] **Fase 7 — PSRAM y Touch:** 32 MiB PSRAM + controlador táctil GSL3670 multitouch calibrado.
- [x] **Fase 8 — Display MIPI-DSI y Motor GFX 2D:** JD9365DA-H3 800×1280 RGB565 estable sin parpadeo, rotación 0/90/180/270°, layout responsive y *Dashboard* en vivo.
- [x] **Fase 9 — Gestión de pantalla y Terminal táctil:** Sleep/wake coordinado (botón POWER), gesto de 2 dedos en esquinas y terminal interactiva con teclado español en pantalla.
- [x] **Fase 10 — Multicore / SMP:** Core 1 activo con stack propio (`16 KiB`), IPC síncrono (`ping`, `bench`) y tareas en segundo plano (`bg`).
- [x] **Fase 11 — microSD 64 GB, FAT32 y VFS tipado:** Driver `SDHOST` Slot 0 4-bit + IDMAC *bare-metal*, formateador FAT32, 8.3 + LFN y VFS con 6 carpetas tipadas.
- [x] **Fase 12 — Arbiter, ESP32-C6 Wi-Fi y Stack TCP/IP *bare-metal*:** `SDHOST_BUS`/`SD_WRITE`, SDIO 4-bit @ 10 MHz (ESP-Hosted-MCU v2.3.2), Wi-Fi, DHCP, ICMP ping, DNS y `wget` HTTP directo a PSRAM/FAT32.
- [x] **Fase 13 — Visor multimedia modular (`/img`):** Decoders `src/media/{bmp,jpeg}.rs`, `MEDIA_RAW`/`MEDIA_RGB` y rotación en vivo.
- [x] **Fase 14 — Audio *bare-metal* (`/aud`):** ES8311 + NS4150B + `I2S0` 44.1 kHz 16-bit con anillo `AHB-GDMA CH0` + decoder WAV PCM con resampleo Q16.
- [x] **Fase 15 — Video `/vid` y aceleración HW:** Reproducción AVI MJPEG con audio PCM en streaming (`src/media/avi.rs`, `src/fs/video_stream.rs`), lectura multi-bloque `CMD18` y drivers HW JPEG (`hw_jpeg.rs`) + PPA (`hw_ppa.rs`).

### Etapa II — Plataforma `/bin`, ABI v1, SDK y Red Avanzada (Fases 16–21)
- [x] **Fase 16 — Refactorización modular, Loader ELF32 y ABI C v1:** 58/58 ítems cerrados, DAG 0 ciclos, `Event <= 72 B`, partición PSRAM `4..8 MiB` (`APP_CODE`/`APP_HEAP`), `FdTable`, loader ELF32 RISC-V (`src/abi/elf.rs`), `src/abi.rs`, `sdk/pizza_api.h` y `sdk/pizza_app.ld`.
- [x] **Fase 17 — Contrato ABI v1, `argc`/`argv` y `pizza-sdk`:** Guardias en compilación (`src/abi/contract.rs`), especificación `docs/ABI_V1.md`, parser real de argumentos (hasta 16 args con comillas) y crate Rust 2024 cero-dependencias `sdk/pizza-sdk`.
- [x] **Fase 18 — Hardware en `/bin` y `IFACE_NET` v1:** Dispositivos `"i2c0"`, `"i2c1"` y `"gpio"` (`PIN_OWNER_APP`) vía `PizzaDeviceApi` + `IFACE_NET` v1 (`status`, `dns_resolve`, `ping`, `http_get_to_file`).
- [x] **Fase 19 — Auto-montaje SD y `/cfg/init.rc`:** Montaje automático de microSD al arranque + runner no bloqueante de scripts (`sleep <ms>`, `initrc show|run|stop|clear|set|add`).
- [x] **Fase 20 — `"usb_serial"`, `pizza_helpers.h`, Shadow FB y Wi-Fi auto-retry:** Canal serie binario de alta velocidad sin pasar por `EventBus` (ring ISR 2 KiB + RX 4 KiB + TX 64 B), header C11/C++17 `sdk/pizza_helpers.h`, shadow framebuffer persistente `APP_SHADOW_FB_OFFSET` (cero parpadeo en redibujado parcial entre `FB0`/`FB1`) y reintento automático Wi-Fi (4 intentos, `1200 ms`).
- [x] **Fase 21 — Sockets TCP/UDP bidireccionales (`IFACE_NET` v2):** Pool estático en `.bss` (`src/net/sockets.rs`, 4 TCP + 4 UDP, 0 B de heap), extensión append-only retrocompatible de `PizzaNetApi` v2 (`tcp_connect/send/recv/close/state`, `udp_open/send_to/recv_from/close`), cierre automático en `AppExecGuard::drop`, wrappers en `pizza_helpers.h` y `pizza-sdk` (`TcpStream`, `UdpSocket`), y sincronización integral de documentación.

### Próximos hitos propuestos
- [ ] **Fase 22 (candidato A) — Audio PCM personalizado para `/bin`:** Dispositivo `"audio_pcm"` (o `IFACE_AUDIO` v2) sobre el ring DMA I2S0 existente para streaming WAV/síntesis en tiempo real.
- [ ] **Fase 22 (candidato B) — Buses físicos adicionales en pines libres:** `"uart"`, `"pwm"` (LEDC), `"spi"` y `"adc"` registrados vía `PizzaDeviceApi` con protección `pin_claim()`.

---

## Comandos de consola

Disponibles tanto por **USB-Serial-JTAG** como desde la **terminal táctil** (gesto de 2 dedos simultáneos en esquinas; botón **POWER** para encender/apagar pantalla y touch; **POWER mantenido >= 3 s** o **5× `Ctrl+C` en `COM4`** como rescate de emergencia ante bloqueos en `/bin`):

| Categoría | Comandos |
| :--- | :--- |
| **Sistema** | `help`, `info`, `mem`, `uptime`, `hb`, `psram <info\|test>`, `sleep <ms>`, `reboot` |
| **Inicio (`/cfg/init.rc`)** | `initrc <show\|run\|stop\|clear\|set <cmds>\|add <cmd>>` |
| **GPIO / I2C** | `led <color\|on\|off\|toggle\|status>`, `i2c <scan [0\|1]\|whoami>`, `exp <status\|lcd on\|lcd off>`, `bl <on\|off>` |
| **Sensores** | `rtc [get \| set YYYY-MM-DD HH:MM:SS]`, `imu [read\|live]`, `power` / `bat`, `touch <init\|read\|live>` |
| **Pantalla / UI** | `disp <init\|bist\|bars\|demo\|rot 0\|90\|180\|270\|vpg\|regs\|fill color>`, `dash [on\|off\|toggle]`, `term [on\|off\|toggle]` |
| **SMP (Core 1)** | `smp [status\|ping\|bench\|bg [1..200]]` (alias `cpu`) |
| **Arbiter** | `arbiter [status\|lock\|unlock]` |
| **microSD / VFS / `/bin`** | `sd <init\|info\|dump [lba]\|format confirm>`, `ls [carpeta]`, `cat /<cfg\|logs>/<archivo>`, `write /<carpeta>/<archivo> <texto>`, `rm /<carpeta>/<archivo>`, `bin <nombre> [args...]`, `img <nombre>`, `aud <nombre>`, `vid <nombre>` |
| **Wi-Fi / Red** | `c6 <init\|status\|regs\|open\|rx\|reset>`, `wifi <scan\|mac\|status\|disconnect\|-ssid:<red> [-pwd:<clave>]>`, `net [status\|dhcp]` (alias `ip`), `ping <a.b.c.d>`, `dns <host>`, `wget <http://host[:puerto]/ruta> </bin\|/img\|/aud\|/vid\|/cfg\|/logs>[/archivo]` |
| **Audio** | `audio <init\|status\|vol 0..100\|mute\|unmute\|amp on\|off\|beep [hz] [ms]\|test\|stop>`, `aud <nombre>` |

---

## Estructura del proyecto

```text
├── .cargo/config.toml       # Target RISC-V, runner espflash, rustflags y MIN_CHIP_REVISION=103
├── app_desc.x               # Linker script para ubicar .rodata_desc al inicio de RODATA
├── Cargo.toml               # Dependencias fijadas (esp-hal-p4-pre-v3, esp-println, embedded-alloc)
├── Agents.md                # Contexto técnico vivo y reglas de arquitectura para desarrollo
├── docs/
│   ├── ABI_V1.md            # Contrato binario congelado PizzaOS ABI v1 + IFACE_NET v2
│   └── BIN_DEV_GUIDE.md     # Guía completa de desarrollo de apps /bin en Rust, C y C++17
├── sdk/
│   ├── pizza_api.h          # Cabecera C ABI v1 (+ IFACE_NET v2) con static_assert RV32
│   ├── pizza_helpers.h      # Helpers header-only C99/C11/C++17 (0 libc)
│   ├── pizza_app.ld         # Linker script para binarios /bin en PSRAM (0x48400000)
│   ├── pizza-sdk/           # Crate Rust 2024 #![no_std] sin dependencias externas
│   └── examples/            # Ejemplos hello_c y hello_rs
└── src/
    ├── main.rs              # Bring-up del hardware, arranque de Core 1 y registro de slices
    ├── abi/                 # contract.rs (guardias RV32) y elf.rs (loader ELF32 PT_LOAD)
    ├── abi.rs               # Capa ABI C v1, PizzaDeviceApi, IFACE_NET v2 y AppExecGuard
    ├── kernel/              # EventBus, trait Slice, enum Event, Arbiter y runtime compartido
    ├── platform/            # boot, console, system, timer, memory, psram, smp, usb_rx, cache, irqs
    ├── drivers/             # gpio, i2c, expander, sensors, touch, display, hw_jpeg, hw_ppa,
    │                        # sdhost, sd, c6/c6_proto, es8311, i2s0, audio
    ├── fs/                  # fat32, vfs, fd (FdTable), video_stream
    ├── gfx/                 # Canvas 2D RGB565, font, layout, dashboard, terminal + teclado
    ├── net/                 # dns, tcp_http (wget) y sockets (pool TCP/UDP en .bss)
    ├── media/               # Decoders modulares sin heap (bmp, jpeg, wav, avi)
    └── services/            # shell, compositor, sysmon, dashboard, screen, terminal
```

---

## Requisitos, compilación y flasheo

1. **Toolchain de Rust con target RISC-V:**
   ```bash
   rustup target add riscv32imafc-unknown-none-elf
   ```
2. **`espflash` versión exacta `4.2.0`:**
   ```bash
   cargo install espflash --version 4.2.0 --locked
   ```
   > **Importante:** No usar `espflash` `3.x` (bootloader pre-silicio FPGA) ni `4.7.0+` (exige revisión mínima de chip `v3.0`).
3. **Compilar, flashear y abrir monitor** (ajustá el puerto en `.cargo/config.toml` si no es `COM4`):
   ```bash
   cargo run --release
   ```
4. **Reconectar monitor sin reiniciar el chip:**
   ```bash
   espflash monitor --port COM4 --no-reset
   ```

---

## Particularidades del ESP32-P4 v1.3 (pre-v3.0)

* **Revisión de chip (`.cargo/config.toml`):** `ESP_HAL_CONFIG_MIN_CHIP_REVISION = "103"` evita que `esp-hal-p4-pre-v3` compile el *workaround* `Zcmp` de `v3.0+` sobre el CSR `0x347` (`mintthresh`), inexistente en `v1.3`.
* **ESP-IDF App Descriptor (`app_desc.x` + `src/platform/boot.rs`):** Fuerza `.rodata_desc` (`esp_app_desc`) al inicio de `RODATA` (`0x40000020`) para que el bootloader valide la imagen.
* **Relojes PLL/ICG en `v1.3`:** Tanto el MIPI-DSI (`display.rs`) como `SDHOST` (`sdhost.rs`) fijan `PMU.imm_hp_ck_power` (`tie_high_xpd_pll`, `tie_high_xpd_pll_i2c`, `tie_high_global_pll_icg = 0xF`) para funcionar de forma independiente.
* **LDO `VO4` (`VDD_IO_5` / `VDD_SDIO`):** `Psram::new()` apaga `ext_ldo[4]` (`PMU +0x1D8/+0x1DC`) durante el arranque; `SdCard` vuelve a habilitarlo a 3.3 V antes de energizar `U11` (`SY6280AAC`) y levantar `SDHOST` Slot 0.
* **Reloj TX de `I2S0` en `v1.3`:** Usa `XTAL 40 MHz` con el *workaround* de doble división de `i2s_ll.h` (`40 MHz / (3 + 271/499) = 11.289593 MHz` → `44_099.97 Hz`, error `0.6 ppm`), alimentado por `AHB-GDMA CH0` en L2MEM con `Cache_WriteBack_Addr`.
* **Salida serial por USB-JTAG:** `esp-println` se compila con `default-features = false` y la feature `"jtag-serial"`.
