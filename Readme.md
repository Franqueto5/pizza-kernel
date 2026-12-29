# pizza-kernel

Kernel monolítico modular *bare-metal* en Rust (`#![no_std]`, `#![no_main]`, edición 2024) con bus de eventos cooperativo y *sandbox* por hardware RISC-V U-mode/PMP para ejecutables nativos `/bin`, construido desde cero para la **Seeed Studio reTerminal D1001** (**ESP32-P4** revisión de silicio `v1.3`).

> **Alcance arquitectónico real:** Los drivers, FAT32, display/compositor y el stack TCP/IP embebido corren en M-mode dentro del mismo binario del kernel en Core 0, desacoplados por un DAG estricto de módulos (`Slice` + `EventBus`). El aislamiento por hardware (**RISC-V U-mode + 16 entradas PMP + vDSO `ecall`**) aplica a los binarios `/bin` tanto en Core 0 como en trabajos `IFACE_SMP` de Core 1.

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

## Qué corre hoy en la placa (evidencia medida en ESP32-P4 v1.3)

Resumen verificado en hardware real sobre la **reTerminal D1001** (capturas completas de consola `COM4` y pasos reproducibles en [`docs/HARDWARE_VERIFICATION.md`](docs/HARDWARE_VERIFICATION.md)):

| Capacidad | Estado real | Medida / Resultado |
| :--- | :--- | :--- |
| Arranque + SMP Core 1 + 21 slices | **Verificado en silicio** | Kernel arriba en `264 ms`, Core 1 en `267 ms` (`stack=8 KiB`), heap inicial `13.5 / 64 KiB` |
| microSD 4-bit + FAT32 + `/cfg/init.rc` | **Verificado en silicio** | SDXC `64 GB` (`58.2 GiB`) montada automáticamente en `622 ms` |
| ESP32-C6 Wi-Fi + DHCP + DNS + SNTP → RTC | **Verificado en silicio** | SDIO 4-bit @ 10 MHz (`v2.3.2`), DHCP, DNS `52 ms`, SNTP `12 ms` → RTC PCF8563 actualizado |
| Display MIPI-DSI 800×1280 + Touch GSL3670 | **Verificado en silicio** | JD9365 `1200 Mbps / 40 MHz` RGB565, FW táctil `22.9 KB` en `963 ms`, Dashboard `1 Hz` |
| HTTP OTA `wget` → FAT32 | **Verificado en silicio** | `13,720 B` en `89 ms` (~154 KB/s) hacia `/bin` |
| Video `/vid` AVI MJPEG + Audio ES8311 | **Verificado en silicio** | **`26 fps` a `1280×720` con audio** (commits `c606cdc` → `7bc9341`) |
| Sandbox HW RISC-V U-mode + 16 PMP (Core 0 + Core 1) | **Verificado en silicio** | **`bin pmp_test` 23/23 PASS** (14/14 Core 0 + 9/9 Core 1 `smp_all`/`smp_loop`) sin reiniciar + `smp ping 134 µs` |
| Apps `/bin` reales (`/bin/elev_wifi`, `/bin/ui_demo`) | **Verificado en silicio** | `elev_wifi` (`43.9 KB`, UDP+HTTP+SD+PPA) y `ui_demo` (`78.8 KB`, SDK UI C 4 pestañas) probados en placa |
| Tests unitarios de host (sin hardware) | **Verificado en host (`x86_64`)** | **19/19 PASS** sobre código real (`src/abi/elf.rs`, `src/fs/fat32.rs`, `src/net.rs`, `src/kernel/bus.rs`, `sdk/pizza-sdk`) |
| `/bin/ui_demo_rs` (demo Rust 4 pestañas) | **Compilado + validado en host** | `64.9 KiB` ELF32 W^X (`0` warnings, validado por `tests_elf`); pendiente ejecución interactiva en placa |
| `"uart1"` / RS-485 (`src/drivers/uart1.rs`) | **Experimental — NO probado** | Desconectado por defecto (`PIZZA_ERR_NOT_READY`) hasta asignar 2 pines `PIN_FREE` en `src/main.rs` |

---

## Arquitectura

* **Patrón *Slices + EventBus* con DAG acíclico (0 ciclos):** Cada subsistema implementa `Slice` (`name()`, `on_event(&mut self, event: &Event, bus: &mut EventBus)`). `services/` y `abi/` nunca importan `drivers/` ni `esp_hal`; toda coordinación viaja por `Event` (`<= 72 B`) en `src/kernel/`. `EventBus` (64 slots) lleva contador atómico de eventos descartados (`bus_dropped` en `info`) y `Kernel` protege `dispatch_pending`/`dispatch_immediate` contra reentrada.
* **ISRs deterministas:** Ninguna interrupción toca el heap ni imprime por consola; solo limpian flags de hardware y actualizan atómicos o *ring buffers* estáticos protegidos con `critical_section::Mutex`.
* **Mapa fijo de 32 MiB PSRAM (alineado a 64 B, verificado por `const _` en `src/platform/psram.rs`):**
  * `0..4 MiB`: Doble framebuffer MIPI-DSI RGB565 (`FB0` @ `0 MiB`, `FB1` @ `2 MiB`, `2_048_000 B` c/u).
  * `4..8 MiB`: Zona exclusiva para binarios nativos `/bin` (`4..6 MiB` `APP_CODE`, `6..8 MiB` `APP_HEAP` reseteable).
  * `8..16 MiB`: `NET_DL` (staging HTTP `wget`).
  * `16..24 MiB`: `MEDIA_RAW` (imagen/audio crudo o sub-particiones de video + `VIDEO_PCM_RING` de 1 MiB).
  * `24..32 MiB`: `MEDIA_RGB` (2 slots de 4 MiB en video; primeros 2 MiB reutilizados como `APP_SHADOW_FB_OFFSET` estable para apps `/bin`).
* **Runtime `/bin` y ABI C v1 (`src/abi.rs`, `src/abi/`, `docs/ABI_V1.md`):** Loader ELF32 RISC-V estricto (`PT_LOAD` W^X), aislamiento hardware RISC-V U-mode + 16 PMP + vDSO `ecall` en Core 0 y Core 1, `argc`/`argv` reales (hasta 16 args), `FdTable` (8 FDs), `PizzaDeviceApi` (`"i2c0"`, `"i2c1"`, `"gpio"`, `"usb_serial"`), `IFACE_NET` v3 y SDK en Rust (`sdk/pizza-sdk`) + C/C++ (`sdk/pizza_api.h`, `sdk/pizza_helpers.h`, `sdk/pizza_ui.h`).
* **VFS tipado sobre FAT32 (`PIZZAOS`):** 6 carpetas raíz (`/bin`, `/img`, `/aud`, `/vid`, `/cfg`, `/logs`), auto-montaje al arranque y script de inicio `/cfg/init.rc`.
* **Red y Multimedia sin crates externos:** Stack TCP/IP embebido mínimo en `.bss` (`Eth`, `ARP`, `IPv4`, `UDP`, `DHCP`, `ICMP`, `DNS`, `SNTPv4`, `HTTP/1.0 wget` y pool estático de **4 sockets TCP + 4 UDP**, MSS TX `440 B`, ventana fija y retransmisión con backoff exponencial RTO hasta `8 s`, sin control de congestión completo — dimensionado para OTA, telemetría y servidores/clientes locales), auto-reintento Wi-Fi (hasta 4 intentos) y decoders en `src/media/` (`bmp`, `jpeg`, `wav`, `avi` + aceleradores HW JPEG/PPA).

---

## Estado del proyecto (Fases unificadas 1–37)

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

### Etapa II — Plataforma `/bin`, ABI v1, SDK y Red Avanzada (Fases 16–24)
- [x] **Fase 16 — Refactorización modular, Loader ELF32 y ABI C v1:** 58/58 ítems cerrados, DAG 0 ciclos, `Event <= 72 B`, partición PSRAM `4..8 MiB` (`APP_CODE`/`APP_HEAP`), `FdTable`, loader ELF32 RISC-V (`src/abi/elf.rs`), `src/abi.rs`, `sdk/pizza_api.h` y `sdk/pizza_app.ld`.
- [x] **Fase 17 — Contrato ABI v1, `argc`/`argv` y `pizza-sdk`:** Guardias en compilación (`src/abi/contract.rs`), especificación `docs/ABI_V1.md`, parser real de argumentos (hasta 16 args con comillas) y crate Rust 2024 cero-dependencias `sdk/pizza-sdk`.
- [x] **Fase 18 — Hardware en `/bin` y `IFACE_NET` v1:** Dispositivos `"i2c0"`, `"i2c1"` y `"gpio"` (`PIN_OWNER_APP`) vía `PizzaDeviceApi` + `IFACE_NET` v1 (`status`, `dns_resolve`, `ping`, `http_get_to_file`).
- [x] **Fase 19 — Auto-montaje SD y `/cfg/init.rc`:** Montaje automático de microSD al arranque + runner no bloqueante de scripts (`sleep <ms>`, `initrc show|run|stop|clear|set|add`).
- [x] **Fase 20 — `"usb_serial"`, `pizza_helpers.h`, Shadow FB y Wi-Fi auto-retry:** Canal serie binario de alta velocidad sin pasar por `EventBus` (ring ISR 2 KiB + RX 4 KiB + TX 64 B), header C11/C++17 `sdk/pizza_helpers.h`, shadow framebuffer persistente `APP_SHADOW_FB_OFFSET` (cero parpadeo en redibujado parcial entre `FB0`/`FB1`) y reintento automático Wi-Fi (4 intentos, `1200 ms`).
- [x] **Fase 21 — Sockets TCP/UDP bidireccionales (`IFACE_NET` v2) y rescate `ActiveView::App`:** Pool estático en `.bss` (`src/net/sockets.rs`, 4 TCP + 4 UDP, 0 B de heap), extensión append-only `PizzaNetApi` v2 (`60 B`), cierre automático en `AppExecGuard::drop`, wrappers en `pizza_helpers.h` y `pizza-sdk` (`TcpStream`, `UdpSocket`), y endurecimiento contra bloqueos (`POWER >= 3 s` en `TIMG0` ISR, `5× Ctrl+C` en `on_usb_rx`, bombeo cooperativo cada 5 ms y `AppSyncSurface` limpio).
- [x] **Fase 22 — Servidor TCP (`IFACE_NET` v3), kit freestanding en `pizza_helpers.h` y `pizza_app.ld`:** Handshake pasivo TCP (`tcp_listen`, `tcp_accept`, estado `PIZZA_TCP_LISTEN = 5`, `PizzaNetApi` v3 `68 B` append-only, `TcpListener` RAII en `pizza-sdk`), kit freestanding en `sdk/pizza_helpers.h` (`#ifdef PIZZA_PROVIDE_MEMOPS` con `volatile` anti-recursión en `-Os`, formateo 32-bit `pizza_fmt_*` y primitivas RGB565 rotadas `pizza_fb_*`), `*(.data.rel.ro .data.rel.ro.*)` en `sdk/pizza_app.ld` y `-fno-pic` en la guía C++.
- [x] **Fase 23 — Persistencia atómica (`fs->rename`) en `IFACE_FS` v2:** Renombrado/movimiento seguro en FAT32 (`Fat32Volume::rename_entry` con reemplazo in-place en un solo sector de 512 B cuando el destino existe, sin ventana de archivo ausente ni truncado a 0 B), extensión append-only `PizzaFsApi` v2 (`48 B`), `pizza_fs_v2`/`pizza_fs_rename` en `sdk/pizza_helpers.h` y `Fs::rename` en `sdk/pizza-sdk`.
- [x] **Fase 24 — `"uart1"` / RS-485 en `PizzaDeviceApi` *(EXPERIMENTAL, NO PROBADO, DESCONECTADO POR DEFECTO)*:** Driver `src/drivers/uart1.rs` con contrato compatible con `"usb_serial"` (`dev_open`/`read`/`write`/`ioctl` de baudrate, data bits, paridad, stop bits y pin opcional `DE/RE` para RS-485) + helpers en `sdk/pizza_helpers.h` y `Uart1` en `sdk/pizza-sdk`. Arranca **desconectado** (`PIZZA_ERR_NOT_READY`) hasta descomentar `drivers::uart1::attach(...)` en `src/main.rs` con 2 pines `PIN_FREE` verificados por el usuario.
- [x] **Fase 25 — `IFACE_DISPLAY` v2 (`56 B`) + Primitivas 2D extra en `pizza_helpers.h`:** Extensión append-only de `PizzaDisplayApi` (`present_rect` con dirty-rect 2D y unión entre `FB0`/`FB1`, `draw_text_bg` en una sola pasada, `measure_text` exacto, `blit_rgb565` por CPU respetando rotación y clipping), helpers `pizza_display_v2`/`pizza_present_rect`/`pizza_draw_text_bg`/`pizza_measure_text`/`pizza_blit_rgb565` + `pizza_fb_draw_hline_dashed`/`pizza_fb_draw_line_thick`/`pizza_fb_fill_circle`/`pizza_fb_fill_round_rect` en `sdk/pizza_helpers.h` y métodos homónimos en `sdk/pizza-sdk`.

- [x] **Fase 26 — Aceleración hardware PPA / 2D-DMA para render `/bin`:** `src/drivers/hw_ppa.rs` (`srm_copy_rect_rgb565`, `srm_fill_rect_rgb565` mediante mosaico 16×16 en L2MEM con escala exacta 8.4, lock atómico `PPA_BUSY`) conectado a `Display::app_present_phys_rect` (con `commit_dma`) y vía hooks en `kernel::runtime::display` a `clear`, `fill_rect` y `blit_rgb565` para bloques `>= 4 KiB` con coherencia L1/L2 automática y fallback transparente a CPU (sin cambios de ABI).

- [x] **Fase 27 — Supervisor anti-congelamiento de binarios `/bin` (`AppWatchdog` + `setjmp`/`longjmp` + `MWDT0` hardware):**
- [x] **Fase 28 — Contratos seguros header-only para `/bin` (`sdk/pizza_contracts.h` y `sdk/pizza_http.h`):** Sin cambios de ABI ni costo de heap: `PizzaStrBuf` (builder de strings acotado con `truncated`), `PizzaFrameWriter`/`PizzaFrameReader` (tramas binarias `0xAA 0x55` con checksum `XOR^0x5A`), `pizza_blob_save_atomic`/`pizza_blob_load` (sobre `{magic, schema_ver, len, crc32}` sobre `IFACE_FS` v2→v1), `PizzaAppCtx` + `PizzaAppScope` RAII (init declarativo v2/v3→v1 + cierre sin leaks), `PizzaDirtyRect`, `PizzaButton` (geometría única render + touch) y `PizzaHttpServer` (HTTP/1.0 no bloqueante con callback único).
- [x] **Fase 29 — Protecciones de kernel para contratos `/bin` (Stack aislado 24 KiB + Canary, `IFACE_FS` v3 `fs->mkdir` y drain limpio en `tcp_close`):** Cada binario `/bin` corre sobre su propio `APP_STACK` de **24 KiB** en L2MEM con patrón canary `0xA5A55A5A` (zona roja de 256 B y reporte de pico real al salir); `IFACE_FS` v3 (`52 B`, `mkdir@48`) permite crear carpetas 8.3 de forma idempotente (auto-invocado por `pizza_blob_save_atomic`); y `abi_net_tcp_close` drena hasta **150 ms** el buffer TX pendiente antes de emitir `FIN`, eliminando el sleep de `80 ms` en `PizzaHttpServer`.
- [x] **Fase 30 — Pack de ergonomía (`PIZZA_FS_APPEND`, `TCP_TX_CAP = 4 KiB`, glifos Latin-1 y contornos/clipping 2D):** Modo `PIZZA_FS_APPEND = 2` en `fs->open()` (append O(1) en FAT32 sin reescribir logs CSV); buffer TX TCP ampliado a **4 KiB** por socket (`src/net/sockets.rs`, `chunk_bytes = 1024` en `pizza_http.h`); 15 nuevos glifos Latin-1 (`áéíóúÁÉÍÓÚüÜ°¡¿`) en `src/gfx/font.rs`; y `pizza_fb_draw_circle`, `pizza_fb_draw_round_rect` + `PizzaClipRect` en `sdk/pizza_helpers.h`.
- [x] **Fase 31 — SNTP automático → RTC PCF8563 + `ntp` + `IFACE_TELEMETRY` v2 (`rtc_set`):** Cliente SNTPv4 `#![no_std]` (`src/net/sntp.rs`, RFC 4330, UDP:123, 0 crates) con sincronización automática al completar DHCP (`pool.ntp.org` + fallback IPv4 Cloudflare/Google), actualización directa del RTC PCF8563 y del snapshot `IFACE_TELEMETRY`, comando de consola `ntp [status|sync [host]|tz <-3|+2|UTC-3:30>|server <host>|auto <on|off>]` (compatible con `/cfg/init.rc`), y extensión *append-only* `IFACE_TELEMETRY` v2 (`16 B`, `rtc_set@12`) en C/Rust SDK.
- [x] **Fase 32 — Etapa 1 de aislamiento `/bin` (Trap recuperable, Stack Switch ABI, HW Watchpoint/Preempción y Diagnóstico PMP/CLIC listo para U-mode):**
  - **Aislamiento real de pilas y trampolín completo (`src/platform/app_guard.rs`):** `APP_STACK` (24 KiB, alineado 256 B) movido de `.data` a `.bss` (lejos de `abi::DEVICES`, -24 KiB en flash); `argv` copiado al tope de `APP_STACK` (listo para PMP); todas las llamadas ABI conmutan `sp`/`gp`/`tp` al stack del kernel de Core 0 (33.8 KiB) para que `poll_once`, red, FAT32 y display nunca corran sobre `APP_STACK`; el trampolín guarda/restaura `ra, sp, gp, tp, s0..s11, fcsr, fs0..fs11`.
  - **Recuperación sin reinicio ante fallos CPU y bucles infinitos:** `pizza_app_trap_entry` intercepta excepciones síncronas en `mtvec` (modo CLIC `0b11`, sin tocar `mtvt` de IRQs), watchpoint hardware `tselect=1` en la zona roja (256 B) y preempción hardware `tselect=2` sobre `APP_CODE` (armada desde `TIMG0` sin imprimir en ISR) para abortar `while(1){}` y fallos de CPU limpiamente devolviendo el control al shell.
  - **Frontera ABI, SMP Core 1, periféricos y ciclo de vida blindados:** Validación estricta de rangos/alineación de todos los punteros ABI (incluido `blit_rgb565`/PPA), bloqueo de direcciones I2C críticas (`0x18`, `0x20`, `0x40`, `0x51`) y escrituras FS a `/bin` y `/cfg/init.rc`, `IFACE_SMP` con validación `PF_X`, guardia `hart_id==0`, `fence.i` en Core 1 y drenado obligatorio al salir, `Event::FsSync`/`Event::FsStreamAbort` sin heap + `Kernel::dispatch_immediate`, detención inmediata de video/audio/`Wget`, reset físico hi-Z de pines GPIO de app y `runtime::exec::is_active()` separado de `display::is_app_active()`.
  - **Loader ELF32 W^X + Diagnóstico `pmp`:** `src/abi/elf.rs` valida `e_flags` (rechaza `ilp32d`), rechaza `PT_DYNAMIC`/`PT_INTERP` y solapamientos, exige `e_entry` en `PF_X` y separa rangos `RX`/`RW`; `sdk/pizza_app.ld` emite segmentos `rx`/`rw` alineados a 4 KiB; el comando `pmp` audita PMP (`pmpcfg0..3`/`pmpaddr0..15`), CLIC (`mtvec`/`mtvt`/`mscratchcsw`) y triggers hardware para preparar la Etapa 2 (U-mode).
- [x] **Fase 33 — Etapa 2 de aislamiento por hardware (RISC-V U-mode + 16 entradas PMP + CLIC `mscratchcsw` + vDSO `ecall` de 4 KiB):**
  - **Ejecución real de `/bin` en U-mode (100% compatible con ABI v1 sin recompilar):** `pizza_app_exec_trampoline` desciende por hardware a RISC-V U-mode vía `mret` (`MPP=0`, `ra=pizza_vdso_exit`). Toda la RAM del kernel (`.trap`, `.rwtext`, `.data`, `DEVICES`, heap 64 KiB, stack del kernel), Flash del kernel, PSRAM fuera de la app (`FB0`/`FB1`/`NET_DL`/`MEDIA_RAW`), periféricos HP MMIO (`0x5000_0000..0x5010_0000`, bloqueados en `pmp12` anulando `pmp13` de la ROM) y CSRs privilegiados quedan bloqueados por hardware.
  - **PMP W^X + Preempción PMP-NX + Shadow FB dinámico (`src/platform/app_guard.rs`):** sondea dinámicamente la granularidad PMP del silicio (`pmp_granularity_bytes()`, `128 B` en ESP32-P4 v1.3) para alinear rangos `TOR`; configura `pmp03..04` (`-R-X` `.text`/`.rodata`; la ISR de `TIMG0` revoca el bit `X` de `pmp04` para preempcionar instantáneamente cualquier bucle infinito en los 2 MiB de `APP_CODE` sin límite `maskmax`), `pmp05..06` (`-RW-` `.data`/`.bss` NX), `pmp07` (`APP_HEAP` 2 MiB `-RW-` NX), `pmp08..09` (`APP_STACK` útil `-RW-` NX con zona roja de 256 B sin acceso en PMP), `pmp10` (página vDSO 4 KiB `-R-X`), `pmp11` (`APP_SHADOW_FB` 2 MiB `-RW-` habilitado dinámicamente solo entre `disp->acquire()` y `disp->release()`) y `pmp12` (DENY-ALL HP MMIO). Validado en silicio real con `sdk/examples/pmp_test` (14/14 pruebas PASS).
  - **Interrupciones CLIC seguras (`PIZZA_UMODE_MTVT` + `mscratchcsw`):** todas las IRQs 1..=47 conmutan atómicamente `sp ↔ mscratch` en 1 instrucción al entrar/salir desde U-mode (y actúan como no-op en IRQs anidadas o dentro de syscalls M-mode).
  - **Página vDSO de 4 KiB en Flash (`src/abi/vdso.rs`):** 0 B de RAM; expone las 9 vtables ABI v1 y 70 stubs `addi t0, zero, ID; ecall; ret` + `pizza_vdso_exit` (`ID=70`).
- [x] **Fase 34 — Aislamiento simétrico RISC-V U-mode + PMP en HP Core 1 (`IFACE_SMP`):**
  - **Ejecución U-mode + PMP en Core 1 (`src/platform/app_guard.rs`):** Cada trabajo `smp->submit` corre en RISC-V U-mode sobre un `CORE1_APP_STACK` aislado de **8 KiB** en `.bss` (zona roja de 256 B sin acceso PMP + watchpoint `tselect=1`), con contexto FPU RV32F completo (`fcsr`/`fs0..fs11`), salida limpia por `pizza_vdso_exit` y syscalls `ecall` lock-free (`uptime_*`, `alloc`, `arena_*`, `hart_id`; resto devuelve `PIZZA_ERR_NO_PERM`).
  - **PMP simétrico + `pmp11` sincronizado + preempción cross-core PMP-NX (`src/platform/smp.rs`):** Core 1 instala las mismas 16 entradas PMP (W^X, `APP_HEAP`, `CORE1_APP_STACK`, vDSO, `pmp12` DENY-ALL HP MMIO) y sincroniza `pmp11` (`APP_SHADOW_FB`) en tiempo real con `disp->acquire()`/`release()` vía `SW_TO_CORE1`. Al salir o abortar `/bin`, `drain_app_jobs` revoca el bit `X` de `pmp04` en Core 1 desde `on_swi_to_core1` para preempcionar cualquier `while(1){}` en `< 1 ms` sin reiniciar.
  - **Diagnóstico dual-core y suite `pmp_test`:** `pmp` audita CLIC/PMP de Core 0 y Core 1, los fallos U-mode de Core 1 se loguean desde Core 0 con registros completos, y `sdk/examples/pmp_test` añade `smp_all` y `smp_loop` (**23/23 pruebas PASS en silicio real**).
- [x] **Fase 35 — SDK modular de UI, grillas acotadas por capas, paletas y widgets táctiles reactivos (`sdk/ui/` + `sdk/pizza_ui.h`):**
  - **Constantes y paletas (`sdk/ui/pizza_board.h`, `sdk/ui/pizza_theme.h`):** Elimina números mágicos repetidos (panel `800×1280`, fuente `8×8`, orientación lógica, límites U-mode/WDT, métricas táctiles) y provee 4 paletas intercambiables (`Midnight`, `Industrial`, `Daylight`, `Phosphor`) con roles semánticos (`PRIMARY`, `SECONDARY`, `SUCCESS`, `WARNING`, `DANGER`, `INFO`, `SURFACE`, `GHOST`).
  - **Padding configurable, grillas acotadas y capas Z (`sdk/ui/pizza_layout.h`):** `PizzaInsets`, `PizzaRect`, motor `PizzaGrid` (uniforme, ponderado y mixto `PX`/`FR`/`PCT` con sub-grillas anidadas y garantía matemática de presupuesto sin overflow) y `PizzaLayerStack` (modales/overlays con bloqueo de entrada y orden Z).
  - **Señales reactivas, widgets táctiles y runtime (`sdk/ui/pizza_signal.h`, `sdk/ui/pizza_widgets.h`, `sdk/ui/pizza_app.h`):** Cola `PizzaUiSignalQueue` (0 heap), `PizzaUiButton` (feedback táctil, cancelación por arrastre, click, long-press y toggle adaptable a grillas), `PizzaUiList` (scroll táctil vs tap, scrollbar, clipping estricto y reacción a botones/alertas/telemetría), Header/Panel/Badge/Progress y `PizzaUiApp`/`PizzaUiScope` (0 cambios de ABI).
- [x] **Fase 36 — Revisión de coherencia del SDK, controles HMI, teclado táctil profesional y herramientas visuales (`sdk/ui/{pizza_controls,pizza_keyboard,pizza_extras}.h`):**
  - **Revisión de coherencia:** `PizzaAppCtx` (`sdk/pizza_contracts.h`) negocia `IFACE_TELEMETRY` v2→v1 y mide texto por glifos UTF-8 con fallback Landscape seguro en `present_rect`; `pizza_board.h`/`pizza_theme.h`/`pizza_layout.h`/`pizza_signal.h` añaden `pizza_ui_text_width`, `pizza_rgb565_to_rgb888`, `pizza_dirty_add_rect`, `pizza_rect_expand` y `PizzaUiTimer` sin deriva (wrap-safe).
  - **Controles HMI (`sdk/ui/pizza_controls.h`):** `PizzaUiSlider` (horizontal y vertical con arrastre capturado, snap de paso, formato entero/decimal fijo, marcas y señales live + commit), `PizzaUiSwitch`, `PizzaUiStepper` (con auto-repetición al mantener) y `PizzaUiSegmented` (pestañas/selector exclusivo).
  - **Teclado táctil profesional y entrada de texto (`sdk/ui/pizza_keyboard.h`):** `PizzaUiTextInput` (etiqueta, placeholder, contraseña `*`, filtro numérico/IP, scroll de cola UTF-8) + `PizzaUiKeyboard` sin los problemas del teclado de consola: cero zonas muertas entre teclas, redibujado parcial por tecla (dirty rect acotado), slide-to-correct en arrastre, commit al soltar (`TOUCH_UP`), `DEL` UTF-8 con hold-repeat, Shift 3 estados (`OFF -> ONCE -> CAPS`), 3 layouts (`ALPHA` QWERTY español con `ñ`, `SYMBOLS`, `NUMPAD` 4×4 gigante), barra de previsualización integrada con `CLR`/`ESC` (revertir), entrada por teclado físico COM4 y capa Z modal.
  - **Gráficos, Toasts y Modales (`sdk/ui/pizza_extras.h`):** `PizzaUiChart` (1–4 canales en ring buffers `.bss`, grilla punteada, rango fijo/auto-escala, clipping estricto), `PizzaUiToast` (notificación flotante con TTL automático) y `PizzaUiDialog` (diálogo modal declarativo). Demo interactiva de 4 pestañas lista en `sdk/examples/ui_demo` (`/bin/ui_demo`, 78.8 KB ELF32 W^X, 0 cambios de ABI).
- [x] **Fase 37 — Espejo 1-a-1 del SDK modular de UI en Rust (`sdk/pizza-sdk`) + `ui_demo_rs`:**
  - **Correcciones FFI/Display v2 + primitivas 2D (`src/ffi.rs`, `src/lib.rs`, `src/fb.rs`):** Aserción RV32 `PizzaFsApi` actualizada a `52 B` con offsets v2/v3, corrección de errores `PizzaError` en `Display` v2, `.version()` en sub-interfaces y módulo `pizza_sdk::fb` (primitivas RGB565 rotadas/clipped, `ClipRect`, `DirtyRect`, `StrBuf<N>`, `crc32`).
  - **Paridad completa en `pizza_sdk::ui` (9 módulos `const`-construibles, 0 heap, 0 raw pointers):** `board`, `theme` (4 paletas), `layout` (`Grid` acotado + `LayerStack` Z), `signal` (`SignalQueue` + `Timer`), `widgets` (`DrawCtx`, `Button`, `List<N>`), `controls` (`Slider` H/V, `Switch`, `Stepper`, `Segmented`), `keyboard` (`TextInput<CAP>` + `Keyboard` 3 layouts sin zonas muertas), `extras` (`Chart<CAP, MAX_CH>`, `Toast`, `Dialog`) y `app` (`UiApp` RAII).
  - **Demo Rust de 4 pestañas:** `sdk/examples/ui_demo_rs` (`/bin/ui_demo_rs`, `64.9 KiB` ELF32 W^X, 0 `*UND*`, 0 warnings) + `hello_rs` validados en `riscv32imafc-unknown-none-elf`.
- [x] **Consolidación post-Fase 37 — Hardening, modularización ABI, tests de host (19/19) y evidencia en silicio:**
  - **Hardening y modularización:** contador atómico `bus_dropped` en `EventBus` (visible en `info`), guardia de reentrada en `Kernel::dispatch_pending`/`dispatch_immediate`, backoff exponencial RTO (`1s -> 2s -> 4s -> 8s`) en `src/net/sockets.rs`, corrección de idempotencia/colisión en `Fat32Volume::create_dir` y división de `src/abi.rs` (92 KB) en fachada + 7 submódulos acíclicos (`types`, `registry`, `guard`, `sys_display`, `sys_fs`, `sys_net`, `sys_misc`).
  - **Tests unitarios de host (sin hardware):** 8/8 PASS en `sdk/pizza-sdk` + 11/11 PASS en `tests/host-tests` compilando directamente `src/abi/elf.rs`, `src/fs/fat32.rs`, `src/net.rs` y `src/kernel/bus.rs`.
  - **Evidencia y documentación:** registro de logs reales y matriz de estado en `docs/HARDWARE_VERIFICATION.md`.

### Próximos hitos propuestos
- [ ] **Prueba interactiva en placa de `/bin/ui_demo_rs`:** Validar en silicio el binario Rust ya compilado (`64.9 KiB`) y verificado por host tests.
- [ ] **Validación física de `"uart1"` / RS-485:** Confirmar pines `PIN_FREE` expuestos en la placa, conectar `drivers::uart1::attach(...)` en `src/main.rs` y verificar en hardware.
- [ ] **Evaluación futura:** Audio PCM personalizado (`"audio_pcm"` / `IFACE_AUDIO` v2), `"pwm"`/`"spi"`/`"adc"` en pines `PIN_FREE` y HTTPS/TLS.

---

## Comandos de consola

Disponibles tanto por **USB-Serial-JTAG** como desde la **terminal táctil** (gesto de 2 dedos simultáneos en esquinas; botón **POWER** para encender/apagar pantalla y touch; **POWER mantenido >= 3 s** o **5× `Ctrl+C` en `COM4`** como rescate de emergencia ante bloqueos en `/bin`):

| Categoría | Comandos |
| :--- | :--- |
| **Sistema** | `help`, `info`, `mem`, `uptime`, `pmp`, `psram <info\|test>`, `sleep <ms>`, `reboot` |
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
│   ├── ABI_V1.md            # Contrato binario congelado PizzaOS ABI v1 + IFACE_NET v3
│   ├── BIN_DEV_GUIDE.md     # Guía completa de desarrollo de apps /bin en Rust, C y C++17
│   └── HARDWARE_VERIFICATION.md # Logs reales de ESP32-P4 v1.3, matriz de estado y tests de host
├── sdk/
│   ├── pizza_api.h          # Cabecera C ABI v1 (+ IFACE_NET v3, FS v3, DISPLAY v2, TELEMETRY v2)
│   ├── pizza_helpers.h      # Helpers header-only C99/C11/C++17 + kit freestanding (0 libc)
│   ├── pizza_contracts.h    # Contratos seguros: PizzaStrBuf, Framing, Blob CRC32, PizzaAppCtx
│   ├── pizza_http.h         # Servidor HTTP/1.0 no bloqueante header-only
│   ├── pizza_ui.h           # Paraguas del SDK modular de UI (incluye los 9 módulos de sdk/ui/)
│   ├── ui/                  # board, theme, layout, signal, widgets, controls, keyboard, extras, app
│   ├── pizza_app.ld         # Linker script W^X para binarios /bin en PSRAM (0x48400000)
│   ├── pizza-sdk/           # Crate Rust 2024 #![no_std] (ABI v1 + fb 2D + ui modular + 8 tests host)
│   └── examples/            # Ejemplos hello_c, hello_rs, pmp_test, ui_demo (C) y ui_demo_rs (Rust)
├── tests/
│   └── host-tests/          # Suite de 11 tests de host sobre elf.rs, fat32.rs, net.rs y bus.rs reales
└── src/
    ├── main.rs              # Bring-up del hardware, arranque de Core 1 y registro de slices
    ├── abi/                 # types, registry, guard, sys_{display,fs,net,misc}, contract, elf, vdso
    ├── abi.rs               # Fachada del módulo ABI v1 y re-exportaciones hacia drivers/main
    ├── kernel/              # EventBus (con contador de drops), Slice, Event, Arbiter y runtime
    ├── platform/            # app_guard, boot, console, system, timer, memory, psram, smp, usb_rx, cache, irqs
    ├── drivers/             # gpio, i2c, expander, sensors, touch, display, hw_jpeg, hw_ppa,
    │                        # sdhost, sd, c6/c6_proto, es8311, i2s0, audio, uart1 (experimental)
    ├── fs/                  # fat32, vfs, fd (FdTable), video_stream
    ├── gfx/                 # Canvas 2D RGB565, font, layout, dashboard, terminal + teclado
    ├── net/                 # dns, sntp, tcp_http (wget) y sockets (pool 4 TCP + 4 UDP con RTO backoff)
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

## Tests de host (sin hardware, 19/19 PASS)

Se pueden ejecutar en la PC sin conectar la placa (sobreescribiendo el target RISC-V por defecto de `.cargo/config.toml` con el triple del host, por ejemplo `x86_64-pc-windows-msvc` en Windows o `x86_64-unknown-linux-gnu` en Linux):

```bash
# SDK Rust (8 tests): StrBuf, UTF-8, Grid, LayerStack, SignalQueue, Timer, widgets, controls, keyboard
cargo test --manifest-path sdk/pizza-sdk/Cargo.toml --target x86_64-pc-windows-msvc

# Módulos reales del kernel (11 tests): src/abi/elf.rs, src/fs/fat32.rs, src/net.rs (TCP/UDP/SNTP) y src/kernel/bus.rs
cargo test --manifest-path tests/host-tests/Cargo.toml --target x86_64-pc-windows-msvc
```

---

## Particularidades del ESP32-P4 v1.3 (pre-v3.0)

* **Revisión de chip (`.cargo/config.toml`):** `ESP_HAL_CONFIG_MIN_CHIP_REVISION = "103"` evita que `esp-hal-p4-pre-v3` compile el *workaround* `Zcmp` de `v3.0+` sobre el CSR `0x347` (`mintthresh`), inexistente en `v1.3`.
* **ESP-IDF App Descriptor (`app_desc.x` + `src/platform/boot.rs`):** Fuerza `.rodata_desc` (`esp_app_desc`) al inicio de `RODATA` (`0x40000020`) para que el bootloader valide la imagen.
* **Relojes PLL/ICG en `v1.3`:** Tanto el MIPI-DSI (`display.rs`) como `SDHOST` (`sdhost.rs`) fijan `PMU.imm_hp_ck_power` (`tie_high_xpd_pll`, `tie_high_xpd_pll_i2c`, `tie_high_global_pll_icg = 0xF`) para funcionar de forma independiente.
* **LDO `VO4` (`VDD_IO_5` / `VDD_SDIO`):** `Psram::new()` apaga `ext_ldo[4]` (`PMU +0x1D8/+0x1DC`) durante el arranque; `SdCard` vuelve a habilitarlo a 3.3 V antes de energizar `U11` (`SY6280AAC`) y levantar `SDHOST` Slot 0.
* **Reloj TX de `I2S0` en `v1.3`:** Usa `XTAL 40 MHz` con el *workaround* de doble división de `i2s_ll.h` (`40 MHz / (3 + 271/499) = 11.289593 MHz` → `44_099.97 Hz`, error `0.6 ppm`), alimentado por `AHB-GDMA CH0` en L2MEM con `Cache_WriteBack_Addr`.
* **Salida serial por USB-JTAG:** `esp-println` se compila con `default-features = false` y la feature `"jtag-serial"`.
