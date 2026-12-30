# Evidencia de Verificación en Hardware y Tests de Host — `pizza-kernel`

Este documento registra con precisión **qué corre hoy en silicio real** (con salidas literales de consola y métricas medidas), **qué está verificado por tests automáticos en host sin hardware** y **qué sigue pendiente o experimental**.

- **Placa:** Seeed Studio reTerminal D1001 (**ESP32-P4 rev `v1.3` / eco2**, 360 MHz, 40 MHz XTAL, 32 MB QSPI Flash, 32 MiB PSRAM, microSD 64 GB SDXC `'SD64G'`).
- **Toolchain / Flasheo:** Rust 2024 (`riscv32imafc-unknown-none-elf`), `esp-hal-p4-pre-v3 1.1.0-p4v13.2`, `espflash 4.2.0` en `COM4`.

---

## 1. Matriz de estado real

| Subsistema / Artefacto | Estado | Evidencia / Medida |
| :--- | :--- | :--- |
| Arranque + SMP Core 1 + 21 slices + Heap 64 KiB | **Verificado en silicio** | Boot `264 ms`, Core 1 activo `267 ms` (`stack=8 KiB`), heap inicial `13,844 / 65,536 B`, imagen `633,296 B` (`3.87%` flash) |
| Sensores I2C0/I2C1 (PCA9535, PCF8563, LSM6DS3TR-C, LP\_ADC) | **Verificado en silicio** | IMU `104 Hz`, RTC OK, `VBUS=4893 mV`, `VBAT=4202 mV (~100%)` |
| microSD `SDHOST` 4-bit + FAT32 + `/cfg/init.rc` | **Verificado en silicio** | SDXC `58.2 GiB` (`122,204,160` sectores), FAT32 `'PIZZAOS'` auto-montado en `622 ms` |
| ESP32-C6 Wi-Fi SDIO 4-bit + DHCP + DNS + SNTP → RTC | **Verificado en silicio** | ESP-Hosted-MCU `v2.3.2`, WPA2 CH=6 (auto-retry 3/4), DHCP `192.168.1.35`, DNS `52 ms`, SNTP `stratum=3` en `12 ms` → RTC actualizado |
| HTTP OTA `wget` directo a FAT32 | **Verificado en silicio** | `13,720 B` en `89 ms` (~154 KB/s) a `/bin/pmp_test` |
| Display MIPI-DSI 800×1280 RGB565 + Touch GSL3670 + Dashboard | **Verificado en silicio** *(Fase 39 pendiente re-prueba)* | JD9365 ID `93 65 04` (1200 Mbps / 40 MHz), FW GSL3670 `22,935 B` en `963 ms` (`0xB0 = 5A 5A 5A 5A OK`), `touch live` medido a `60 Hz` (`16.68 ms`) |
| Audio ES8311 + I2S0 + Video `/vid` AVI MJPEG (HW JPEG + PPA) | **Verificado en silicio** | `12 fps` inicial (commit `c606cdc`) → **`26 fps` a `1280×720` con audio** (commit `7bc9341`) |
| Sandbox HW RISC-V U-mode + 16 PMP + vDSO `ecall` (Core 0 + Core 1) | **Verificado en silicio** | `pmp` audita ambos cores (`gran=128 B`); **`bin pmp_test` 23/23 PASS** (14/14 Core 0 + 9/9 Core 1 `smp_all`/`smp_loop`) sin reiniciar + `smp ping 134 µs` |
| Frontera DMA (`APP_DMA_BOUNCE` en PPA + `bin pmp_test dma`) | **Verificado en silicio** | **`bin pmp_test dma` 21/21 PASS** en `182 ms` (`stack=192/24544 B`, 0 fallos): 19 rechazos `rc=-1` (PPA/FS/Net/Device) + blit 8 KiB align 2 B y auto-blit vía `APP_DMA_BOUNCE`; `tests_abi` PASS en host |
| Binario existente `/bin/elev_wifi` bajo U-mode + PMP | **Verificado en silicio** | `43,940 B` ELF32 W^X corriendo sin recompilar (UDP:5005 + HTTP:80 + SD CRC32 + PPA) |
| SDK UI modular C/C++ (`/bin/ui_demo`, 4 pestañas) | **Verificado en silicio** | `78.8 KB` ELF32 W^X probado en pantalla táctil (lista, sliders/LED, teclado 3 layouts, gráfico IMU, rotación 0°/90°, 4 temas) |
| SDK UI modular Rust (`/bin/ui_demo_rs`, 4 pestañas) | **Compilado y validado en host** *(pendiente de ejecución en placa)* | `68.9 KiB` ELF32 W^X (`0` warnings, `0 *UND*`), ELF validado por `tests_elf` y lógica UI/rollover por `pizza-sdk` (`13/13 PASS`) |
| Plataforma de juegos (`IFACE_DISPLAY` v3 PPA + `IFACE_AUDIO` v2 PCM + `/bin/raycast_demo`) | **Arrancado en placa; re-verificación Fase 39 pendiente** | `21.8 KiB` ELF32 W^X (`0` warnings, validado por `tests_elf`), `pizza_sdk::game` PASS, multitouch real 5 dedos en `TouchTracker` (`tests_touch` 4/4 PASS) |
| Subsistema táctil multitouch Fase 39 (`TouchTracker` + `TouchDiffer` + `FallingEdge` + release `~22 ms`) | **Validado en host** *(pendiente re-prueba en silicio)* | `tests_touch` (`4/4 PASS`: stick+FIRE reordenados, cruce por velocidad, gate `180 px`, 5 dedos + deadband) + `pizza-sdk` rollover/aislamiento |
| Tests unitarios de host (`sdk/pizza-sdk` + `tests/host-tests`) | **Verificado en host (`x86_64`)** | **30/30 PASS** sobre código real de producción (`bounds.rs`, `elf.rs`, `fat32.rs`, `net.rs`, `bus.rs`, `touch_tracker.rs`, `pizza-sdk` UI + Game) |
| Stack de red TCP/IP embebido (`src/net/`) | **Laboratorio LAN (sin TLS)** | Pool estático `.bss` (4 TCP + 4 UDP, MSS `440 B`, ventana fija, RTO backoff hasta `8 s`). No es una frontera de seguridad de red |
| Driver `"uart1"` / RS-485 (`src/drivers/uart1.rs`) | **Experimental — NO probado en hardware** | Desconectado por defecto (`PIZZA_ERR_NOT_READY`) hasta asignar 2 pines `PIN_FREE` en `src/main.rs` |

---

## 2. Auditoría de aislamiento DMA (los 5 motores DMA del ESP32-P4)

El PMP de RISC-V solo protege accesos originados por los cores CPU, no los maestros DMA de periféricos. Esta tabla documenta el aislamiento real de cada motor DMA frente a syscalls de `/bin`:

| Motor DMA | Archivo | ¿Llega un puntero de `/bin` al descriptor DMA? | Mecanismo de aislamiento |
| :--- | :--- | :---: | :--- |
| **HW JPEG** (`2D-DMA CH0`) | `src/drivers/hw_jpeg.rs` | **No** | No expuesto en ABI v1; solo invocado por el shell (`img`/`vid`) sobre `MEDIA_RAW` → `MEDIA_RGB`. |
| **SDHOST IDMAC** (microSD Slot 0 + Wi-Fi C6 Slot 1) | `src/drivers/sdhost.rs` | **No** | 100 % detrás del *bounce buffer* fijo `DMA_BUF` (`32 KiB` en L2MEM). CPU copia solo contra slices validados por `src/abi/bounds.rs` (y en `IFACE_NET` a través de buffers `.bss`). |
| **I2S0** (`AHB-GDMA CH0`) | `src/drivers/i2s0.rs` + `src/drivers/audio.rs` | **No** | `IFACE_AUDIO` v2 (`pcm_write`) valida `data_ptr` vía `src/abi/bounds.rs` y copia/remuestrea por CPU al anillo kernel `VIDEO_PCM_RING` → `BUFS` estáticos en L2MEM; 0 punteros de usuario en GDMA. |
| **MIPI-DSI VDMA** + `present`/`present_rect`/`present_scaled` | `src/drivers/display.rs` | **No** | Recibe offsets/rectángulos enteros o frames ya copiados a `APP_DMA_BOUNCE`; transfiere únicamente entre particiones fijas (`APP_SHADOW_FB`/`APP_DMA_BOUNCE` → `FB0`/`FB1`). |
| **PPA SRM** (`2D-DMA CH1`) en `blit_rgb565` / `blit_rgb565_scaled` | `src/abi/sys_display.rs` + `src/drivers/hw_ppa.rs` | **No** | Valida `src_ptr` vía `src/abi/bounds.rs` y copia al *bounce buffer* `APP_DMA_BOUNCE` (`26..28 MiB` PSRAM, **fuera de `pmp11`**, inaccesible en U-mode en Core 0 y Core 1) antes de lanzar 2D-DMA CH1. También elimina el aliasing UB si `src_ptr` solapa `APP_SHADOW_FB`. |

Para reproducir la verificación de frontera DMA en placa tras `disp init`:

```text
disp init
bin pmp_test dma
```

---

## 3. Capturas reales de consola (`COM4`, ESP32-P4 v1.3)

### 3.1 Arranque, microSD FAT32, Wi-Fi ESP32-C6, DHCP, SNTP → RTC, Display y Touch

```text
Chip type:         esp32p4 (revision v1.3)
Crystal frequency: 40 MHz
Flash size:        32MB
App/part. size:    633,296/16,384,000 bytes, 3.87%

[     264 ms][INFO][boot] pizza-kernel v0.1.0 iniciado
[     265 ms][INFO][system] Hardware base y SYSTIMER activos
[     265 ms][INFO][timer] TIMG0 activo (Idle 25 ms / MediaTick 5 ms bajo demanda / Tick 1 Hz)
[     267 ms][INFO][smp] Core 1 activo! (Core0 hart=0, Core1 SP=0x4FF77D28, stack=8 KiB, cola=16 slots)
[     301 ms][INFO][kernel] Iniciando despachador (21 slices activas)
[     302 ms][INFO][memory] Heap: 13844 B usados / 51692 B libres (total: 65536 B)
[     306 ms][INFO][rtc] 2026-12-29 18:17:31 [OK]
[     309 ms][INFO][imu] LSM6DS3TR-C activo (104 Hz, +/-2g, +/-250 dps)
[     317 ms][INFO][power] VBUS=4893 mV (raw 2505) | VBAT=4202 mV (~100%, raw 2151) | USB OK | IDLE/LLENA
[     619 ms][INFO][sd] SDHOST 4-bit INSERTADA (LOW) | SDHC/SDXC 'SD64G' (MID=0x9F, RCA=0x0001) | 58.2 GiB (59670 MiB, 122204160 sectores)
[     622 ms][INFO][fs] Volumen FAT32 'PIZZAOS' montado (LBA 2048, clusters 32 KiB, 1908941 clusters)
[     628 ms][INFO][init] Cargando /cfg/init.rc (58 B)...
[    1206 ms][INFO][c6] ESP32-C6 SDIO 4-bit @ 10 MHz | RCA=0x0001 funcs=2 | VID=0x0092 DID=0x6666 | CCCR=0x32 CAP=0x17
[    1305 ms][INFO][c6]     TLV FW_VERSION(0x17) = v2.3.2
[   12624 ms][INFO][wifi] Conectado a 'FranHC_2.4G' | CH=6 | WPA2 | AID=1
[   14790 ms][INFO][net] DHCP ACK! IP=192.168.1.35 | GW=192.168.1.1 | DNS=192.168.1.1 | lease=86400 s
[   14842 ms][INFO][net] DNS 'pool.ntp.org' -> 162.159.200.123 (ttl=29 s, 52 ms)
[   14855 ms][INFO][ntp] SNTP OK (162.159.200.123, stratum=3, 12 ms): 2026-12-29 18:17:46 UTC+0
[   14858 ms][INFO][rtc] 2026-12-29 18:17:46 [OK]
[  367927 ms][INFO][disp] JD9365 ID = 93 65 04
[  368781 ms][INFO][disp] DPI activo (1200Mbps / 40MHz RGB565) -> hline=3300 st=(0,0) brg_int=0x00 fifo=925
[  369748 ms][INFO][touch] GSL3670 listo en 963 ms (firma 0xB0 = 5A 5A 5A 5A OK)
[  369750 ms][INFO][dash] Dashboard en vivo -> ON (1 Hz)
```

### 3.2 Auditoría dual-core CLIC + PMP (`pmp`) y deploy OTA (`wget`)

```text
wget http://192.168.1.200:8000/pmp_test /bin
[  967250 ms][INFO][http] HTTP 200 OK (13720 B) -> descargando en streaming...
[  967314 ms][INFO][http] Descarga lista: 13720 B en 89 ms (~154 KB/s) -> commit en /bin/pmp_test

pmp
[  975853 ms][INFO][pmp] CLIC: mtvec=0x4FF40203 (mode=3) | mtvt=0x4FF40000 | mstatus=0x80006088
[  975854 ms][INFO][pmp] CLIC swap: mscratchcsw(0x348)=SI (0x00000000) | mscratchcswl(0x349)=SI (0x00000000)
[  975855 ms][INFO][pmp] HW Triggers: 3 disponibles | tcontrol=0x00000088 | T0=(0x210000C2, 0x4FF781ED)
[  975856 ms][INFO][pmp] PMP (16 entradas, gran=128 B): activas=7 | bloqueadas(L=1)=4 | libres=9 | U-mode + vDSO: ACTIVO
[  975861 ms][INFO][pmp] Core 1 CLIC: mtvec=0x4FF40203 (mode=3) | mtvt=0x4FF400C0 | mstatus=0x80006088 | mscratchcsw=SI (0x00000000)
[  975862 ms][INFO][pmp] Core 1 PMP (16 entradas, gran=128 B): activas=0 | bloqueadas(L=1)=0 | libres=16 | U-mode + vDSO: ACTIVO
```

### 3.3 Suite de aislamiento por hardware (`bin pmp_test` — 23/23 PASS sin reinicios)

**Core 0 (14/14 PASS):**
- Suite segura sin faults (`bin pmp_test`): 8/8 checks PASS en `10 ms` (`stack=192/24544 B`) — vDSO + `APP_HEAP`, bloqueo FS `/bin` y `/cfg/init.rc`, rechazo puntero RAM kernel, bloqueo I2C `0x20`/`0x51`, rechazo SMP fuera de `PF_X` y bloqueo de `led_set` en Core 1.
- Fallos HW recuperados sin reiniciar:
  - `kram_r` (`0x4FF40000`): `LoadAccessFault(PMP), mcause=5` (`3 ms`)
  - `mmio` (`0x50000000`, `pmp12` sobre `pmp13`): `LoadAccessFault(PMP), mcause=5` (`3 ms`)
  - `flash` (`0x40000000`): `LoadAccessFault(PMP), mcause=5` (`2 ms`)
  - `fb0` (`0x48000000`): `StoreAccessFault(PMP), mcause=7` (`3 ms`)
  - `shadow` (`0x49800000` sin `acquire()`): `StoreAccessFault(PMP), mcause=7` (`3 ms`)
  - `shadow_ok`: `[PASS] pmp11 habilitado tras disp->acquire()`, luego tras `release()` → `StoreAccessFault(PMP), mcause=7`
  - `csr` (`csrci mstatus, 8`): `IllegalInstruction, mcause=2` (`2 ms`)
  - `wx` (escritura en `.text` `0x48400000`): `StoreAccessFault(PMP), mcause=7` (`1 ms`)
  - `nx` (salto a `.bss` `0x48402004`): `InstructionAccessFault(PMP), mcause=1` (`2 ms`)
  - `stack` (desbordamiento de `APP_STACK` 24 KiB): `FAULT STACK OVERFLOW (PMP/Watchpoint, mcause=3)` (`1 ms`)
  - `null` (`0x00000000`): `LoadAccessFault(PMP), mcause=5` (`1 ms`)
  - `loop` (`while(1){}` puro): `abortado por preempción HW sin reiniciar (motivo: watchdog (>4.5 s sin cooperar), PC=0x48400A98, 4482 ms)`
  - `smp_fault` (`unimp` en Core 1): `[PASS] Core 1 fault recuperado (ret=0)`

**Core 1 (`bin pmp_test smp_all` + `smp_loop` — 9/9 PASS):**

```text
bin pmp_test smp_all
[ 1117461 ms][INFO][pmp_test] [PASS] Core 1 PMP bloquea kram_r (0x4FF40000) (rc=0)
[ 1117462 ms][INFO][pmp_test] [PASS] Core 1 PMP bloquea mmio (0x50000000) (rc=0)
[ 1117464 ms][INFO][pmp_test] [PASS] Core 1 U-mode bloquea CSR `csrci mstatus` (rc=0)
[ 1117465 ms][INFO][pmp_test] [PASS] Core 1 PMP W^X bloquea escritura .text (rc=0)
[ 1117466 ms][INFO][pmp_test] [PASS] Core 1 PMP NX bloquea ejecucion .bss (rc=0)
[ 1117467 ms][INFO][pmp_test] [PASS] Core 1 stack overflow aislado (8 KiB) (rc=0)
[ 1117468 ms][INFO][pmp_test] [PASS] Core 1 fault `unimp` recuperado (rc=0)
[ 1117469 ms][INFO][pmp_test] [PASS] Core 1 U-mode FPU + hart_id sano tras 7 faults (rc=4001)
[ 1117469 ms][INFO][pmp_test] Resultado suite Core 1 U-mode: 8/8 PASS (0 fallos)
[ 1117472 ms][INFO][exec] '/bin/PMP_TEST' termino con codigo 0 (13 ms, stack=224/24544 B)

bin pmp_test smp_loop
[ 1132394 ms][INFO][pmp_test] [PASS] Core 1 sigue en while(1) tras 200 ms (esperado -7) (rc=-7)
[ 1132397 ms][WARN][smp] Core 1 U-mode abortado por preempción HW PMP-NX (PMP_TEST) | PC=0x484010B2 SP=0x4FF65800
[ 1132398 ms][INFO][exec] '/bin/PMP_TEST' termino con codigo 0 (207 ms, stack=192/24544 B)

smp ping
[ 1136416 ms][INFO][smp] IPC ping #1 -> OK (RTT=134 us, reply=0xA5A55A5B)
```

### 3.4 Suite de frontera DMA / ABI (`bin pmp_test dma` — 21/21 PASS en silicio)

```text
bin pmp_test dma
[  109445 ms][INFO][fs] [EXEC] /bin/PMP_TEST (17876 B, firma=ELF) cargado a PSRAM en 2 ms -> Loader
[  109448 ms][INFO][exec] Ejecutando '/bin/PMP_TEST' en U-mode + PMP (argc=2, entry=0x48400000, segs=2, 0x48400000..0x48403014, 12308 B, W^X=SI, wp=HW)
[  109449 ms][INFO][pmp_test] === Suite frontera DMA / ABI (PPA + FS + Net + Device) ===
[  109514 ms][INFO][pmp_test] [PASS] PPA blit rechaza L2MEM kernel (0x4FF40000) (rc=-1)
[  109515 ms][INFO][pmp_test] [PASS] PPA blit rechaza Flash kernel (0x40000000) (rc=-1)
[  109515 ms][INFO][pmp_test] [PASS] PPA blit rechaza FB0 HW (0x48000000) (rc=-1)
[  109516 ms][INFO][pmp_test] [PASS] PPA blit rechaza APP_DMA_BOUNCE (0x49A00000) (rc=-1)
[  109516 ms][INFO][pmp_test] [PASS] PPA blit rechaza MMIO (0x50000000) (rc=-1)
[  109517 ms][INFO][pmp_test] [PASS] PPA blit rechaza stride < w (rc=-1)
[  109518 ms][INFO][pmp_test] [PASS] PPA blit rechaza overflow stride*h*2 (rc=-1)
[  109520 ms][INFO][pmp_test] [PASS] PPA blit 8 KiB por APP_DMA_BOUNCE (align 2 B) (rc=0)
[  109521 ms][INFO][pmp_test] [PASS] PPA auto-blit solapado en APP_SHADOW_FB via bounce (rc=0)
[  109621 ms][INFO][pmp_test] [PASS] FS/IDMAC read rechaza L2MEM kernel (rc=-1)
[  109622 ms][INFO][pmp_test] [PASS] FS/IDMAC read rechaza FB0 HW (rc=-1)
[  109623 ms][INFO][pmp_test] [PASS] FS/IDMAC read rechaza APP_DMA_BOUNCE (rc=-1)
[  109623 ms][INFO][pmp_test] [PASS] FS/IDMAC read rechaza .text W^X (rc=-1)
[  109624 ms][INFO][pmp_test] [PASS] FS/IDMAC write rechaza L2MEM kernel (rc=-1)
[  109625 ms][INFO][pmp_test] [PASS] Net/C6 tcp_send rechaza L2MEM kernel (rc=-1)
[  109625 ms][INFO][pmp_test] [PASS] Net/C6 tcp_recv rechaza L2MEM kernel (rc=-1)
[  109626 ms][INFO][pmp_test] [PASS] Net/C6 udp_send_to rechaza L2MEM kernel (rc=-1)
[  109627 ms][INFO][pmp_test] [PASS] Net/C6 udp_recv_from rechaza L2MEM kernel (rc=-1)
[  109627 ms][INFO][pmp_test] [PASS] Device ioctl rechaza L2MEM kernel (rc=-1)
[  109628 ms][INFO][pmp_test] [PASS] Device read rechaza L2MEM kernel (rc=-1)
[  109628 ms][INFO][pmp_test] [PASS] Device write rechaza L2MEM kernel (rc=-1)
[  109629 ms][INFO][pmp_test] Resultado suite DMA/ABI: TODOS PASS (0 fallos)
[  109632 ms][INFO][exec] '/bin/PMP_TEST' termino con codigo 0 (182 ms, stack=192/24544 B)
```

---

## 4. Suite reproducible de tests en host (sin hardware, 30/30 PASS)

Los tests de host se ejecutan sobre los **archivos fuente reales del kernel y del SDK** (sin copiar lógica) usando un target nativo del host (por ejemplo `x86_64-pc-windows-msvc` o `x86_64-unknown-linux-gnu`), sobreescribiendo el target RISC-V por defecto de `.cargo/config.toml`:

```bash
# 1) Tests del SDK Rust (13/13 PASS): UI SDK + rollover/aislamiento multitouch (9) + Game SDK (4)
cargo test --manifest-path sdk/pizza-sdk/Cargo.toml --target x86_64-pc-windows-msvc

# 2) Tests sobre los módulos reales del kernel (17/17 PASS):
#    src/abi/{bounds,elf}.rs, src/fs/fat32.rs, src/net.rs, src/kernel/{bus,touch_tracker}.rs
cargo test --manifest-path tests/host-tests/Cargo.toml --target x86_64-pc-windows-msvc
```

*(En Linux/macOS sustituir `--target x86_64-pc-windows-msvc` por el triple del host, p. ej. `x86_64-unknown-linux-gnu`. En Windows MSVC ejecutar dentro de Developer PowerShell o cargando `vcvars64.bat` para disponer de `link.exe`.)*

### Cobertura actual (`30/30 PASS`)

1. **`sdk/pizza-sdk` (`13 tests`):** UI SDK (`StrBuf`/CRC32, truncado UTF-8, `Grid`, `LayerStack`, `SignalQueue`/`Timer`, `Button`/`List`, controles HMI, `Keyboard`, aislamiento por `finger_id` y *key rollover* de 2 pulgares) + Game SDK (`Q16.16`/LUT trig/`Rng`, `Palette256` 8-bit/sprites/Z-buffer/columnas/spans/triángulos, `VirtualPad` multitouch 5 dedos con guardia por zona y rechazo de adquisición en `MOVE` + serial timeout, `AudioMixer` synth/DMX + `GameLoop` 35 Hz).
2. **`tests/host-tests` (`17 tests`):**
   - **Frontera ABI/DMA (`src/abi/bounds.rs`, 2 tests):** rechazo de NULL, L2MEM kernel, Flash, `FB0`/`FB1`, `NET_DL`, `MEDIA_RAW`, `APP_DMA_BOUNCE`, MMIO, zona roja de stack, escritura en `.text` (W^X) y `argv`, desalineación y overflow aritmético; validación de `check_blit_bounds`, `ranges_overlap` (anti-aliasing contra `APP_SHADOW_FB`) y protección de rutas `/bin`, `/cfg/init.rc`, `..` y `~PIZZADL.PRT`.
   - **ELF32 (`src/abi/elf.rs`, 3 tests):** rechazo de binarios truncados, magia inválida, `ilp32d`, `PT_DYNAMIC`, solapamientos, OOB y `e_entry` no ejecutable; validación W^X sintética y sobre los 4 binarios ELF reales compilados (`pmp_test`, `ui_demo`, `ui_demo_rs`, `raycast_demo`).
   - **FAT32 (`src/fs/fat32.rs`, 2 tests):** `format_fat32` + `mount` + 6 directorios, `create_dir_named` (idempotencia y detección de colisión con archivo — bug real corregido gracias al test), lectura/escritura multi-sector, `open_append`/`finish_append`, `rename_entry` atómico in-place, `delete_entry` y rechazo de disco en blanco.
   - **Red TCP/UDP y SNTP (`src/net.rs` + `src/net/{sockets,sntp}.rs`, 5 tests):** backoff exponencial `tcp_rto_ms` (`1000 -> 2000 -> 4000 -> 8000 ms`), máquina de estados cliente TCP completa (`DHCP -> ARP -> SYN -> RTO -> SYN|ACK -> ESTABLISHED -> Tx/Rx -> FIN -> CLOSE_WAIT -> Close`), servidor TCP (`Listen -> SYN/ACK -> Accept`), UDP completo y SNTPv4 (`encode`/`decode`, KoD, calendario bisiesto y zona horaria).
   - **EventBus (`src/kernel/bus.rs`, 1 test):** orden FIFO de 64 slots y contador `dropped_events()` ante saturación.
   - **Multitouch (`src/kernel/touch_tracker.rs`, 4 tests):** escenario real GSL3670 stick + FIRE con reordenamiento de array y release individual, cruce de 2 dedos con predicción de velocidad, salto `> 180 px` dividido en `Up` + nuevo `Down` y 5 dedos simultáneos con deadband anti-jitter `2 px`.
