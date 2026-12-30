# Historial Técnico — `pizza-kernel` (Fases 1–39)

Registro detallado de la evolución del proyecto sobre **Seeed Studio reTerminal D1001 (ESP32-P4 v1.3 / eco2)**. Para el estado actual verificado en placa y los límites reales del sistema, consultar [`HARDWARE_VERIFICATION.md`](HARDWARE_VERIFICATION.md) y el [`Readme.md`](../Readme.md).

---

## Etapa I — Bring-up de Hardware y Subsistemas Base (Fases 1–15)

- **Fase 1 — Bring-up:** `boot`, `console` con timestamps, `system` (`uptime_ms`, `wfi`, `reboot`).
- **Fase 2 — Timer / IRQ:** `TIMG0` (`FastTick` 25 ms, `MediaTick` 5 ms bajo demanda y tick de sistema 1 Hz).
- **Fase 3 — Memoria:** Arena estática de 64 KiB (`LlffHeap`) + `MemoryMonitor`.
- **Fase 4 — EventBus:** Cola cooperativa de eventos en `kernel/` + `Heartbeat`.
- **Fase 5 — Shell USB-Serial-JTAG y GPIO:** RX por IRQ + LED RGB + botón POWER con IRQ.
- **Fase 6 — I2C, Expansor y Sensores:** Master I2C0/I2C1 *bare-metal*, PCA9535, PCF8563 (RTC), LSM6DS3TR-C (IMU) y monitor de batería/VBUS (LP\_ADC).
- **Fase 7 — PSRAM y Touch:** 32 MiB PSRAM + controlador táctil GSL3670 multitouch calibrado.
- **Fase 8 — Display MIPI-DSI y Motor GFX 2D:** JD9365DA-H3 800×1280 RGB565 estable sin parpadeo, rotación 0/90/180/270°, layout responsive y *Dashboard* en vivo.
- **Fase 9 — Gestión de pantalla y Terminal táctil:** Sleep/wake coordinado (botón POWER), gesto de 2 dedos en esquinas y terminal interactiva con teclado español en pantalla.
- **Fase 10 — Multicore / SMP:** Core 1 activo con stack propio (`8 KiB`), IPC síncrono (`ping`, `bench`) y tareas en segundo plano (`bg`).
- **Fase 11 — microSD 64 GB, FAT32 y VFS tipado:** Driver `SDHOST` Slot 0 4-bit + IDMAC *bare-metal*, formateador FAT32, 8.3 + LFN y VFS con 6 carpetas tipadas (`/bin`, `/img`, `/aud`, `/vid`, `/cfg`, `/logs`).
- **Fase 12 — Arbiter, ESP32-C6 Wi-Fi y Stack TCP/IP mínimo:** `SDHOST_BUS`/`SD_WRITE`, SDIO 4-bit @ 10 MHz (ESP-Hosted-MCU v2.3.2), Wi-Fi, DHCP, ICMP ping, DNS y `wget` HTTP directo a PSRAM/FAT32.
- **Fase 13 — Visor multimedia modular (`/img`):** Decoders `src/media/{bmp,jpeg}.rs`, `MEDIA_RAW`/`MEDIA_RGB` y rotación en vivo.
- **Fase 14 — Audio *bare-metal* (`/aud`):** ES8311 + NS4150B + `I2S0` 44.1 kHz 16-bit con anillo `AHB-GDMA CH0` + decoder WAV PCM con resampleo Q16.
- **Fase 15 — Video `/vid` y aceleración HW:** Reproducción AVI MJPEG con audio PCM en streaming (`src/media/avi.rs`, `src/fs/video_stream.rs`), lectura multi-bloque `CMD18` y drivers HW JPEG (`hw_jpeg.rs`) + PPA (`hw_ppa.rs`), alcanzando `26 fps` a `1280×720` con audio.

---

## Etapa II — Plataforma `/bin`, ABI v1, Red Local y Protecciones (Fases 16–31)

- **Fase 16 — Refactorización modular, Loader ELF32 y ABI C v1:** DAG acíclico (0 ciclos), `Event <= 72 B`, partición PSRAM `4..8 MiB` (`APP_CODE`/`APP_HEAP`), `FdTable`, loader ELF32 RISC-V (`src/abi/elf.rs`), `src/abi.rs`, `sdk/pizza_api.h` y `sdk/pizza_app.ld`.
- **Fase 17 — Contrato ABI v1, `argc`/`argv` y `pizza-sdk`:** Guardias en compilación (`src/abi/contract.rs`), especificación `docs/ABI_V1.md`, parser real de argumentos (hasta 16 args con comillas) y crate Rust 2024 cero-dependencias `sdk/pizza-sdk`.
- **Fase 18 — Hardware en `/bin` y `IFACE_NET` v1:** Dispositivos `"i2c0"`, `"i2c1"` y `"gpio"` (`PIN_OWNER_APP`) vía `PizzaDeviceApi` + `IFACE_NET` v1 (`status`, `dns_resolve`, `ping`, `http_get_to_file`).
- **Fase 19 — Auto-montaje SD y `/cfg/init.rc`:** Montaje automático de microSD al arranque + runner no bloqueante de scripts (`sleep <ms>`, `initrc`).
- **Fase 20 — `"usb_serial"`, `pizza_helpers.h`, Shadow FB y Wi-Fi auto-retry:** Canal serie binario de alta velocidad (ring ISR 2 KiB + RX 4 KiB + TX 64 B), header C11/C++17 `sdk/pizza_helpers.h`, shadow framebuffer persistente `APP_SHADOW_FB_OFFSET` y reintento automático Wi-Fi (4 intentos, `1200 ms`).
- **Fase 21 — Sockets TCP/UDP bidireccionales (`IFACE_NET` v2) y rescate `ActiveView::App`:** Pool estático en `.bss` (`src/net/sockets.rs`, 4 TCP + 4 UDP), `PizzaNetApi` v2 (`60 B`), cierre automático en `AppExecGuard::drop` y salida de rescate.
- **Fase 22 — Servidor TCP (`IFACE_NET` v3), kit freestanding y `pizza_app.ld`:** `tcp_listen`/`tcp_accept` (`PizzaNetApi` v3 `68 B`), `PIZZA_PROVIDE_MEMOPS`, `pizza_fmt_*`, `pizza_fb_*`, `.data.rel.ro` y `-fno-pic`.
- **Fase 23 — Persistencia atómica (`fs->rename`) en `IFACE_FS` v2:** `Fat32Volume::rename_entry` (reemplazo in-place en 1 sector de 512 B) y `PizzaFsApi` v2 (`48 B`).
- **Fase 24 — `"uart1"` / RS-485 *(EXPERIMENTAL — NO PROBADO, DESCONECTADO POR DEFECTO)*:** Driver `src/drivers/uart1.rs` en `PizzaDeviceApi`, devuelve `PIZZA_ERR_NOT_READY` hasta conectar pines `PIN_FREE` en `src/main.rs`.
- **Fase 25 — `IFACE_DISPLAY` v2 (`56 B`) + Primitivas 2D extra:** `present_rect`, `draw_text_bg`, `measure_text`, `blit_rgb565` + primitivas en `sdk/pizza_helpers.h` y `sdk/pizza-sdk`.
- **Fase 26 — Aceleración hardware PPA / 2D-DMA para render `/bin`:** `hw_ppa.rs` (`srm_copy_rect_rgb565`, `srm_fill_rect_rgb565`) conectado por hooks en `kernel::runtime::display` con fallback a CPU `< 4 KiB`.
- **Fase 27 — Supervisor anti-congelamiento de `/bin`:** Aborto limpio sin reiniciar (`POWER 1.5 s`, `3× Ctrl+C`, watchdog cooperativo `4.5 s`), reinicio desde `TIMG0` a `5.5 s`, `MWDT0` hardware a `8 s`, auto-reboot en `#[panic_handler]` y burst PPA `64 B`.
- **Fase 28 — Contratos header-only (`sdk/pizza_contracts.h`, `sdk/pizza_http.h`):** `PizzaStrBuf`, `PizzaFrameWriter`/`Reader`, `pizza_blob_save_atomic`/`load` (CRC32 + `schema_ver`), `PizzaAppCtx`/`PizzaAppScope`, `PizzaDirtyRect`, `PizzaButton` y `PizzaHttpServer`.
- **Fase 29 — Protecciones de kernel para `/bin`:** `APP_STACK` aislado de 24 KiB con canary `0xA5A55A5A` y zona roja de 256 B, `IFACE_FS` v3 (`52 B`, `mkdir@48`) y drain limpio hasta `150 ms` en `abi_net_tcp_close`.
- **Fase 30 — Ergonomía sin romper ABI:** `PIZZA_FS_APPEND = 2`, `TCP_TX_CAP = 4 KiB`, glifos Latin-1 en `src/gfx/font.rs` y contornos + `PizzaClipRect`.
- **Fase 31 — SNTPv4 automático → RTC PCF8563 + `IFACE_TELEMETRY` v2 (`16 B`, `rtc_set@12`):** `src/net/sntp.rs` (UDP:123, RFC 4330) y comando `ntp`.

---

## Etapa III — Aislamiento HW RISC-V U-mode/PMP Dual-Core y SDK UI Modular (Fases 32–37)

- **Fase 32 — Etapa 1 de aislamiento `/bin`:** `src/platform/app_guard.rs`, `APP_STACK` en `.bss` con `argv` en el tope, trampolín completo con FPU, manejador recuperable en `mtvec`, triggers HW `tselect=1,2`, bloqueo I2C (`0x18`/`0x20`/`0x40`/`0x51`) y FS (`/bin`, `/cfg/init.rc`), `Kernel::dispatch_immediate`, loader ELF W^X y auditoría `pmp`.
- **Fase 33 — Etapa 2: RISC-V U-mode + 16 PMP + CLIC `mscratchcsw` + vDSO `ecall` (Core 0):** Ejecución nativa en U-mode (`mret` `MPP=0`) con 100 % compatibilidad ABI v1, página vDSO de 4 KiB en Flash (`src/abi/vdso.rs`), `PIZZA_UMODE_MTVT`, `pmp03..12` alineadas a granularidad real (`128 B`), `pmp11` dinámico para `APP_SHADOW_FB`, `pmp12` DENY-ALL HP MMIO y preempción PMP-NX desde `TIMG0`. Suite `pmp_test` (14/14 PASS en Core 0).
- **Fase 34 — Aislamiento simétrico RISC-V U-mode + PMP en HP Core 1 (`IFACE_SMP`):** `CORE1_APP_STACK` de 8 KiB, `PIZZA_CORE1_UMODE_MTVT`, 16 entradas PMP simétricas en Core 1, sincronización dinámica de `pmp11` y preempción cross-core PMP-NX vía `SW_TO_CORE1` (`pmp_test smp_all` + `smp_loop`: 23/23 PASS en silicio).
- **Fase 35 — SDK modular de UI en C/C++ (`sdk/ui/` + `sdk/pizza_ui.h`):** `pizza_board.h`, `pizza_theme.h` (4 paletas), `pizza_layout.h` (`PizzaGrid` con presupuesto estricto y `PizzaLayerStack` Z modal), `pizza_signal.h`, `pizza_widgets.h` (`Button`, `List`) y `pizza_app.h`.
- **Fase 36 — Controles HMI, teclado táctil y extras (`sdk/ui/{pizza_controls,pizza_keyboard,pizza_extras}.h`):** Revisión de coherencia transversal, `Slider` H/V, `Switch`, `Stepper`, `Segmented`, `TextInput`, `Keyboard` (3 layouts, cero zonas muertas, redibujado parcial por tecla, COM4), `Chart`, `Toast`, `Dialog` y demo `/bin/ui_demo` (verificada en hardware).
- **Fase 37 — Espejo 1-a-1 en Rust (`sdk/pizza-sdk`) + `ui_demo_rs`:** Correcciones FFI/Display v2, `pizza_sdk::fb` y 9 submódulos `const`-construibles en `pizza_sdk::ui` + demo `/bin/ui_demo_rs` (`64.9 KiB` ELF32 W^X).

---

## Consolidación post-Fase 37 (Hardening, Frontera DMA, Tests de Host e Higiene)

- **Hardening de kernel y red:** contador atómico `DROPPED_EVENTS` en `EventBus` con contrato explícito `"solo Core 0, fuera de ISR"` y sin `console::warn!` dentro de `emit()` (reporte agregado en `Kernel::poll_once()`), guardia de reentrada `Kernel::dispatching`, backoff exponencial RTO (`1s -> 2s -> 4s -> 8s`) en `src/net/sockets.rs`, y corrección de idempotencia/colisión en `Fat32Volume::create_dir`.
- **Cierre total de la frontera DMA:** `APP_DMA_BOUNCE_OFFSET` (`26..28 MiB` en PSRAM, fuera de `pmp11` / U-mode) para staging obligatorio en `abi_gfx_blit_rgb565` (cero punteros de usuario en 2D-DMA CH1 y eliminación del aliasing UB en auto-blits sobre `APP_SHADOW_FB`), módulo puro `src/abi/bounds.rs` y suite `bin pmp_test dma` verificada **21/21 PASS en silicio** (`182 ms`).
- **Modularización ABI:** división de `src/abi.rs` (92 KB) en fachada + 11 submódulos acíclicos (`types`, `bounds`, `registry`, `guard`, `sys_display`, `sys_fs`, `sys_net`, `sys_misc`, `contract`, `elf`, `vdso`).
- **Tests unitarios de host (`21/21 PASS` sin hardware):** `sdk/pizza-sdk` (`8/8`) + `tests/host-tests` (`13/13` sobre `bounds.rs`, `elf.rs`, `fat32.rs`, `net.rs` y `bus.rs` reales).
- **Higiene de repo y documentación:** eliminación de `--port COM4` en `.cargo/config.toml`, portada concisa orientada a evidencia en `Readme.md` y registro verificable en `docs/HARDWARE_VERIFICATION.md`.

---

## Fase 38 — Plataforma de Juegos 2D/2.5D (`IFACE_DISPLAY` v3 + `IFACE_AUDIO` v2 + Game SDK C/Rust + `raycast_demo`)

- **`IFACE_DISPLAY` v3 append-only (`PizzaDisplayApi` = `64 B`, stubs vDSO `71..=72`):** `blit_rgb565_scaled` y `present_scaled_rgb565` usando PPA SRM (`hw_ppa::srm_blit_scaled_rect_rgb565`) siempre desde `APP_DMA_BOUNCE` (`26..28 MiB`, 0 punteros de usuario al DMA) para escalar `320×200 -> 1280×800` en 1 pasada 2D-DMA directo a `FB0`/`FB1`.
- **`IFACE_AUDIO` v2 append-only (`PizzaAudioApi` = `44 B`, stubs vDSO `73..=76`):** `pcm_open`, `pcm_write`, `pcm_queued`, `pcm_close` vía puente sin heap `kernel::runtime::audio_pcm` + `AudioCommand::AppPcmSync` sobre ventana de baja latencia (`32 KiB`, prime `4 KiB` ≈ 23 ms) en `VIDEO_PCM_RING` + `StreamResampler` + `I2S0` GDMA con silencio automático ante underrun.
- **SDK modular de juegos (`sdk/pizza_game.h`, `sdk/game/`, `sdk/pizza_libc_shim.h` y espejo Rust `sdk/pizza-sdk/src/game/`):** matemática `Q16.16` sin `__divdi3`, superficies RGB565 + paleta 8-bit `Palette256`, sprites/billboards Z-buffered, tilemaps, columnas/spans/triángulos 2.5D, `VirtualPad` multitouch 3 dedos + WASD serial, `AudioMixer` de 8 voces (PCM DMX/i16 + synth 4 ondas), `GameLoop` 35/60 Hz y `PizzaHeap` (`malloc`/`free`) + `PizzaFile` + `pizza_qsort` O(1) stack.
- **Demo 2.5D y tests de host (`25/25 PASS`):** `sdk/examples/raycast_demo` (`22,260 B` ELF32 W^X, 0 warnings, validada por `tests_elf`) y +4 tests en `sdk/pizza-sdk` (`12/12 PASS`).

---

## Fase 39 — Subsistema Táctil Multitouch Real (5 dedos) y Baja Latencia Punta a Punta

- **Diagnóstico en silicio real (`touch live` en reTerminal D1001):** confirmó que `gsl3670_fw.bin` pulsa `INT_TP` a `60 Hz` (`16.68 ms`), emite `id=0` constante para todos los dedos reordenando el array, y que faltaba enmascarar `buf[base + 1] & 0x0F` (`SILEAD_EXTRA_DATA_MASK = 0xF0`), lo que producía lecturas espurias `x = 0` en el primer toque.
- **Driver GSL3670 + IRQ + Release rápido (`src/drivers/touch.rs`, `src/platform/{gpio_irq,timer}.rs`):** corrección `buf[base + 1] & 0x0F`, `MAX_TOUCH_POINTS = 5` (24 B en RX FIFO I2C0), `GPIO16` cambiado de `AnyEdge` a `FallingEdge` (1 lectura limpia por pulso 60 Hz) y `timer::MEDIA_SRC_TOUCH` (tick `5 ms` únicamente mientras hay dedos apoyados) reduciendo la latencia de `Release` de `~50 ms` a `~22 ms` con 0 carga en reposo.
- **Tracker multitouch global + `RuntimeBridge` + `Terminal` (`src/kernel/touch_tracker.rs`, `src/kernel/runtime.rs`, `src/services/{sysmon,terminal}.rs`):** `TouchTracker` por slots persistentes (predicción lineal $\hat{p}_t = p_{t-1} + 0.75 v_{t-1}$, asignación global óptima exacta $\le 5$ dedos y compuerta `180 px/frame`); `TouchDiffer` emitiendo `TouchUp` individual antes de `TouchDown` con deadband de `2 px`; cola `runtime::input` de `64` slots con coalescing de `TouchMove` sin perder nunca `Down`/`Up`; consola `Terminal` con *key rollover* por `id` respetando el gesto de 2 esquinas.
- **SDK C/C++ y Rust + Demos (`30/30` tests de host PASS):** `VirtualPad` (C/Rust) adquiere controles solo en `TOUCH_DOWN` con guardias de zona en stick/botones; pacing reactivo en `pizza_ui_app_present`/`UiApp::present` (`< 1 ms` al llegar input); aislamiento por `active_fid` en todos los widgets UI + *key rollover* de 2 pulgares en `Keyboard`; `ui_demo`/`ui_demo_rs` evitan repintar el teclado cada 1 s por el header; +5 tests de host (`tests_touch.rs` 4/4 + `pizza-sdk` 13/13 → **30/30 PASS**).
