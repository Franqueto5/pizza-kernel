# pizza-kernel

Microkernel *bare-metal* modular en Rust (`#![no_std]`, `#![no_main]`, edición 2024) construido desde cero para la **Seeed Studio reTerminal D1001** (**ESP32-P4** revisión de silicio `v1.3`), priorizando arquitectura limpia, comprensión de *internals* de SO/hardware y drivers reutilizables tipo "navaja suiza".

---

## Hardware objetivo (Seeed Studio reTerminal D1001)

* **MCU:** ESP32-P4 dual-core RISC-V (`riscv32imafc`, silicio `v1.3` / eco2 @ 360 MHz, cristal 40 MHz)
* **Memoria:** 32 MB QSPI Flash + 32 MiB PSRAM externa (particionada fija) + arena de heap estática de 64 KiB en L2MEM
* **Consola / Flasheo:** USB-Serial-JTAG integrado (y terminal táctil en pantalla)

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
| **Pantalla LCD** | MIPI-DSI 2-lane JD9365DA-H3 | 800×1280 RGB888 `[B,G,R]`, 1200 Mbps / 60 MHz + VDMA CH0 |
| **microSD (64 GB SDXC)** | `SDHOST` Slot 0 (4-bit + IDMAC) | CLK=`GPIO43`, CMD=`GPIO44`, D0..3=`GPIO39..42`, DET=`GPIO45`, PWR=`GPIO46`, `LDO_VO4` |
| **Wi-Fi (Coprocesador)** | ESP32-C6 (`SDHOST` Slot 1, SDIO 4-bit @ 10 MHz) | CLK=`GPIO11`, CMD=`GPIO6`, D0..3=`GPIO7..10`, BOOT=`GPIO12`, PU=`GPIO13`, RX=`GPIO47`, TX=`GPIO48` (ESP-Hosted-MCU v2.3.2) |
| **Audio** | ES8311 DAC (`0x18`, I2C1) + NS4150B + `I2S0` + `AHB-GDMA CH0` | MCLK=`GPIO33` (sig 26), SCLK=`GPIO32` (sig 25), LRCK=`GPIO31` (sig 27), SDIN=`GPIO30` (sig 28) |

---

## Arquitectura

* **Patrón *Slices + EventBus*:** Cada subsistema implementa el trait `Slice` (`name()`, `on_event(&mut self, event: &Event, bus: &mut EventBus)`). `drivers/` y `services/` nunca se importan entre sí; toda coordinación viaja por `Event` en `src/kernel/`. Los subsistemas puros sin hardware viven en la raíz (`src/fs/`, `src/gfx/`, `src/net/`, `src/media/`).
* **ISRs deterministas:** Ninguna interrupción toca el heap ni imprime por consola; solo limpian flags de hardware y actualizan atómicos o *ring buffers* estáticos protegidos con `critical_section::Mutex`.
* **Memoria acotada y mapa fijo de 32 MiB PSRAM (alineado a 64 B):**
  * Heap `embedded_alloc::LlffHeap` sobre una arena estática de 64 KiB en `.bss`. Core 0 vacía eventos y ejecuta `wfi` en reposo.
  * `0..6 MiB`: Display doble framebuffer (`FB0` + `FB1`, `3_072_000 B` c/u).
  * `8..16 MiB`: `NET_DL` (staging HTTP `wget`).
  * `16..24 MiB`: `MEDIA_RAW` (archivo crudo leído desde microSD `/img`, `/aud`, `/vid`).
  * `24..32 MiB`: `MEDIA_RGB` (superficie decodificada BGR888 lista para `Canvas`).
* **Multicore / SMP y Arbiter:** Core 1 corre con stack propio (`CORE1_STACK`) para IPC síncrono y tareas en segundo plano. `src/kernel/arbiter.rs` coordina la exclusividad de `SDHOST_BUS` (microSD Slot 0 vs. ESP32-C6 Slot 1) y el bloqueo `SD_WRITE`.
* **VFS tipado sobre FAT32 (`PIZZAOS`):** Formateador y driver FAT32 propios (8.3 + LFN hasta 78 chars) compatibles con Windows/Linux/macOS, con **6 carpetas raíz** que definen tipo de archivo, permisos y validación por *magic bytes* en escritura y apertura:
  * `/bin` (`EXEC`, ELF RISC-V 32-bit) · `/img` (`IMG`, JPEG/BMP/PNG/QOI) · `/aud` (`AUD`, WAV PCM) · `/vid` (`VID`, MJPEG/AVI/MP4/MKV) · `/cfg` (`CFG`, texto R/W) · `/logs` (`LOG`, texto R/W)
  * **Creación automática de carpetas faltantes (`create_dir`):** Al montar una SD ya formateada, el VFS crea carpetas nuevas (ej. `/aud`) sin necesidad de reformatear.
  * **Resolución por *stem* único:** `img foto`, `aud tema`, `cat /cfg/readme` (sin duplicados por extensión dentro de la misma carpeta).
* **Red y Multimedia sin crates externos:** Stack TCP/IP completo *bare-metal* (`Eth`, `ARP`, `IPv4`, `UDP`, `DHCP`, `ICMP`, `DNS`, `TCP`, `HTTP/1.0 wget`) en `src/net/` y decoders modulares en `src/media/` (`bmp`, `jpeg`, `wav` con resampleo entero Q16 a 44.1 kHz).

---

## Estado del proyecto (Fases)

- [x] **Fase 1 — Bring-up:** `boot`, `console` con timestamps, `system` (`uptime_ms`, `wfi`, `reboot`).
- [x] **Fase 2 — Timer / IRQ:** `TIMG0` (tick rápido `FastTick` 25 ms + tick de sistema 1 Hz).
- [x] **Fase 3 — Memoria:** Arena estática de 64 KiB (`LlffHeap`) + `MemoryMonitor`.
- [x] **Fase 4 — EventBus:** Cola de eventos en `kernel/` + `Heartbeat`.
- [x] **Fase 5 — Shell USB-Serial-JTAG y GPIO:** RX por IRQ + LED RGB + botón POWER con IRQ.
- [x] **Fase 6 — I2C, Expansor y Sensores:** Master I2C0/I2C1 *bare-metal*, PCA9535, PCF8563 (RTC), LSM6DS3TR-C (IMU) y monitor de batería/VBUS (LP\_ADC).
- [x] **Fase 7 — PSRAM y Touch:** 32 MiB PSRAM + controlador táctil GSL3670 multitouch calibrado.
- [x] **Fase 8 — Display MIPI-DSI y Motor GFX 2D:** JD9365DA-H3 800×1280 RGB888 estable sin parpadeo, rotación 0/90/180/270°, layout responsive en contenedores, texto con *word-wrap* y *Dashboard* en vivo.
- [x] **Fase 9 — Gestión de pantalla y Terminal táctil:** Sleep/wake coordinado (botón POWER), gesto de 2 dedos en esquinas y terminal interactiva con teclado español en pantalla.
- [x] **Fase 10 — Multicore / SMP:** Core 1 activo con IPC síncrono (`ping`, `bench` 1.99x) y tareas asíncronas en segundo plano (`bg`).
- [x] **Fase 11 — microSD 64 GB, FAT32 y VFS tipado:** Driver `SDHOST` Slot 0 4-bit + IDMAC *bare-metal*, formateador FAT32 (`sd format confirm`), lectura/escritura 8.3 + LFN y VFS con permisos, *magic bytes* y unicidad de *stem*.
- [x] **Fase 12 — Arbiter, ESP32-C6 Wi-Fi y Stack TCP/IP *bare-metal*:** Máquina de estados `SDHOST_BUS`/`SD_WRITE`, enlace SDIO 4-bit @ 10 MHz (ESP-Hosted-MCU v2.3.2), Wi-Fi (`scan`, `connect`), DHCP, ping ICMP, DNS y `wget` HTTP directo a PSRAM y FAT32.
- [x] **Fase 13 — Visor multimedia modular (`/img`):** Decoders `src/media/{bmp,jpeg}.rs`, carga a `MEDIA_RAW`/`MEDIA_RGB`, `Canvas::blit_bgr_fit` y rotación en vivo.
- [x] **Fase 14 — Audio *bare-metal* (`/aud`):**
  - **14.1:** Códec ES8311 (`0x18`) + amplificador NS4150B (`ExpPin::EnPa`) + driver `I2S0` Master TX 44.1 kHz 16-bit con anillo circular continuo `AHB-GDMA CH0` (8 slots × 2048 B = 16 KiB en L2MEM).
  - **14.2:** Motor de streaming PCM no-bloqueante alimentado en cada `FastTick` (25 ms) con respeto de `mute` y `audio stop`, decoder modular WAV PCM (`src/media/wav.rs`, 8/16-bit mono/stereo con resampleo lineal entero Q16) y carpeta tipada `/aud` con `create_dir` automático.
- [ ] **Próximos hitos:**
  - **Fase 15 — Video `/vid`:** Reproducción MJPEG con pista de audio opcional, lectura multi-bloque `CMD18` en `sdhost`/`fat32`, decodificación en paralelo en Core 1 SMP y evaluación del acelerador JPEG HW (`0x5008_6000`).
  - **Futuro:** Más codecs en `src/media/` (`png`, `qoi`, JPEG Progressive `SOF2`), loader ELF RISC-V 32-bit para `/bin` y evolución del `Arbiter` hacia scheduler de tareas.

---

## Comandos de consola

Disponibles tanto por **USB-Serial-JTAG** como desde la **terminal táctil** (gesto de 2 dedos simultáneos en esquinas con la pantalla encendida; botón **POWER** para encender/apagar pantalla y touch):

| Categoría | Comandos |
| :--- | :--- |
| **Sistema** | `help`, `info`, `mem`, `uptime`, `hb`, `psram <info\|test>`, `reboot` |
| **GPIO / I2C** | `led <color\|on\|off\|toggle\|status>`, `i2c <scan [0\|1]\|whoami>`, `exp <status\|lcd on\|lcd off>`, `bl <on\|off>` |
| **Sensores** | `rtc [get \| set YYYY-MM-DD HH:MM:SS]`, `imu [read\|live]`, `power` / `bat`, `touch <init\|read\|live>` |
| **Pantalla / UI** | `disp <init\|bist\|bars\|demo\|rot 0\|90\|180\|270\|vpg\|regs\|fill color>`, `dash [on\|off\|toggle]`, `term [on\|off\|toggle]` |
| **SMP (Core 1)** | `smp [status\|ping\|bench\|bg [1..200]]` (alias `cpu`) |
| **Arbiter** | `arbiter [status\|lock\|unlock]` |
| **microSD / VFS** | `sd <init\|info\|dump [lba]\|format confirm>`, `ls [carpeta]`, `cat /<cfg\|logs>/<archivo>`, `write /<carpeta>/<archivo> <texto>`, `rm /<carpeta>/<archivo>`, `bin <nombre>`, `img <nombre>`, `aud <nombre>`, `vid <nombre>` |
| **Wi-Fi / Red** | `c6 <init\|status\|regs\|open\|rx\|reset>`, `wifi <scan\|mac\|status\|disconnect\|-ssid:<red> [-pwd:<clave>]>`, `net [status\|dhcp]` (alias `ip`), `ping <a.b.c.d>`, `dns <host>`, `wget <http://host[:puerto]/ruta> </bin\|/img\|/aud\|/vid\|/cfg\|/logs>[/archivo]` |
| **Audio** | `audio <init\|status\|vol 0..100\|mute\|unmute\|amp on\|off\|beep [hz] [ms]\|test\|stop>`, `aud <nombre>` |

---

## Estructura del proyecto

```text
├── .cargo/config.toml       # Target RISC-V, runner espflash, rustflags y MIN_CHIP_REVISION=103
├── app_desc.x               # Linker script para ubicar .rodata_desc al inicio de RODATA
├── Cargo.toml               # Dependencias fijadas (esp-hal-p4-pre-v3, esp-println, embedded-alloc)
└── src/
    ├── main.rs              # Bring-up del hardware, arranque de Core 1 y registro de slices
    ├── kernel/              # EventBus, trait Slice, enum Event y Arbiter (SDHOST_BUS / SD_WRITE)
    ├── platform/            # boot, console, system, timer, memory (heap 64 KiB), psram, smp
    ├── drivers/             # gpio (rgb_led, button), i2c, expander, sensors (rtc, imu, power),
    │                        # touch, display (MIPI-DSI JD9365), sdhost (DW-MSHC IDMAC), sd,
    │                        # c6 / c6_proto (ESP-Hosted SDIO), es8311, i2s0, audio
    ├── fs/                  # fat32 (formateador + R/W 8.3/LFN + create_dir), vfs (6 carpetas tipadas)
    ├── gfx/                 # Canvas 2D, font, layout responsive, dashboard, terminal + teclado
    ├── net/                 # Stack TCP/IP bare-metal (Eth/ARP/IPv4/UDP/DHCP/ICMP/DNS/TCP/HTTP wget)
    ├── media/               # Decoders modulares sin heap (bmp, jpeg, wav con resampleo Q16)
    └── services/            # shell (RX IRQ + parser), heartbeat, dashboard, screen, terminal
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
4. **Reconectar monitor sin reiniciar el chip** (útil en Windows si el puerto cierra brevemente al cambiar relojes):
   ```bash
   espflash monitor --port COM4 --no-reset
   ```

---

## Particularidades del ESP32-P4 v1.3 (pre-v3.0)

* **Revisión de chip (`.cargo/config.toml`):** `ESP_HAL_CONFIG_MIN_CHIP_REVISION = "103"` evita que `esp-hal-p4-pre-v3` compile el *workaround* `Zcmp` de `v3.0+` sobre el CSR `0x347` (`mintthresh`), inexistente en `v1.3`.
* **ESP-IDF App Descriptor (`app_desc.x` + `src/platform/boot.rs`):** Fuerza `.rodata_desc` (`esp_app_desc`) al inicio de `RODATA` (`0x40000020`) para que el bootloader valide la imagen.
* **Relojes PLL/ICG en `v1.3`:** Tanto el MIPI-DSI (`display.rs`) como `SDHOST` (`sdhost.rs`) fijan `PMU.imm_hp_ck_power` (`tie_high_xpd_pll`, `tie_high_xpd_pll_i2c`, `tie_high_global_pll_icg = 0xF`) para que funcionen de forma independiente.
* **LDO `VO4` (`VDD_IO_5` / `VDD_SDIO`):** `Psram::new()` apaga `ext_ldo[4]` (`PMU +0x1D8/+0x1DC`) durante el arranque; `SdCard` vuelve a habilitarlo a 3.3 V antes de energizar `U11` (`SY6280AAC`) y levantar `SDHOST` Slot 0.
* **Reloj TX de `I2S0` en `v1.3`:** Usa `XTAL 40 MHz` como única fuente válida con el *workaround* de doble división de `i2s_ll.h` (`40 MHz / (3 + 271/499) = 11.289593 MHz` → `44_099.97 Hz`, error `0.6 ppm`), `PERI_CLK_CTRL14[19]=1` (`mst_clk_sel=TX`) y `LP_CLKRST_HP_CLK_CTRL[12]=1`, alimentado por `AHB-GDMA CH0` (periférico `3`) en L2MEM con `Cache_WriteBack_Addr`.
* **Salida serial por USB-JTAG:** `esp-println` se compila con `default-features = false` y la feature `"jtag-serial"`.
