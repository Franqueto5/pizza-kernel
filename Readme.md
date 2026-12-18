# pizza-kernel

Microkernel *bare-metal* modular en Rust (`#![no_std]`, `#![no_main]`, edición 2024) construido desde cero para la **Seeed Studio reTerminal D1001** (**ESP32-P4** revisión de silicio `v1.3`), priorizando arquitectura limpia, comprensión de *internals* de SO/hardware y drivers reutilizables tipo "navaja suiza".

---

## Hardware objetivo (Seeed Studio reTerminal D1001)

* **MCU:** ESP32-P4 dual-core RISC-V (`riscv32imafc`, silicio `v1.3` / eco2 @ 360 MHz, cristal 40 MHz)
* **Memoria:** 32 MB QSPI Flash + 32 MiB PSRAM externa + arena de heap estática de 64 KiB en L2MEM
* **Consola / Flasheo:** USB-Serial-JTAG integrado (y terminal táctil en pantalla)

| Subsistema | Chip / Bus | Pines ESP32-P4 |
| :--- | :--- | :--- |
| **LED RGB** | GPIO | R=`GPIO22`, G=`GPIO36`, B=`GPIO23` |
| **Botón POWER** | GPIO + IRQ | `GPIO3` (sleep/wake pantalla + touch) |
| **I2C0 / I2C1** | Master *bare-metal* | I2C0: `GPIO37`/`GPIO38` · I2C1: `GPIO20`/`GPIO21` |
| **Expansor GPIO** | PCA9535 (`0x20`, I2C1) | INT=`GPIO14` (backlight, `LCD_3V3`, `LCD_RST`, touch reset) |
| **RTC** | PCF8563 (I2C1) | Hora y fecha persistente |
| **IMU 6 ejes** | LSM6DS3TR-C (I2C1) | Acelerómetro, giroscopio y temperatura |
| **Energía / Batería** | LP\_ADC SAR1 + GPIO | `GPIO17`, `GPIO18`, `GPIO4`, `GPIO15` (VBUS, VBAT, carga) |
| **Panel táctil** | GSL3670 (I2C1) | INT=`GPIO16` (multitouch hasta 3 dedos) |
| **Pantalla LCD** | MIPI-DSI 2-lane JD9365DA-H3 | 800×1280 RGB888, 1200 Mbps / 60 MHz + VDMA CH0 |
| **microSD (64 GB SDXC)** | `SDHOST` Slot 0 (4-bit + IDMAC) | CLK=`GPIO43`, CMD=`GPIO44`, D0..3=`GPIO39..42`, DET=`GPIO45`, PWR=`GPIO46`, `LDO_VO4` |

---

## Arquitectura

* **Patrón *Slices + EventBus*:** Cada subsistema implementa el trait `Slice` (`name()`, `on_event(&mut self, event: &Event, bus: &mut EventBus)`). `drivers/` y `services/` nunca se importan entre sí; toda coordinación viaja por `Event` en `src/kernel/`.
* **ISRs deterministas:** Ninguna interrupción toca el heap ni imprime por consola; solo limpian flags de hardware y actualizan atómicos o *ring buffers* estáticos protegidos con `critical_section::Mutex`.
* **Memoria acotada y bajo consumo:** Heap `embedded_alloc::LlffHeap` sobre una arena estática de 64 KiB en `.bss` (sin colisión con el stack RISC-V). El bucle de Core 0 vacía eventos y ejecuta `wfi` cuando está inactivo.
* **Multicore / SMP:** Core 1 arranca con stack propio (`CORE1_STACK`) y atiende llamadas IPC síncronas y trabajos asíncronos en segundo plano sin bloquear Core 0.
* **VFS tipado sobre FAT32 (`PIZZAOS`):** Formateador y driver FAT32 propios (8.3 + LFN) compatibles con Windows/Linux/macOS, con 5 carpetas raíz que definen tipo de archivo y permisos:
  * `/bin` (`EXEC`) · `/img` (`IMG`) · `/vid` (`VID`) · `/cfg` (`CFG`, lectura/escritura) · `/logs` (`LOG`, lectura/escritura)
  * **Resolución sin extensión por *stem*:** `bin example`, `vid wallpaper`, `cat /cfg/readme`.
  * **Unicidad de *stem* por carpeta:** no se permiten dos archivos con el mismo nombre base y distinta extensión dentro de la misma carpeta (`DuplicateStem`), ni cruzar operaciones no permitidas (`PermissionDenied`).

---

## Estado del proyecto (Fases)

- [x] **Fase 1 — Bring-up:** `boot`, `console` con timestamps, `system` (`uptime_ms`, `wfi`, `reboot`).
- [x] **Fase 2 — Timer / IRQ:** `TIMG0` (tick rápido 25 ms + tick de sistema 1 Hz).
- [x] **Fase 3 — Memoria:** Arena estática de 64 KiB (`LlffHeap`) + `MemoryMonitor`.
- [x] **Fase 4 — EventBus:** Cola de eventos en `kernel/` + `Heartbeat`.
- [x] **Fase 5 — Shell USB-Serial-JTAG y GPIO:** RX por IRQ + LED RGB + botón POWER con IRQ.
- [x] **Fase 6 — I2C, Expansor y Sensores:** Master I2C0/I2C1 *bare-metal*, PCA9535, PCF8563 (RTC), LSM6DS3TR-C (IMU) y monitor de batería/VBUS (LP\_ADC).
- [x] **Fase 7 — PSRAM y Touch:** 32 MiB PSRAM + controlador táctil GSL3670 multitouch calibrado.
- [x] **Fase 8 — Display MIPI-DSI y Motor GFX 2D:** JD9365DA-H3 800×1280 RGB888 estable sin parpadeo, rotación 0/90/180/270°, layout responsive en contenedores, texto con *word-wrap* y *Dashboard* en vivo.
- [x] **Fase 9 — Gestión de pantalla y Terminal táctil:** Sleep/wake coordinado (botón POWER), gesto de 2 dedos en esquinas y terminal interactiva con teclado español en pantalla.
- [x] **Fase 10 — Multicore / SMP:** Core 1 activo con IPC síncrono (`ping`, `bench` 1.99x) y tareas asíncronas en segundo plano (`bg`).
- [x] **Fase 11 — microSD 64 GB, FAT32 y VFS tipado:** Driver `SDHOST` Slot 0 4-bit + IDMAC *bare-metal*, formateador FAT32 (`sd format confirm`), lectura/escritura 8.3 + LFN y VFS con permisos y unicidad de *stem*.
- [ ] **Próximos hitos:** Coprocesador ESP32-C6 sobre `SDHOST` Slot 1 (Wi-Fi/BLE), carga por USB-Serial y visores/loaders reales para `/img`, `/vid` y `/bin`.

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
| **microSD / VFS** | `sd <init\|info\|dump [lba]\|format confirm>`, `ls [carpeta]`, `cat /<cfg\|logs>/<archivo>`, `write /<carpeta>/<archivo> <texto>`, `rm /<carpeta>/<archivo>`, `bin <nombre>`, `img <nombre>`, `vid <nombre>` |

---

## Estructura del proyecto

```text
├── .cargo/config.toml       # Target RISC-V, runner espflash, rustflags y MIN_CHIP_REVISION=103
├── app_desc.x               # Linker script para ubicar .rodata_desc al inicio de RODATA
├── Cargo.toml               # Dependencias fijadas (esp-hal-p4-pre-v3, esp-println, embedded-alloc)
└── src/
    ├── main.rs              # Bring-up del hardware, arranque de Core 1 y registro de slices
    ├── kernel/              # EventBus, trait Slice y enum Event desacoplado
    ├── platform/            # boot, console, system, timer, memory (heap 64 KiB), psram, smp
    ├── drivers/             # gpio (rgb_led, button), i2c, expander, sensors (rtc, imu, power),
    │                        # touch, display (MIPI-DSI JD9365), sdhost (DW-MSHC IDMAC), sd
    ├── fs/                  # fat32 (formateador + R/W 8.3/LFN), vfs (carpetas tipadas y permisos)
    ├── gfx/                 # Canvas 2D, font, layout responsive, dashboard, terminal + teclado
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
* **Salida serial por USB-JTAG:** `esp-println` se compila con `default-features = false` y la feature `"jtag-serial"`.
