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
   - **`services/` y `abi/` NUNCA importan `drivers/` ni `esp_hal`.** Los puentes síncronos viajan por `kernel::runtime` + `Event` (`Event::FsSync`, `NetCommand::SocketSync`).
2. **Tamaño de `Event`:** `size_of::<Event>() <= 72 B` (payloads grandes van en `Box<...>` o en `kernel::runtime`).
3. **ISRs deterministas:** Jamás allocar en heap ni imprimir desde una ISR; solo limpiar flags HW y empujar a atómicos o ring buffers estáticos. En RV32 no existe `AtomicU64`: usar siempre `AtomicU32` con `wrapping_sub`.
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

## Estado actual (Fase 37 completada — numeración unificada)

- **Fases 1–15 (Hardware & Media):** Bring-up, TIMG0, Heap 64 KiB, EventBus, Shell USB-JTAG + GPIO, I2C0/I2C1 + PCA9535/RTC/IMU/Power, PSRAM + Touch GSL3670, MIPI-DSI RGB565 + GFX 2D + Dashboard, Screen + Terminal táctil, SMP Core 1, microSD 4-bit + FAT32 + VFS (6 carpetas), Arbiter + ESP32-C6 SDIO Wi-Fi + TCP/IP + HTTP `wget`, Visor `/img`, Audio ES8311 + I2S0 + WAV `/aud`, Video `/vid` AVI MJPEG + HW JPEG/PPA.
- **Fase 16:** Refactorización modular (58/58 ítems, DAG 0 ciclos), loader ELF32 RISC-V (`src/abi/elf.rs`), `FdTable`, ABI C v1 (`src/abi.rs`, `sdk/pizza_api.h`, `sdk/pizza_app.ld`).
- **Fase 17:** Guardias en compilación `src/abi/contract.rs`, `docs/ABI_V1.md`, `argc`/`argv` reales (16 args con comillas) y crate `sdk/pizza-sdk`.
- **Fase 18:** Dispositivos `"i2c0"`, `"i2c1"`, `"gpio"` (`PIN_OWNER_APP`) vía `PizzaDeviceApi` + `IFACE_NET` v1 (`status`, `dns_resolve`, `ping`, `http_get_to_file`).
- **Fase 19:** Auto-montaje microSD al arranque + runner no bloqueante `/cfg/init.rc` (`sleep`, `initrc`).
- **Fase 20:** Dispositivo `"usb_serial"` (ISR ring 2 KiB + RX ring 4 KiB + TX 64 B), `sdk/pizza_helpers.h` (C11/C++17), shadow framebuffer persistente (`APP_SHADOW_FB_OFFSET`) y auto-reintento Wi-Fi (4 intentos, `1200 ms`).
- **Fase 21:** Sockets **TCP/UDP bidireccionales no bloqueantes** (`src/net/sockets.rs`, 4 TCP + 4 UDP en `.bss`), `IFACE_NET` v2 append-only (`PizzaNetApi` = 60 B en RV32), cierre automático en `AppExecGuard::drop`, `TcpStream`/`UdpSocket` RAII en `sdk/pizza-sdk` y endurecimiento de `ActiveView::App` (`POWER >= 3 s` en `TIMG0` ISR, `5× Ctrl+C` en `on_usb_rx`, bombeo cooperativo cada 5 ms y `AppSyncSurface` limpio).
- **Fase 22:** **Servidor TCP (`tcp_listen` / `tcp_accept`)** en `IFACE_NET` v3 append-only (`PizzaNetApi` = `68 B` en RV32, `PIZZA_TCP_LISTEN = 5`, `TcpListener` RAII), **kit freestanding en `sdk/pizza_helpers.h`** (`PIZZA_PROVIDE_MEMOPS`, `pizza_fmt_*`, `pizza_fb_*`), `.data.rel.ro` en `sdk/pizza_app.ld` y `-fno-pic` en `docs/BIN_DEV_GUIDE.md`.
- **Fase 23:** **Persistencia atómica (`fs->rename`) en `IFACE_FS` v2** append-only (`PizzaFsApi` = `48 B` en RV32, `rename@44`), `Fat32Volume::rename_entry` (reemplazo in-place en un único sector de 512 B), `FdOp::Rename`, `pizza_fs_v2`/`pizza_fs_rename` y `Fs::rename`.
- **Fase 24:** Driver **`"uart1"` / RS-485** (`src/drivers/uart1.rs`) en `PizzaDeviceApi` (**EXPERIMENTAL — NO PROBADO en hardware, DESCONECTADO por defecto**). Se registra en arranque devolviendo `PIZZA_ERR_NOT_READY` hasta descomentar el bloque `drivers::uart1::attach(...)` de 3 líneas en `src/main.rs` con los pines `PIN_FREE` elegidos por el usuario. Incluye `IOCTL_UART_AVAILABLE` (`0x01`), `FLUSH` (`0x02`), `CONFIG` (`0x03`) y `SET_DE_RE` (`0x04`), además de wrappers `pizza_uart1_*` en `sdk/pizza_helpers.h` y `Uart1` en `sdk/pizza-sdk`.
- **Fase 25:** `IFACE_DISPLAY` v2 append-only (`PizzaDisplayApi` = 56 B en RV32: `present_rect@40` con dirty-rect 2D y unión `app_prev_rect`, `draw_text_bg@44`, `measure_text@48`, `blit_rgb565@52`), `DisplayCommand::AppPresentRect`, `Color::from_rgb565` + `Canvas::blit_rgb565`, primitivas 2D extra en `sdk/pizza_helpers.h` (`pizza_fb_draw_hline_dashed`, `pizza_fb_draw_line_thick`, `pizza_fb_fill_circle`, `pizza_fb_fill_round_rect`) y wrappers en `sdk/pizza-sdk`.
- **Fase 26:** Aceleración hardware **PPA SRM / 2D-DMA CH1** en `src/drivers/hw_ppa.rs` (`srm_copy_rect_rgb565`, `srm_fill_rect_rgb565`, `PPA_BUSY`, `PPA_MIN_BYTES = 4096`) para `present_rect` (`APP_SHADOW_FB -> FB0/FB1` con `commit_dma`), `clear`, `fill_rect` y `blit_rgb565` (registrado por hooks en `kernel::runtime::display` para preservar el DAG acíclico), con coherencia DCache L1/L2 y fallback automático a CPU para bloques `< 4 KiB` o desalineados.
- **Fase 27:** Supervisor anti-congelamiento de `/bin`: trampolín RV32 `setjmp`/`longjmp` (`src/abi.rs`) para aborto limpio sin reiniciar la placa (**POWER 1.5 s**, **3× `Ctrl+C`** en COM4 o watchdog cooperativo **4.5 s**), reinicio automático desde ISR `TIMG0` a **5.5 s**, **Hardware Watchdog `MWDT0`** de **8 s** armado durante `AppExecGuard`, auto-reboot en `#[panic_handler]` (1.5 s), burst PPA `64 B` y `fill_rect`/`clear` en caché L1/L2 para evitar underrun MIPI-DSI.
- **Fase 28:** Contratos seguros header-only en `sdk/pizza_contracts.h` y `sdk/pizza_http.h` (0 cambios de ABI, C99/C++17 freestanding, 0 heap): `PizzaStrBuf`, `PizzaFrameWriter`/`Reader`, `pizza_blob_save_atomic`/`load` (CRC32 + `schema_ver`), `PizzaAppCtx` (`PizzaAppScope` RAII), `PizzaDirtyRect`, `PizzaButton` (render + hit-test unificados) y `PizzaHttpServer` (HTTP/1.0 no bloqueante).
- **Fase 29:** Protecciones de kernel para `/bin`: `APP_STACK` aislado de **24 KiB** en L2MEM con canary `0xA5A55A5A` (zona roja 256 B + telemetría de pico en `exec`), `IFACE_FS` v3 append-only (`PizzaFsApi` = `52 B`, `mkdir@48`, `Fat32Volume::create_dir_named`, `FdTable::mkdir`, `FdOp::Mkdir`, auto-`mkdir` en `pizza_blob_save_atomic`), y drain limpio hasta `150 ms` en `abi_net_tcp_close` (`net::tcp_tx_pending`, `drain_ms = 0` por defecto en `pizza_http.h`).
- **Fase 30:** Ergonomía sin romper ABI: `PIZZA_FS_APPEND = 2` (`Fat32FileWriter::open_append` + `OpenMode::Append` + `Fs::open_append`), `TCP_TX_CAP = 4096` en `src/net/sockets.rs`, glifos Latin-1 (`áéíóúÁÉÍÓÚüÜ°¡¿`) en `src/gfx/font.rs`, y contornos (`pizza_fb_draw_circle`, `pizza_fb_draw_round_rect`) + `PizzaClipRect` en `sdk/pizza_helpers.h`.
- **Fase 31:** Sincronización horaria automática SNTPv4 (`src/net/sntp.rs`, UDP:123, RFC 4330, 0 crates externos) al pasar DHCP a `Bound` (`pool.ntp.org` + respaldo `162.159.200.1` / `216.239.35.0`), escritura en RTC PCF8563 + emisión inmediata de `Telemetry::Rtc`, comando `ntp [status|sync|tz|server|auto]` y extensión *append-only* `IFACE_TELEMETRY` v2 (`16 B`, `rtc_set@12`).
- **Fase 32:** Etapa 1 de aislamiento `/bin` (`src/platform/app_guard.rs`, `APP_STACK` 24 KiB en `.bss` alineado 256 B con `argv` en el tope, trampolín completo `ra/sp/gp/tp/s0..s11/fcsr/fs0..fs11`, manejador recuperable en `mtvec`, watchpoint `tselect=1`, preempción `tselect=2`, validación estricta ABI, bloqueo I2C `0x18`/`0x20`/`0x40`/`0x51` y FS `/bin`/`/cfg/init.rc`, `IFACE_SMP` blindado, `Event::FsSync`/`FsStreamAbort` sin heap, `Kernel::dispatch_immediate`, loader W^X `sdk/pizza_app.ld` y comando `pmp`).
- **Fase 33 (Etapa 2 — Aislamiento por hardware RISC-V U-mode + PMP + vDSO `ecall`):** Ejecución nativa de binarios `/bin` en **RISC-V U-mode** por hardware (`mret` con `MPP=0`) con **100% compatibilidad binaria ABI v1** (sin recompilar apps existentes):
  - **PMP 16 entradas en `src/platform/app_guard.rs`:** preserva `pmp00..02` y `pmp13` bloqueadas de la ROM; detecta dinámicamente la granularidad real del silicio (`pmp_granularity_bytes()`, `128 B` en ESP32-P4 v1.3) para alinear rangos `TOR` sin truncamientos; programa `pmp03..04` (`APP_CODE` `.text`/`.rodata` `TOR -R-X` W^X; preempción HW desde `TIMG0` ISR revocando el bit `X` de `pmp04` sobre el 100 % de `APP_CODE`), `pmp05..06` (`APP_CODE` `.data`/`.bss` `TOR -RW-` NX), `pmp07` (`APP_HEAP` 2 MiB `NAPOT -RW-` NX), `pmp08..09` (`APP_STACK` útil excluyendo zona roja 256 B `TOR -RW-` NX), `pmp10` (página vDSO 4 KiB `NAPOT -R-X`), `pmp11` (`APP_SHADOW_FB` 2 MiB `NAPOT -RW-` dinámico habilitado solo tras `disp->acquire()`) y `pmp12` (`0x5000_0000..0x5010_0000` `NAPOT ----` DENY-ALL anulando `pmp13` en U-mode por prioridad sin restringir M-mode), restaurando el mapa PMP de la ROM al salir. Suite de verificación en hardware: `sdk/examples/pmp_test` (14/14 pruebas PASS).
  - **CLIC `mtvt` + `mscratchcsw` (`0x348`):** tabla `PIZZA_UMODE_MTVT` (48 entradas en `.rwtext`) + `pizza_umode_irq_entry` con conmutación atómica de pila U↔M en 1 instrucción para todas las IRQs hardware (incluyendo IRQs anidadas y syscalls en curso).
  - **Página vDSO 4 KiB en Flash (`src/abi/vdso.rs`):** 0 B de RAM; contiene los 70 stubs `addi t0, zero, ID; ecall; ret`, `pizza_vdso_exit` (`SYSCALL_EXIT = 70` como `ra` inicial) y las 9 tablas C ABI v1 (`PIZZA_VDSO_ROOT..NET`), más router `ecall` para Core 0 y guardia recuperable para trabajos `IFACE_SMP` en Core 1.
- **Fase 34 (Aislamiento simétrico RISC-V U-mode + PMP en HP Core 1 `IFACE_SMP`):** Extiende el aislamiento hardware de Core 0 también a todos los trabajos `/bin` ejecutados en HP Core 1 (`smp->submit`) con 100 % compatibilidad ABI v1:
  - **`CORE1_APP_STACK` aislado (8 KiB en `.bss`, alineado 256 B):** zona roja inferior de 256 B excluida de `pmp08..09` + watchpoint `tselect=1`; `PIZZA_CORE1_UMODE_MTVT` (48 entradas) + `pizza_core1_umode_irq_entry` + `pizza_core1_trap_entry` conmutan `CORE1_APP_STACK ↔ CORE1_STACK` atómicamente vía `mscratchcsw` (`0x348`).
  - **16 entradas PMP simétricas en Core 1 (`install_pmp_on_hart`):** preserva `pmp00..02`/`pmp13` de Core 1, programa W^X en `pmp03..06`, `APP_HEAP` en `pmp07`, `CORE1_APP_STACK` en `pmp08..09`, vDSO en `pmp10`, `pmp11` (`APP_SHADOW_FB`) sincronizado dinámicamente vía `SW_TO_CORE1` con `disp->acquire()`/`release()` de Core 0, y `pmp12` DENY-ALL HP MMIO; restaura las PMP ROM de Core 1 al terminar cada trabajo.
  - **Preempción cross-core PMP-NX y telemetría dual-core:** `smp::drain_app_jobs` dispara `SW_TO_CORE1` → `on_core1_swi_from_isr()` revoca el bit `X` de `pmp04` en Core 1, abortando bucles `while(1){}` en `< 1 ms` sin reiniciar; fallos de Core 1 se reportan desde Core 0 en `abi_smp_wait` y `exec_elf_request`, `pmp` audita ambos cores y `sdk/examples/pmp_test` incorpora `smp_all` (8 pruebas Core 1 U-mode) y `smp_loop`. Validado 23/23 PASS en silicio real.
- **Fase 35 (SDK modular de UI, grillas acotadas por capas, paletas y widgets táctiles reactivos):** Ampliación *header-only* freestanding (C99/C11/C++17, 0 heap, 0 libc, 0 cambios de ABI) en `sdk/ui/` + paraguas `sdk/pizza_ui.h`:
  - `sdk/ui/pizza_board.h`: constantes centralizadas de hardware/panel (`800×1280`, fuente `8×8`, orientación lógica, límites U-mode/PMP/WDT, métricas táctiles ergonómicas).
  - `sdk/ui/pizza_theme.h`: macro compile-time `PIZZA_RGB565`, mezcla entera RGB565, roles semánticos (`PizzaUiRole`) y 4 paletas listas (`Midnight`, `Industrial`, `Daylight`, `Phosphor`).
  - `sdk/ui/pizza_layout.h`: `PizzaRect`, `PizzaInsets` (padding configurable), motor `PizzaGrid` (uniforme, ponderado y mixto `PX`/`FR`/`PCT` con garantía matemática de presupuesto — nunca supera el espacio disponible), sub-grillas anidadas y pila de capas Z (`PizzaLayerStack` con bloqueo de entrada modal y `pizza_layers_invalidate_above`).
  - `sdk/ui/pizza_signal.h`: cola reactiva `PizzaUiSignalQueue` (32 slots, 0 heap) para eventos de botones, listas, alertas, timers, telemetría, red y señales de usuario.
  - `sdk/ui/pizza_widgets.h` y `sdk/ui/pizza_app.h`: Panel/Header/Label/Badge/Progress con truncado UTF-8 acotado, `PizzaUiButton` (down/cancel-drag/click/long-press/toggle adaptable a grillas), `PizzaUiList` (scroll por arrastre vs tap, scrollbar proporcional, clipping estricto y reacción a señales) y runtime `PizzaUiApp` (`PizzaUiScope` RAII en C++17).
- **Fase 36 (Revisión de coherencia del SDK, controles HMI, teclado táctil profesional y herramientas visuales):** Expansión y consolidación *header-only* C99/C11/C++17 (0 heap, 0 libc, 0 cambios de ABI) sobre `sdk/pizza_ui.h`:
  - **Revisión de coherencia transversal:** `PizzaAppCtx` (`sdk/pizza_contracts.h`) solicita `IFACE_TELEMETRY` v2 con fallback a v1, corrige `pizza_ctx_text_width` por glifos UTF-8 y `pizza_ctx_present_rect` en fallback v1 Landscape; `sdk/pizza_http.h` sincroniza comentarios de `chunk_bytes`/`drain_ms`; `pizza_board.h` añade `pizza_ui_text_width` + constantes de auto-repetición táctil; `pizza_theme.h` añade extracción `PIZZA_RGB565_R/G/B` y `pizza_rgb565_to_rgb888`; `pizza_layout.h` agrega `pizza_dirty_add_rect` y `pizza_rect_expand`; `pizza_signal.h` incorpora señales de commit/switch/tab/focus/teclado/diálogo y `PizzaUiTimer` sin deriva (wrap-safe).
  - **Controles HMI (`sdk/ui/pizza_controls.h`):** `PizzaUiSlider` (horizontal y vertical con captura de arrastre, snap de paso, formato entero/decimal fijo, marcas y señales live + commit), `PizzaUiSwitch`, `PizzaUiStepper` (con hold-repeat `-`/`+`) y `PizzaUiSegmented` (pestañas/selector exclusivo).
  - **Teclado táctil profesional y entrada de texto (`sdk/ui/pizza_keyboard.h`):** `PizzaUiTextInput` (etiqueta, placeholder, modo contraseña `*`, filtro numérico/IP/libre, scroll de cola UTF-8) + `PizzaUiKeyboard` corrigiendo todos los defectos del teclado de consola: hit-test sin zonas muertas, redibujado parcial por tecla (dirty rect acotado), slide-to-correct en `TOUCH_MOVE`, commit al soltar (`TOUCH_UP`), `DEL` UTF-8 con auto-repetición, Shift de 3 estados (`OFF -> ONCE -> CAPS`), 3 layouts (`ALPHA` QWERTY español con `ñ`, `SYMBOLS`, `NUMPAD` 4×4), barra de previsualización integrada con `len/max`/`CLR`/`ESC` (revierte), teclado físico por COM4 y capa Z modal.
  - **Herramientas visuales (`sdk/ui/pizza_extras.h`):** `PizzaUiChart` (1–4 canales en ring buffers `.bss`, grilla punteada, rango fijo o auto-escala, clipping estricto), `PizzaUiToast` (notificación flotante no bloqueante con TTL automático) y `PizzaUiDialog` (modal declarativo en capa Z).
  - **Demo interactiva de 4 pestañas:** `sdk/examples/ui_demo` (`/bin/ui_demo`, 78.8 KB ELF32 W^X, 0 `*UND*`) ejercitando Eventos/Lista, Sliders/Switch/Stepper (con LED real), Teclado/TextInput y Gráfico IMU en vivo + Rotación 0°/90° + 4 paletas + Padding + Modal + Toast.
- **Fase 37 (actual — Espejo 1-a-1 del SDK UI modular en Rust `sdk/pizza-sdk` + correcciones FFI/Display v2):** Portado completo a Rust 2024 `#![no_std]` (0 heap, 0 crates externos, 0 cambios de ABI, constructores `const fn` para alojar widgets en `.data`/`.bss` sin presionar `APP_STACK`):
  - **Correcciones base en `sdk/pizza-sdk`:** `ffi.rs` corrige `size_of::<PizzaFsApi>() == 52` + añade `offset_of!` para v2/v3; `lib.rs` corrige `Display` v2 (`PizzaError(ffi::PIZZA_ERR_*)`) y expone `.version()` en `Display`/`Fs`/`Telemetry`/`Net`; nuevo `src/fb.rs` con primitivas 2D RGB565 rotadas (`put_pixel`, `fill_rect`, `draw_rect`, `draw_line`, `draw_hline_dashed`, `fill_circle`, `draw_circle`, `draw_line_thick`, `fill_round_rect`, `draw_round_rect` + variantes clipped), `ClipRect`, `DirtyRect`, `StrBuf<N>` y `crc32`.
  - **Módulo `pizza_sdk::ui` (9 submódulos acíclicos + paraguas `ui/mod.rs`):** `board.rs`, `theme.rs` (4 paletas + `Role`), `layout.rs` (`Rect`, `Insets`, `Grid` con presupuesto estricto, `LayerStack` Z modal), `signal.rs` (`SignalQueue` tipado sin raw pointers + `Timer` sin deriva), `widgets.rs` (`DrawCtx`, Panel/Badge/Header/Label/Progress, `Button`, `List<const N>`), `controls.rs` (`Slider` H/V, `Switch`, `Stepper`, `Segmented`), `keyboard.rs` (`TextInput<const CAP>` + `Keyboard` 3 layouts sin zonas muertas con redibujo parcial por tecla), `extras.rs` (`Chart<const CAP, const MAX_CH>`, `Toast`, `Dialog`) y `app.rs` (`UiApp` con liberación RAII vía `Drop`).
  - **Demo interactiva Rust de 4 pestañas:** `sdk/examples/ui_demo_rs` (`/bin/ui_demo_rs`, `64.9 KiB` ELF32 W^X, 0 `*UND*`, 0 warnings) + `hello_rs` validados en `riscv32imafc-unknown-none-elf`.

---

## Próximos pasos planificados (Fase 38+)

1. **Verificación en hardware de `"uart1"` / RS-485:** Queda en el usuario confirmar pines `PIN_FREE` expuestos, descomentar `drivers::uart1::attach(...)` en `src/main.rs` y validar TX/RX + DE/RE con el periférico real.
2. **Evaluación futura:** Audio PCM personalizado (`"audio_pcm"` / `IFACE_AUDIO` v2), `"pwm"`/`"spi"`/`"adc"` en `PIN_FREE` y HTTPS/TLS.