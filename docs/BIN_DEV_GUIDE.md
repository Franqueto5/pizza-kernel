# Guía para Programar Aplicaciones `/bin` en `pizza-kernel` (ABI v1 + `pizza-sdk` + `pizza_helpers.h`)

> **Documento autocontenido para desarrolladores y agentes de IA.**
>
> Contiene todo lo necesario para diseñar, compilar y desplegar ejecutables nativos RISC-V (`ELF32`) en **Rust**, **C99/C11** o **C++17** que corren en la PSRAM de **Seeed Studio reTerminal D1001 (ESP32-P4 v1.3)** sobre `pizza-kernel` (actualizado hasta **Fase 38 — SDK modular de juegos + `IFACE_DISPLAY` v3 + `IFACE_AUDIO` v2**, numeración unificada; ver [`docs/HARDWARE_VERIFICATION.md`](HARDWARE_VERIFICATION.md) para la matriz de estado real y tests de host).

---

## 1. Reglas Duras (Leer antes de escribir código)

1. **Target y arquitectura:** `riscv32imafc-unknown-none-elf` (ESP32-P4 dual-core 360 MHz, FPU hardware RV32F, ABI `ilp32f` *Little-Endian*, punteros y `size_t` de **4 bytes**).
2. **Entorno freestanding obligatorio:**
   - En **Rust:** `#![no_std]`, `#![no_main]`, sin `Vec`/`String`/`Box` por defecto y cero crates externos (solo `core` y `pizza-sdk`).
   - En **C/C++:** `-fno-pic -mno-relax -ffreestanding -nostdlib -fno-builtin` (y en C++ además `-fno-exceptions -fno-rtti -fno-threadsafe-statics`).
3. **Mapa de memoria PSRAM para apps (`/bin`):**
   - `APP_CODE`: `0x4840_0000..0x4860_0000` (**2 MiB** para `.text`, `.rodata` —incluyendo `.data.rel.ro`—, `.data`, `.bss`).
   - `APP_HEAP`: `0x4860_0000..0x4880_0000` (**2 MiB** de arena *bump* vía `alloc(size, align)`, se resetea automáticamente al entrar y salir).
   - `APP_SHADOW_FB`: **2 MiB** (`24..26 MiB` en PSRAM, compartido con `MEDIA_RGB` cuando no hay video activo). El kernel entrega este buffer como `surf.fb_ptr` estable y se encarga del doble buffer hardware (`FB0`/`FB1`).
   - El binario **debe** enlazarse con `sdk/pizza_app.ld` y modelo estático (`-C relocation-model=static` en Rust, `-fno-pic` en Clang/GCC).
   - En Rust, el `Cargo.toml` de la app **debe** incluir `[workspace]` arriba de todo para no heredar la configuración del kernel padre.
4. **Sin `.init_array` (crítico en C++):** El loader ELF32 del kernel carga segmentos `PT_LOAD` y salta directo a `pizza_main`; **no ejecuta constructores globales (`.init_array`/`.ctors`)**. En C++ mantené todas las globales como POD en `.bss` e inicializalas explícitamente dentro de `pizza_main`.
5. **Ejecución en RISC-V U-mode, PMP, vDSO `ecall` y pila aislada (Fase 33):** La app corre en Core 0 en **RISC-V User Mode (U-mode)** con 16 entradas **PMP** y **100 % compatibilidad ABI v1** sin recompilar: todas las llamadas ABI pasan por una página **vDSO de 4 KiB (`-R-X`)** en Flash mediante `ecall` y conmutan atómicamente al stack del kernel (32.5 KiB) vía `mscratchcsw` (`0x348`). La app tiene su propio `APP_STACK` aislado de **24 KiB** en `.bss` (con `argv` en su tope y zona roja de 256 B excluida del PMP + watchpoint `tselect=1`). Cualquier intento de leer/escribir RAM/Flash del kernel, `FB0`/`FB1`, MMIO (`0x5000_0000..0x5010_0000`), CSRs privilegiados o código W^X dispara un fallo PMP recuperable sin reiniciar. En bucles continuos llamá a `yield_kernel()`, `sleep_ms(ms)` o `input.poll()` al menos cada 4.5 s (si la app entra en `while(1){}`, `TIMG0` revoca el bit `X` de `pmp04` y la preempciona limpiamente sin reiniciar).
6. **Aislamiento U-mode + PMP en Core 1 (`IFACE_SMP`, Fases 32–34):** `smp->submit` exige que la función pertenezca al segmento `PF_X` del binario; cada trabajo corre en **RISC-V U-mode** con las mismas 16 entradas PMP que Core 0 (incluyendo W^X, `pmp12` DENY-ALL MMIO y `pmp11` `APP_SHADOW_FB` sincronizado con `disp->acquire()`/`release()`), sobre su propio `CORE1_APP_STACK` aislado de **8 KiB** (zona roja de 256 B + `tselect=1`) y con FPU RV32F completa. Desde Core 1 solo están habilitados los syscalls lock-free (`hart_id()`, `uptime_ms()`, `uptime_us()`, `alloc()`, `arena_used()`, `arena_free()`; cualquier otra llamada ABI devuelve `PIZZA_ERR_NO_PERM`). Cualquier fallo PMP/CSR/stack en Core 1 se recupera devolviendo `0`, y `AppExecGuard::drop` preempciona incluso bucles `while(1){}` en Core 1 vía `SW_TO_CORE1` (PMP-NX) en `< 1 ms` antes de desmontar la app.
7. **Garantías RAII y permisos de hardware (`AppExecGuard`, Fases 32–33):** Al retornar o abortar `pizza_main` (vía `pizza_vdso_exit`), el kernel desarma `MWDT0` y triggers HW, restaura `mtvec`/`mtvt` y el mapa PMP de la ROM, drena Core 1, aborta descargas HTTP/audio, cierra FDs y sockets, cierra dispositivos, devuelve pines `PIN_OWNER_APP` a entrada física hi-Z segura, sale de `ActiveView::App` y resetea `APP_HEAP`. El acceso PMP a `APP_SHADOW_FB` (`pmp11`) se habilita dinámicamente **solo** entre `disp->acquire()` y `disp->release()`. Todos los punteros ABI pasan por `src/abi/bounds.rs` antes de tocar memoria, y los periféricos DMA operan exclusivamente sobre *bounce buffers* del kernel (`APP_DMA_BOUNCE` en `26..28 MiB` para PPA `blit_rgb565` —incluidos auto-blits sobre `APP_SHADOW_FB`—, `DMA_BUF` en SDHOST/Wi-Fi). Además, `"i2c0"`/`"i2c1"` bloquean direcciones críticas de la placa (`0x18`, `0x20`, `0x40`, `0x51`) y `IFACE_FS` bloquea escrituras/borrados/renombrados sobre `/bin` y `/cfg/init.rc` (`PIZZA_ERR_NO_PERM`).
8. **Rust 2024:** Usar `#[unsafe(no_mangle)]`, `#[unsafe(link_section = "...")]`, `unsafe extern "C"` y paréntesis en `let ... else` con `unsafe`: `let Ok(x) = (unsafe { ... }) else { ... };`.

---

## 2. Plantilla Mínima en Rust (`pizza-sdk`)

Creá tu app dentro de `sdk/examples/<tu_app>/`:

```text
sdk/examples/<tu_app>/
├── .cargo/
│   └── config.toml
├── Cargo.toml
└── src/
    └── main.rs
```

### `Cargo.toml`

```toml
[workspace]

[package]
name = "mi_app"
version = "0.1.0"
edition = "2024"

[dependencies]
pizza-sdk = { path = "../../pizza-sdk" }

[profile.release]
opt-level = "z"
lto = true
panic = "abort"
```

### `.cargo/config.toml`

```toml
[build]
target = "riscv32imafc-unknown-none-elf"

[target.riscv32imafc-unknown-none-elf]
rustflags = [
  "-C", "link-arg=-T../../pizza_app.ld",
  "-C", "relocation-model=static",
]
```

### `src/main.rs`

```rust
#![no_std]
#![no_main]

use pizza_sdk::{App, Args, ffi};

pizza_sdk::pizza_entry!(run);
pizza_sdk::default_panic_handler!();

fn run(app: &App, args: Args<'_>) -> i32 {
    app.log_fmt(
        ffi::LOG_INFO,
        "mi_app",
        format_args!("Iniciado '{}' con {} arg(s)", args.program(), args.len()),
    );
    0
}
```

---

## 3. Referencia Completa del ABI v1 y `pizza-sdk`

### 3.1 `App` (Tabla raíz) y `Args<'a>`

- **Argumentos CLI (`bin <app> arg1 "arg con espacios"`):**
  - `args.len() -> usize` (incluye `argv[0]`, máximo 16 argumentos, soporta comillas simples y dobles).
  - `args.program() -> &str` (`argv[0]`).
  - `args.get(idx) -> Option<&str>` y `args.iter()` (`Iterator<Item = &str>`).
- **Consola / Logs (sin heap, buffer stack de 192 B):**
  - `app.info(tag, msg)`, `app.warn(tag, msg)`, `app.error(tag, msg)`.
  - `app.log_fmt(ffi::LOG_INFO, tag, format_args!("x={}", x))`.
- **Tiempo y cooperación:**
  - `app.uptime_ms() -> u64`, `app.uptime_us() -> u64`.
  - `app.sleep_ms(ms: u32)` (bombea el `EventBus` del kernel mientras espera).
  - `app.yield_kernel()`.
- **Memoria dinámica (`APP_HEAP`, 2 MiB, sin `free` individual):**
  - `app.alloc(size: usize, align: usize) -> *mut u8` (devuelve null si se agota).
  - `app.arena_used() -> usize`, `app.arena_free() -> usize`.
- **Placa:**
  - `app.led_set(ffi::LED_OFF..=ffi::LED_WHITE) -> Result<()>`.
  - `app.backlight_set(on: bool) -> Result<()>`.

### 3.2 Gráficos y Shadow Framebuffer Estable (`app.display() -> Option<Display>`)

> **Importante:** `disp.acquire()` devuelve `Err(PIZZA_ERR_NOT_READY)` si la pantalla no fue inicializada (`disp init` o botón Power). Validalo siempre.

```rust
let disp = app.display().unwrap();
let surf = disp.acquire()?; // Entra en ActiveView::App, limpia el shadow buffer y devuelve AppSurface
```

**Cómo funciona el framebuffer desde Fase 20 (sin bugs de doble buffer):**
- El panel MIPI-DSI (`800 × 1280`, RGB565, `stride_px = 800`, `2_048_000 B`) usa doble buffer hardware (`FB0` ↔ `FB1`), pero el kernel **abstrae por completo el ping-pong** mediante un **shadow framebuffer estable en PSRAM**.
- `surf.fb_ptr` **nunca cambia** durante la vida de la app y se limpia a negro automáticamente al llamar `acquire()`.
- Al llamar `disp.present(dirty_offset, dirty_len)` (o `disp.present_all()`), el kernel sincroniza automáticamente el buffer hardware activo (`FB0` o `FB1`) copiando el frame completo la primera vez que entra cada buffer y luego la unión `(prev_dirty ∪ cur_dirty)`.
- Resultado: podés cachear `surf.fb_ptr` una vez y hacer **redibujos parciales** (ej. actualizar solo la zona del gráfico sin tocar la barra de botones) con **cero parpadeo y cero restos de la Terminal/Dashboard anterior**.

**Métodos de alto nivel (respetan la rotación lógica activa):**
- `disp.set_orientation(ffi::ORIENT_0 | ORIENT_90 | ORIENT_180 | ORIENT_270)`
- `disp.clear(r, g, b)`
- `disp.fill_rect(x, y, w, h, r, g, b)`
- `disp.draw_text(x, y, "Texto", scale /* 1..=8 */, r, g, b)`
- `disp.present_all()`, `disp.present(dirty_offset_bytes, dirty_len_bytes)` o `disp.present_and_swap(&mut surf, off, len)`
- `disp.release()`

**Render directo de alta velocidad en `surf.fb_ptr` (30–60 FPS):**

```rust
#[inline]
const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

// Escritura en coordenadas físicas (0 <= px < 800, 0 <= py < 1280):
unsafe { *surf.fb_ptr.add(py * (surf.stride_px as usize) + px) = color; }

// Refresco parcial de una banda vertical [y_min..y_max]:
let offset = (y_min * surf.stride_px as usize * 2) as u32;
let len = ((y_max - y_min) * surf.stride_px as usize * 2) as u32;
let _ = disp.present(offset, len);
```

**Mejoras `IFACE_DISPLAY` v2 (Fase 25):**
- **Dirty-rect 2D:** `disp.present_rect(x, y, w, h)` (o `pizza_present_rect(disp, x, y, w, h)` en C/C++) refresca solo el bloque lógico actualizado (ideal para columnas/widgets parciales; el kernel gestiona automáticamente la rotación y el ping-pong `FB0`/`FB1`).
- **Texto con fondo sólido y medición exacta:** `disp.draw_text_bg(x, y, txt, scale, fg565, bg565)` sobrescribe contadores en vivo en una sola pasada sin parpadeo ni `fill_rect` manual; `disp.measure_text(txt, scale)` devuelve `(w, h)` exactos en píxeles.
- **Sprites / bloques RGB565 y aceleración PPA/2D-DMA (Fases 26–27):** `disp.present_rect(...)` y `disp.blit_rgb565(dst_x, dst_y, w, h, &pixels, stride)` usan automáticamente el acelerador hardware **PPA / 2D-DMA** (burst `64 B`, bloques `>= 4 KiB`, buffer fuente alineado a 4 B), mientras `clear`/`fill_rect` dibujan en caché L1/L2 sobre `APP_SHADOW_FB` sin competir por PSRAM con MIPI-DSI.
- **Protección anti-congelamiento (Fase 27):** durante la ejecución de cualquier `/bin`, el kernel arma un watchdog cooperativo (**4.5 s** aborto limpio / **5.5 s** reboot) más el **Hardware Watchdog `MWDT0`** (**8 s**). Mantené **POWER 1.5 s** o mandá **3× `Ctrl+C`** por COM4 para matar una app y volver al shell sin reiniciar la placa (3 s de POWER fuerza reboot).
- **Primitivas 2D extra en `pizza_helpers.h` (C/C++, cero costo de ABI, respetan `surf->orientation` y clipping):**
  - `pizza_fb_draw_hline_dashed(&surf, x, y, w, dash_on, dash_off, rgb565)`
  - `pizza_fb_draw_line_thick(&surf, x0, y0, x1, y1, thickness, rgb565)`
  - `pizza_fb_fill_circle(&surf, cx, cy, r, rgb565)`
  - `pizza_fb_fill_round_rect(&surf, x, y, w, h, r, rgb565)`

### 3.3 Entrada Táctil y Teclado (`app.input() -> Option<Input>`)

Ring-buffer de **64 eventos** con multitouch real de hasta **5 dedos simultáneos** (IDs persistentes `1..=255` en `ev.flags` vía `TouchTracker` + emisión individual de `TOUCH_UP` + coalescing de `TOUCH_MOVE` que nunca descarta flancos `DOWN`/`UP`). `poll()` ya invoca `yield_kernel()` internamente:

```rust
while let Some(ev) = inp.poll() {
    match ev.kind {
        ffi::INPUT_TOUCH_DOWN => { /* ev.x, ev.y (lógicos), ev.flags = finger_id persistente (1..=255) */ }
        ffi::INPUT_TOUCH_MOVE => { /* arrastre / pan / zoom (filtrado con deadband de 2 px) */ }
        ffi::INPUT_TOUCH_UP   => { /* soltó ese finger_id concreto aunque queden otros dedos */ }
        ffi::INPUT_KEY_BYTE   => { /* ev.key as u8 (ej. b'q' o 27 = ESC) */ }
        ffi::INPUT_POWER_BTN  => { /* botón físico POWER */ }
        _ => {}
    }
}
```

También existen `inp.clear()` y `inp.pending() -> u32` (usado por `pizza_ui_app_present` / `UiApp::present` para despertar del pacing en `< 1 ms`). Todos los widgets UI (`Button`, `List`, `Slider`, `Switch`, `Stepper`, `Segmented`, `TextInput`) aislan eventos por `finger_id`, `Keyboard` soporta *key rollover* con dos pulgares y `VirtualPad` adquiere roles solo en `TOUCH_DOWN` con guardias por zona.

> **Nota importante sobre USB serie:** `INPUT_KEY_BYTE` es ideal para comandos cortos o teclas interactivas (`q`, `p`, `c`). Para **streaming binario o ráfagas a >50–100 Hz**, usá el dispositivo `"usb_serial"` (ver sección 3.7).

### 3.4 Sistema de Archivos FAT32 (`app.fs() -> Option<Fs>`)

- **Límites:** máximo **8 FDs abiertos simultáneos** y **1 escritor activo**.
- **Carpetas del VFS:** `/bin`, `/img`, `/aud`, `/vid`, `/cfg`, `/logs`.
- **RAII automático (`File` y `Dir` cierran el FD en `Drop`):**

```rust
if let Some(fs) = app.fs() {
    let mut f = fs.open_read("/logs/muestras.csv")?;
    let mut buf = [0u8; 512];
    let n = f.read(&mut buf)?;
    let _pos = f.seek(0, ffi::FS_SEEK_START)?;
}
```

Otros métodos: `fs.open_write(path)`, `fs.open_dir(path)` (`dir.next_entry()? -> Option<PizzaDirEntry>`), `fs.stat(path)`, `fs.remove(path)` y `fs.rename(src, dst)` (**Fase 23**, `IFACE_FS` v2: patrón seguro ante cortes de luz — escribir `/cfg/app.tmp`, cerrar el `File` y llamar `fs.rename("/cfg/app.tmp", "/cfg/app.bin")`).

### 3.5 Telemetría de Sensores de Placa (`app.telemetry() -> Option<Telemetry>`)

```rust
let snap = telem.snapshot()?;
if (snap.valid_mask & ffi::TELEM_VALID_IMU) != 0 {
    // snap.accel_mg: [i16; 3] (milig), snap.gyro_mdps: [i32; 3] (mdeg/s), snap.temp_dc: i16 (0.1 °C)
}
if (snap.valid_mask & ffi::TELEM_VALID_POWER) != 0 {
    // snap.vbus_mv, snap.vbat_mv, snap.bat_pct, snap.usb_ok, snap.charging
}
if (snap.valid_mask & ffi::TELEM_VALID_RTC) != 0 {
    // snap.rtc_year, rtc_month, rtc_day, rtc_hour, rtc_min, rtc_sec
}
```

*(El kernel muestrea `TelemetrySnapshot` a ~1 Hz; si necesitás muestrear el IMU LSM6DS3TR-C a 50–200 Hz, leelo directo por `"i2c1"` dirección `0x6A` con `app.device()`).*

### 3.6 Multicore SMP en Core 1 (`app.smp() -> Option<Smp>`)

```rust
unsafe extern "C" fn filtrar_core1(ptr: usize, len: usize, _param: usize) -> u32 {
    let data = unsafe { core::slice::from_raw_parts_mut(ptr as *mut i16, len) };
    let mut acc: i32 = 0;
    for &v in data.iter() { acc += v as i32; }
    acc as u32
}

if let Some(smp) = app.smp() {
    let suma = smp.run(filtrar_core1, buf.as_mut_ptr() as usize, buf.len(), 0, 500)?;
    // O asíncrono mientras Core 0 renderiza:
    let seq = smp.submit(filtrar_core1, ptr, len, 0)?;
    let res = smp.wait(seq, 500)?;
}
```

### 3.7 Hardware Extensible: `"usb_serial"`, `"uart1"`/RS-485, I2C y GPIO (`app.device() -> Option<Device>`)

#### A. Canal Serie Binario de Alta Velocidad (`"usb_serial"`, Fase 20)

Diseñado para streaming de datos (>50–100 Hz, tramas grandes, telemetría en vivo) **sin saturar la cola de 32 eventos de `INPUT_KEY_BYTE` ni el `EventBus`**:
- **Ring ISR:** 2 KiB en `usb_rx` (absorbe ráfagas incluso mientras renderizás un frame de 33 ms).
- **Ring RX de dispositivo:** **4 KiB** (`runtime::usb_serial`). Mientras `"usb_serial"` está abierto, los bytes entrantes por USB-Serial-JTAG van directo a este buffer (no llegan a `INPUT_KEY_BYTE` ni a la shell). Al cerrar el dispositivo (o al salir la app), el enrutamiento vuelve automáticamente a normal.
- **TX binario crudo:** `write()` envía bloques de hasta 64 B directo por USB-Serial-JTAG.
- **IOCTLs:**
  - `IOCTL_USB_SERIAL_AVAILABLE` (`0x01`): escribe `u32` little-endian con la cantidad de bytes pendientes en RX.
  - `IOCTL_USB_SERIAL_FLUSH` (`0x02`): descarta todos los bytes pendientes en RX.

```rust
if let Some(dev) = app.device() {
    let mut usb = dev.open_usb_serial()?;
    usb.flush()?;
    let mut rx = [0u8; 256];
    let n = usb.read(&mut rx)?;        // No bloqueante (0..=256)
    let pending = usb.available()?;    // Bytes todavía en el ring de 4 KiB
    let _sent = usb.write(b"ACK\n")?;  // TX crudo binario
} // Drop cierra y libera automáticamente
```

#### B. UART1 / RS-485 (`"uart1"`, Fase 24 — EXPERIMENTAL, NO PROBADO, DESCONECTADO POR DEFECTO)

> **Aviso importante:** Este driver **no está probado en hardware real** y viene **desconectado por defecto** para no ocupar pines sin verificar en la placa. Mientras no se conecte, `dev.open_uart1()` / `pizza_uart1_open(dev)` devuelve `PIZZA_ERR_NOT_READY (-7)`. Queda a cargo del usuario verificar qué pines `PIN_FREE` están expuestos físicamente (niveles de 3.3 V), conectarlos y probar la comunicación.

**Cómo conectarlo en el kernel (3 líneas en `src/main.rs`):**
```rust
if let Ok(u1) = esp_hal::uart::Uart::new(sys.peripherals.UART1, esp_hal::uart::Config::default()) {
    // Elegí 2 pines PIN_FREE para TX/RX y opcionalmente un pin DE/RE (ej. Some(26)) para RS-485:
    drivers::uart1::attach(u1.with_tx(sys.peripherals.GPIO24).with_rx(sys.peripherals.GPIO25), None);
}
```

**Uso desde `/bin` (mismo contrato `read`/`write`/`available`/`flush` que `"usb_serial"`):**
```rust
if let Some(dev) = app.device() {
    let mut uart = dev.open_uart1()?;
    uart.config(115_200, 8, ffi::UART_PARITY_NONE, ffi::UART_STOP_1)?;
    uart.set_de_re(Some(26))?; // opcional: pin DE/RE RS-485 (None deshabilita)
    let _ = uart.write(b"\x01\x03\x00\x00\x00\x02\xC4\x0B")?;
    let mut rx = [0u8; 64];
    let n = uart.read(&mut rx)?; // no bloqueante
}
```

#### C. Buses I2C (`"i2c0"` a 400 kHz, `"i2c1"` a 100 kHz)

```rust
let mut i2c1 = dev.open_i2c(1)?;
let mut found = [0u8; 16];
let n = i2c1.scan(&mut found)?;

// Leer WHO_AM_I (reg 0x0F) del IMU LSM6DS3TR-C en 0x6A:
let mut who = [0u8; 1];
i2c1.write_read(0x6A, &[0x0F], &mut who)?;
```

#### D. GPIO con Protección de Pines (`0..=54` en ESP32-P4)

- **Pines libres disponibles para apps en reTerminal D1001:** `0, 1, 2, 5, 19, 24, 25, 26, 27, 28, 29, 34, 35, 49, 50, 51, 52, 53, 54`.
- Los pines usados por el kernel están protegidos como `PIN_OWNER_KERNEL` (`pin_claim` devuelve `PIZZA_ERR_NO_PERM`).

```rust
dev.pin_claim(24)?;
let mut gpio = dev.open_gpio()?;
gpio.config_input(24, ffi::GPIO_PULL_UP)?;
let alto: bool = gpio.read(24)?;
// Salida: gpio.config_output(24)?; gpio.write(24, true)?;
dev.pin_release(24)?;
```

### 3.8 Red Síncrona y Sockets TCP (Cliente/Servidor) + UDP (`app.net() -> Option<Net>`, `IFACE_NET = 0x0008` v3)

Requiere Wi-Fi conectado con DHCP asignado (`info.bound != 0`). `IFACE_NET` expone hasta **4 sockets TCP** (`2 KiB` RX / `1 KiB` TX c/u, compartidos entre listeners y clientes) y **4 sockets UDP** (hasta `458 B` por datagrama TX, soporta broadcast `255.255.255.255`), con cierre automático RAII al salir de la app. Desde **Fase 22** (`IFACE_NET` v3), cualquier binario puede levantar un servidor TCP/HTTP embebido (ej. panel de configuración en `http://<IP>/`):

```rust
if let Some(net) = app.net() {
    let info = net.status()?;
    if info.bound != 0 {
        let rtt_ms = net.ping(info.gateway, 2000)?;
        let ip = net.dns_resolve("example.com", 3000)?;
        let _bytes = net.http_get_to_file("http://192.168.1.200:8000/data.csv", "/logs/data.csv", 5000)?;

        // Servidor TCP no bloqueante (Fase 22 — ej. panel web en http://<ip>/)
        let listener = net.tcp_listen(80)?;
        if let Some((client, _peer_ip, _peer_port)) = listener.accept()? {
            let mut req = [0u8; 512];
            if let Ok(n) = client.recv(&mut req) {
                let _ = n;
                let _ = client.send(b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<h1>PizzaOS</h1>");
            }
        } // client se cierra en Drop

        // Cliente TCP no bloqueante (ej. HTTP POST, MQTT o telemetría)
        let tcp = net.tcp_connect(ip, 80, 3000)?;
        tcp.send(b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n")?;
        let mut rx = [0u8; 256];
        loop {
            match tcp.recv(&mut rx) {
                Ok(0) => app.yield_kernel(),       // todavía abierto, sin datos aún
                Ok(n) => { /* procesar &rx[..n] */ }
                Err(_) => break,                   // EOF (PIZZA_ERR_NOT_READY) o RST (PIZZA_ERR_IO)
            }
        }

        // Socket UDP (local_port = 0 asigna puerto efímero; 0 = sin datagramas)
        let udp = net.udp_open(5005)?;
        udp.send_to([192, 168, 1, 100], 5005, b"ping-udp")?;
        if let Some((n, src_ip, src_port)) = udp.recv_from(&mut rx)? {
            let _ = (n, src_ip, src_port);
        }
    }
}
```

### 3.9 Audio (`app.audio() -> Option<Audio>`)

`audio.init()`, `audio.set_volume(0..=100)`, `audio.set_mute(bool)`, `audio.beep(freq_hz, duration_ms)`, `audio.stop()`.

---

## 4. Programación en C99/C11 y C++17 Freestanding (`sdk/pizza_helpers.h`)

Podés escribir apps en **C** o **C++17** sin perder comodidad usando `sdk/pizza_api.h` junto al header opcional header-only **`sdk/pizza_helpers.h`** (todos `static inline`, 0 dependencias de `libc`).

### 4.1 Comandos de compilación

**C99/C11:**
```bash
clang --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f \
  -Os -fno-pic -ffreestanding -nostdlib -fno-builtin \
  -I sdk -T sdk/pizza_app.ld \
  mi_app.c -o mi_app.elf
```

**C++17:**
```bash
clang++ --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f \
  -Os -std=c++17 -fno-pic -ffreestanding -nostdlib -fno-builtin \
  -fno-exceptions -fno-rtti -fno-threadsafe-statics \
  -I sdk -T sdk/pizza_app.ld \
  mi_app.cpp -o mi_app.elf
```

*(Desde **Fase 22**, `sdk/pizza_app.ld` agrupa `*(.data.rel.ro .data.rel.ro.*)` dentro de `.rodata`, evitando segmentos sueltos en tablas de punteros/switch en C++, y `-fno-pic` evita relocaciones GOT innecesarias).*

### 4.2 Helpers incluidos en `sdk/pizza_helpers.h`

- **Consultas tipadas:** `pizza_get_display(api)`, `pizza_get_input(api)`, `pizza_get_fs(api)`, `pizza_fs_v2(api)`, `pizza_fs_v3(api)`, `pizza_get_telemetry(api)`, `pizza_get_telemetry_v2(api)`, `pizza_get_audio(api)`, `pizza_get_smp(api)`, `pizza_get_device(api)`, `pizza_get_net(api)`, `pizza_net_v2(api)`, `pizza_net_v3(api)`.
- **Utilidades y FS v2:** `pizza_strlen(s)`, `pizza_rgb565(r, g, b)`, `pizza_fs_rename(fs, src, dst)` (Fase 23, renombrado atómico en FAT32).
- **Logs y pantalla:**
  - `pizza_log(api, PIZZA_LOG_INFO, "app", "mensaje")`
  - `pizza_draw_text(disp, x, y, "texto", scale, r, g, b)`
  - `pizza_present_and_swap(disp, &surf, dirty_offset, dirty_len)`
- **I2C:** `pizza_dev_open_cstr(dev, "i2c1")`, `pizza_i2c_write(...)`, `pizza_i2c_write_read(...)`, `pizza_i2c_scan(...)`.
- **GPIO:** `pizza_gpio_config(dev, h, pin, is_output, pull)`, `pizza_gpio_write(dev, h, pin, high)`, `pizza_gpio_read(dev, h, pin)`.
- **UART1 / RS-485 (`"uart1"`, Fase 24 — EXPERIMENTAL, no probado, desconectado por defecto):**
  - `pizza_uart1_open(dev)`, `pizza_uart1_config(dev, h, baud, data_bits, parity, stop_bits)`, `pizza_uart1_set_de_re(dev, h, pin_or_0xFF)`, `pizza_uart1_available(dev, h, &ready)`, `pizza_uart1_flush(dev, h)`.
- **Streaming USB (`"usb_serial"`):**
  - `int32_t h = pizza_usb_serial_open(dev);`
  - `pizza_usb_serial_flush(dev, h);`
  - `pizza_usb_serial_available(dev, h, &pending_bytes);`
  - `dev->dev_read(h, buf, sizeof(buf))` / `dev->dev_write(h, buf, len)` / `dev->dev_close(h)`.
- **Sockets TCP/UDP (`IFACE_NET` v2/v3, Fases 21–22):**
  - `const PizzaNetApi *net = pizza_net_v3(api);` (o `pizza_net_v2(api)` si solo usás cliente TCP/UDP).
  - TCP cliente: `pizza_tcp_connect(net, ip, port, timeout_ms)`, `pizza_tcp_send(...)`, `pizza_tcp_recv(...)`, `pizza_tcp_state(...)`, `pizza_tcp_close(...)`.
  - TCP servidor (v3): `pizza_tcp_listen(net, local_port)`, `pizza_tcp_accept(net, listener, peer_ip, &peer_port)` (`>= 0` = socket cliente, `PIZZA_ERR_NOT_READY` = sin conexiones aún).
  - UDP: `pizza_udp_open(net, local_port)`, `pizza_udp_send_to(net, s, ip, port, data, len)`, `pizza_udp_recv_from(net, s, buf, sizeof(buf), src_ip, &src_port)`, `pizza_udp_close(net, s)`.
- **Kit freestanding (Fase 22 — 0 `libc`, 0 divisiones 64-bit):**
  - **Memops opt-in (`#define PIZZA_PROVIDE_MEMOPS` antes de incluir `pizza_helpers.h` en exactamente un `.c`/`.cpp`):** provee `memset`, `memcpy` y `memmove` con punteros `volatile uint8_t *` dentro de `extern "C"` para impedir que `clang++ -Os` los reemplace por llamadas recursivas a sí mismos.
  - **Formateo 32-bit seguro (NUL-terminado, devuelve longitud escrita):**
    - `pizza_fmt_u32(out, cap, val)`
    - `pizza_fmt_i32(out, cap, val)` (maneja `INT32_MIN` sin UB)
    - `pizza_fmt_fixed(out, cap, val, scale, decimals)` (ej. `val = -1205, scale = 100, decimals = 2` → `"-12.05"`)
    - `pizza_fmt_ipv4(out, cap, ip4)` (ej. `"192.168.1.35"`)
  - **Primitivas RGB565 directas sobre `surf.fb_ptr` (respetan `surf->orientation` 0/90/180/270° con clipping):**
    - `pizza_fb_width(&surf)`, `pizza_fb_height(&surf)`
    - `pizza_fb_put_pixel(&surf, x, y, rgb565)`
    - `pizza_fb_fill_rect(&surf, x, y, w, h, rgb565)`
    - `pizza_fb_draw_rect(&surf, x, y, w, h, rgb565)`
    - `pizza_fb_draw_line(&surf, x0, y0, x1, y1, rgb565)` (Bresenham entero)
    - `pizza_fb_draw_hline_dashed(&surf, x, y, w, dash_on, dash_off, rgb565)` (línea horizontal punteada)
    - `pizza_fb_draw_line_thick(&surf, x0, y0, x1, y1, thickness, rgb565)` (línea con grosor en píxeles)
    - `pizza_fb_fill_circle(&surf, cx, cy, r, rgb565)` (círculo relleno, algoritmo midpoint entero)
    - `pizza_fb_fill_round_rect(&surf, x, y, w, h, r, rgb565)` (rectángulo redondeado relleno)

### 4.3 Reglas específicas para C++ freestanding (sin `libc` ni `.init_array`)

1. **Sin constructores globales:** Todas las variables `static` o globales deben ser tipos POD trivialmente inicializados a cero (`.bss`) y configurados con una función `init()` llamada desde `pizza_main`.
2. **Sin `libc`:** No usar `snprintf`, `printf`, `new`/`delete`, ni `std::vector`/`std::string`. Usá `pizza_fmt_*` para formateo y `#define PIZZA_PROVIDE_MEMOPS` (una sola vez por binario) para `memset`/`memcpy`/`memmove` seguros bajo `-Os`.
3. **Evitar división/módulo de 64 bits (`int64_t / int64_t`):** En RV32 con `-nostdlib`, el compilador emite llamadas a `__divdi3`/`__udivdi3` (de `libgcc`/`compiler-rt`) que fallarán al enlazar. Mantené divisiones y escalados en `int32_t`/`uint32_t` o usá `float` (RV32F hardware).

---

- **Contornos y clipping 2D opcionales (`sdk/pizza_helpers.h`, Fase 30, 0 cambios de ABI):**
  - `pizza_fb_draw_circle(&surf, cx, cy, r, rgb565)` · `pizza_fb_draw_round_rect(&surf, x, y, w, h, r, rgb565)`
  - `PizzaClipRect clip = pizza_clip_make(x, y, w, h);`
  - `pizza_fb_put_pixel_clipped(&surf, &clip, x, y, rgb565)` · `pizza_fb_fill_rect_clipped(&surf, &clip, x, y, w, h, rgb565)`
  - `pizza_fb_draw_line_clipped(&surf, &clip, x0, y0, x1, y1, rgb565)` · `pizza_fb_draw_line_thick_clipped(&surf, &clip, x0, y0, x1, y1, thickness, rgb565)`
- **Texto Latin-1 y `PIZZA_FS_APPEND` (Fase 30):** la fuente 8×8 del kernel soporta `á é í ó ú Á É Í Ó Ú ñ Ñ ü Ü ° ¡ ¿` en UTF-8; `fs->open(path, len, PIZZA_FS_APPEND)` (`2u`) agrega al final del archivo en FAT32 (o lo crea si no existe).
- **SNTP automático y ajuste de RTC desde `/bin` (Fase 31):** al obtener IP por DHCP, el kernel sincroniza el PCF8563 vía SNTP (`pool.ntp.org` + fallback `162.159.200.1` / `216.239.35.0`, configurable con `ntp tz -3` en `/cfg/init.rc`). Las apps que necesiten fijar la hora manualmente pueden usar `IFACE_TELEMETRY` v2:
  - `pizza_get_telemetry_v2(api)` -> `const PizzaTelemetryApi *`
  - `pizza_rtc_set(api, year, month, day, hour, min, sec)` -> `int32_t` (`PIZZA_OK` o `PIZZA_ERR_INVALID` / `PIZZA_ERR_UNSUPPORTED`; en Rust SDK: `telem.rtc_set(year, month, day, hour, min, sec)`).

### 4.3 Contratos seguros header-only (`sdk/pizza_contracts.h` y `sdk/pizza_http.h`, Fase 28)

Para evitar desbordes silenciosos, fugas de sockets/display y boilerplate repetitivo en apps C/C++, incluí `#include "pizza_contracts.h"` (ya incluye `pizza_helpers.h`) y, si necesitás panel web, `#include "pizza_http.h"`. Cero heap, cero libc, cero cambios de ABI:

- **Builder de strings acotado (`PizzaStrBuf` — `buf[len] == '\0'` garantizado, flag `sb.truncated`):**
  - `pizza_sb_init(&sb, buf, cap)` · `pizza_sb_ok(&sb)` · `pizza_sb_remaining(&sb)`
  - `pizza_sb_char(&sb, c)` · `pizza_sb_mem(&sb, data, n)` · `pizza_sb_str(&sb, s)`
  - `pizza_sb_u32(&sb, v)` · `pizza_sb_i32(&sb, v)` · `pizza_sb_u2(&sb, v)` · `pizza_sb_fixed(&sb, val, scale, decimals)` · `pizza_sb_ipv4(&sb, ip)`
- **Tramas binarias acotadas `0xAA 0x55` + `XOR^0x5A` (`PizzaFrameWriter` / `PizzaFrameReader`):**
  - `pizza_fw_init(&fw, buf, cap)` · `pizza_fw_begin_aa55(&fw, cmd)` · `pizza_fw_u8(&fw, v)` · `pizza_fw_u16_le(&fw, v)` · `pizza_fw_i16_le(&fw, v)` · `pizza_fw_u32_le(&fw, v)` · `pizza_fw_bytes(&fw, src, n)` · `pizza_fw_finish_xor5a(&fw)` (retorna longitud total o `0` si hubo overflow).
  - `pizza_fr_verify_aa55_xor5a(pkt, len, &cmd, &fr)` · `pizza_fr_remaining(&fr)` · `pizza_fr_u8(&fr, &out)` · `pizza_fr_u16_le(&fr, &out)` · `pizza_fr_i16_le(&fr, &out)` · `pizza_fr_u32_le(&fr, &out)` · `pizza_fr_bytes(&fr, dst, n)`.
- **Persistencia atómica con CRC32 + `schema_ver` (`PizzaBlobHeader` de 16 B, `.tmp -> rename` en v2 con fallback v1):**
  - `pizza_crc32(data, len)`
  - `pizza_fs_v3(api)` · `pizza_fs_mkdir(fs, path)` (creación idempotente de subdirectorios 8.3 en `IFACE_FS` v3, `52 B`)
  - `pizza_blob_save_atomic(fs, path, tmp_path, magic, schema_ver, payload, payload_len)` (si hay `IFACE_FS` v3 crea automáticamente la carpeta padre, ej. `/cfg`)
  - `pizza_blob_load(fs, path, expected_magic, expected_schema_ver, out_payload, expected_len)` (rechaza `PIZZA_ERR_INVALID` si cambia `magic`/`schema_ver`/`len` o `PIZZA_ERR_IO` si falla CRC32).
- **Contexto unificado (`PizzaAppCtx` + `PizzaAppScope` RAII en C++17):**
  - `pizza_app_init(&ctx, api, need_flags)` (`PIZZA_NEED_DISPLAY`, `PIZZA_NEED_INPUT`, `PIZZA_NEED_FS`, `PIZZA_NEED_NET`, `PIZZA_NEED_NET_BOUND`, `PIZZA_NEED_DEVICE`, `PIZZA_NEED_TELEMETRY`, `PIZZA_NEED_USB_SERIAL`) · `pizza_app_shutdown(&ctx)`
  - `pizza_ctx_set_orientation(&ctx, orient)` · `pizza_ctx_text_width(&ctx, txt, scale)` · `pizza_ctx_draw_text_bg(&ctx, x, y, txt, scale, fg565, bg565)` · `pizza_ctx_present_rect(&ctx, x, y, w, h)` · `pizza_ctx_is_exit_event(&ev)` · `pizza_ctx_poll_usb_exit(&ctx)`
- **Región sucia 2D y botones táctiles declarativos (una sola tabla para dibujo + touch):**
  - `pizza_dirty_reset(&d)` · `pizza_dirty_add(&d, x, y, w, h)` · `pizza_dirty_flush(&ctx, &d)`
  - `pizza_ui_draw_buttons(&ctx, btns, count)` · `pizza_ui_hit_test(btns, count, tx, ty)` (retorna `btns[i].id` o `-1`).
- **Servidor HTTP/1.0 no bloqueante (`sdk/pizza_http.h`, buffers `rx`/`tx` en `.bss`):**
  - `pizza_http_init(&srv, net, port, rx_buf, rx_cap, tx_buf, tx_cap, handler, user_ctx)` · `pizza_http_ready(&srv)` · `pizza_http_poll(&srv, now_ms)` · `pizza_http_close(&srv)`
  - Dentro del callback `handler(const PizzaHttpReq *req, PizzaHttpResp *resp, void *user_ctx)`: `pizza_http_path_is(req, "/ruta")` · `pizza_http_query_u32(req, "key", &val)` · `pizza_http_begin_ok(resp, content_type)` · `pizza_http_redirect(resp, location)` · `pizza_http_not_found(resp)`.

- **Garantías de kernel para contratos (Fase 29):** cada app corre en un `APP_STACK` aislado de **24 KiB** en L2MEM con canary `0xA5A55A5A` (reporta pico real `stack=X/24576 B` y avisa si se toca la zona roja de 256 B); `tcp_close` drena automáticamente hasta **150 ms** el TX pendiente antes del `FIN` (`drain_ms = 0` por defecto en `pizza_http.h`).

### 4.6 SDK Modular de UI en C/C++ (`sdk/pizza_ui.h`) y Rust (`pizza_sdk::ui`, Fases 35–37)

Para construir interfaces HMI completas sin repetir números mágicos de hardware ni ubicar elementos por píxel, incluí `#include "pizza_ui.h"` (C99/C11/C++17 *header-only*, 0 heap, 0 libc, 0 cambios de ABI; también podés incluir módulos individuales de `sdk/ui/`):

- **Constantes de hardware (`sdk/ui/pizza_board.h`):** medidas del panel (`800×1280`), fuente `8×8`, `pizza_ui_text_width(s, scale)` por glifos UTF-8, orientación lógica (`pizza_board_logical_size`), límites U-mode/PMP/WDT y métricas táctiles (`PIZZA_TOUCH_MIN_TARGET`, `PIZZA_TOUCH_REPEAT_DELAY_MS`, `PIZZA_TOUCH_REPEAT_RATE_MS`).
- **Paletas y roles semánticos (`sdk/ui/pizza_theme.h`):** `PIZZA_RGB565(r, g, b)`, `pizza_rgb565_to_rgb888`, `pizza_rgb565_blend`, roles (`PRIMARY`, `SECONDARY`, `SUCCESS`, `WARNING`, `DANGER`, `INFO`, `SURFACE`, `GHOST`) y 4 temas listos (`pizza_theme_midnight()`, `industrial()`, `daylight()`, `phosphor()` y `pizza_theme_preset(idx)`).
- **Padding, grillas acotadas y capas Z (`sdk/ui/pizza_layout.h`):** `PizzaInsets`, `PizzaRect`, `pizza_rect_expand`, `pizza_dirty_add_rect`, motor `PizzaGrid` (uniforme, ponderado y mixto `PX`/`FR`/`PCT` con sub-grillas anidadas y garantía matemática de no superar el espacio disponible) y `PizzaLayerStack` (capas Z con bloqueo modal de entrada y `pizza_layers_invalidate_above`).
- **Señales reactivas y timers (`sdk/ui/pizza_signal.h`):** cola sin heap `PizzaUiSignalQueue` (32 slots para botones, listas, sliders live/commit, switches, tabs, teclado, diálogos, telemetría y alertas) + `PizzaUiTimer` sin deriva y *wrap-safe*.
- **Widgets base (`sdk/ui/pizza_widgets.h`):** `pizza_ui_draw_panel`, `pizza_ui_draw_header`, `pizza_ui_draw_label_clipped`, `pizza_ui_draw_badge`, `pizza_ui_draw_progress`, `PizzaUiButton` (down/cancel-drag/click/long-press/toggle adaptable a grillas) y `PizzaUiList` (scroll por arrastre vs tap, scrollbar proporcional, clipping estricto y reacción a señales).
- **Controles HMI (`sdk/ui/pizza_controls.h`):**
  - `PizzaUiSlider`: horizontal (`vertical=0`) o vertical (`vertical=1`), captura de arrastre, snap de paso, formato entero o punto fijo (`decimals`), marcas (*ticks*) y señales `VALUE_CHANGED` (live) + `VALUE_COMMIT` (al soltar).
  - `PizzaUiSwitch`: interruptor deslizable táctil (`PIZZA_SIG_SWITCH_CHANGED`).
  - `PizzaUiStepper`: selector numérico `- [valor] +` con auto-repetición al mantener (`VALUE_CHANGED` + `VALUE_COMMIT`).
  - `PizzaUiSegmented`: barra de pestañas/selector exclusivo (`PIZZA_SIG_TAB_CHANGED`).
- **Teclado táctil profesional y campos de texto (`sdk/ui/pizza_keyboard.h`):**
  - `PizzaUiTextInput`: campo editable con etiqueta, placeholder, modo contraseña `*`, layout preferido `PIZZA_KBD_ALPHA`/`SYMBOLS`/`NUMPAD` y flags `PIZZA_INPUT_FLAG_PASSWORD`/`READONLY`/`NUM_ONLY`, scroll de cola UTF-8 y foco táctil (`PIZZA_SIG_INPUT_FOCUS`).
  - `PizzaUiKeyboard`: resuelve todos los problemas del teclado de consola — hit-test sin zonas muertas entre teclas, redibujado parcial por tecla (dirty rect), *slide-to-correct* en `TOUCH_MOVE`, commit al soltar (`TOUCH_UP`), `DEL` UTF-8 con auto-repetición, Shift de 3 estados (`OFF -> ONCE -> CAPS`), 3 layouts (`ALPHA` QWERTY español con `ñ`, `SYMBOLS` y `NUMPAD` 4×4 gigante), barra de previsualización integrada con `len/max`/`CLR`/`ESC` (revierte cambios) y soporte de teclado físico vía `COM4`.
- **Herramientas visuales y runtime (`sdk/ui/pizza_extras.h`, `sdk/ui/pizza_app.h`):**
  - `PizzaUiChart`: gráfico de 1 a 4 canales en tiempo real sobre ring buffers en `.bss` (grilla punteada, rango fijo o auto-escala, clipping estricto y leyenda).
  - `PizzaUiToast`: notificación flotante no bloqueante con TTL automático.
  - `PizzaUiDialog`: diálogo modal declarativo en capa Z (`PIZZA_SIG_DIALOG_RESULT`).
  - `PizzaUiApp` (`PizzaUiScope` RAII en C++17): bucle unificado que gestiona orientación, dirty rects, capas Z, telemetría y salida limpia. Demo completa de 4 pestañas en `sdk/examples/ui_demo/`.
- **Espejo Rust `#![no_std]` (`pizza_sdk::fb` + `pizza_sdk::ui`, Fase 37):** paridad 1-a-1 con todos los módulos (`board`, `theme`, `layout`, `signal`, `widgets`, `controls`, `keyboard`, `extras`, `app`), constructores `const fn` para alojar `List<N>`, `TextInput<CAP>`, `Keyboard` y `Chart<CAP, MAX_CH>` directo en `.data`/`.bss` sin presionar `APP_STACK`, `UiApp` con liberación RAII (`Drop`) y `DrawCtx`. Demo completa de 4 pestañas en `sdk/examples/ui_demo_rs/`.

### 4.4 SDK Modular de Juegos (`sdk/pizza_game.h`, `sdk/pizza_libc_shim.h` y `pizza_sdk::game` — Fase 38)

Pensado para juegos 2D/2.5D, emuladores y ports C (como `doomgeneric`) sobre `IFACE_DISPLAY` v3 (escalado hardware PPA SRM `present_scaled_rgb565` / `blit_rgb565_scaled` vía `APP_DMA_BOUNCE`) e `IFACE_AUDIO` v2 (streaming PCM de baja latencia):

- **Matemática `Q16.16` sin `__divdi3` (`sdk/game/pizza_game_math.h` / `pizza_sdk::game::math`):** `pizza_fx_mul`, `pizza_fx_div` (32 bits puros, cero llamadas a libgcc), LUT `pizza_fx_sin`/`cos` (1024 pasos), `isqrt` y xorshift32.
- **Superficies, paletas 8-bit, sprites y 2.5D/3D (`sdk/game/pizza_game_surface.h` / `pizza_sdk::game::surface`):** `PizzaGameSurface` offscreen RGB565 (ej. `320×200` = `128 KiB`, escalado 4× exacto a `1280×800` por PPA), `PizzaPalette256` + `blit_indexed8` desenrollado ×4 (con tinte para flash de daño/pickup), sprites con colorkey/flip/alpha 50%, billboards con Z-buffer 1D (`blit_sprite_scaled_z`), `PizzaTilemap`, columnas texturizadas, spans horizontales, triángulos flat y micro-fuente HUD 3×5.
- **Gamepad virtual multitouch (`sdk/game/pizza_game_pad.h` / `pizza_sdk::game::pad`):** `PizzaVirtualPad` rastrea hasta 3 dedos por `ev.flags` (`finger_id`) con stick analógico izquierdo (`-256..+256`) + botones `FIRE`/`USE`/`SL`/`SR`/`EXIT` + teclado serial `WASD`/`Space`/`E`/`X` con auto-soltado por timeout y overlay translúcido.
- **Mezclador PCM 8 voces + paso fijo (`sdk/game/pizza_game_audio.h`, `pizza_game_loop.h` / `pizza_sdk::game::{audio,loop_ctl}`):** `PizzaAudioMixer` mezcla samples PCM (`u8` DMX / `i16`) y efectos procedurales de 4 ondas hacia `IFACE_AUDIO` v2 (`~23-35 ms` de latencia); `PizzaGameLoop` fija `35 Hz` (`PIZZA_TIC_DOOM_US`) o `60 Hz` con contador de FPS.
- **Shim freestanding para ports C (`sdk/pizza_libc_shim.h`):** `PizzaHeap` (`malloc`/`calloc`/`realloc`/`free` con coalescing sobre un bloque de `APP_HEAP`), `PizzaFile` sobre `IFACE_FS` y `pizza_qsort` (heapsort O(1) stack). Demo jugable 2.5D completa en `sdk/examples/raycast_demo/`.

## 5. Compilación, Deploy OTA y Auto-boot (`/cfg/init.rc`)

### 5.1 Auto-montaje y arranque automático (Fase 19)

Si la microSD está insertada al encender o reiniciar (`CTRL+R`), el kernel **monta FAT32 automáticamente** y ejecuta `/cfg/init.rc` línea por línea (sin bloquear el arranque ni las interrupciones).

Podés configurar tu arranque automático una sola vez desde `COM4`:

```text
initrc set c6 init; sleep 800; wifi -ssid:TU_RED -pwd:TU_CLAVE
```

O agregar líneas de a una (útil si la contraseña contiene `;` o querés auto-lanzar una app al encender):

```text
initrc add disp init
initrc add bin plotter
```

Comandos disponibles: `initrc show`, `initrc run`, `initrc stop`, `initrc clear`, `initrc set <cmd1>; <cmd2>`, `initrc add <cmd>` y `sleep <ms>` (máx. 30000 ms).

### 5.2 Flujo rápido de Deploy OTA por HTTP

1. **Servir tu ELF desde la PC:**
   ```bash
   python -m http.server 8000
   ```
2. **Descargar y ejecutar en `COM4`** (si ya tenés `/cfg/init.rc` con Wi-Fi, el reTerminal ya arrancó conectado):
   ```text
   rm /bin/mi_app
   wget http://<IP_PC>:8000/mi_app.elf /bin/mi_app
   disp init
   bin mi_app arg1 "arg 2"
   ```

---

### 5.3 Verificación rápida en host (sin hardware)

Antes de subir un binario a la placa, podés ejecutar los **30 tests unitarios de host** de `pizza-sdk` (UI + Game SDK + rollover/aislamiento multitouch) y del validador ABI/DMA (`bounds.rs`), loader ELF, FAT32, TCP/SNTP, `EventBus` y `TouchTracker` del kernel:

```bash
cargo test --manifest-path sdk/pizza-sdk/Cargo.toml --target x86_64-pc-windows-msvc
cargo test --manifest-path tests/host-tests/Cargo.toml --target x86_64-pc-windows-msvc
```

---
## 6. Checklist Rápido Anti-Errores (para otra IA)

- [ ] No usar `std`, `libc` ni crates externos; enlazar siempre con `sdk/pizza_app.ld` (`-fno-pic` en C/C++, `relocation-model=static` en Rust) y `pizza_main` en `.text.pizza_main`.
- [ ] En C++, todas las globales son POD en `.bss` inicializadas dentro de `pizza_main` (no existe `.init_array`), evitar divisiones de 64 bits (`int64_t /`) y activar `#define PIZZA_PROVIDE_MEMOPS` antes de `pizza_helpers.h` en una única unidad de traducción.
- [ ] Buffers grandes (historiales de 1000+ muestras) van en `static` (`.bss`) o en `app.alloc(...)`, **nunca** en el stack de `pizza_main`.
- [ ] Verificar `disp.acquire()` antes de dibujar; si devuelve `PIZZA_ERR_NOT_READY`, loguear aviso y salir limpiamente.
- [ ] Llamar a `disp.present(off, len)` o `disp.present_all()` tras dibujar (el kernel maneja el shadow framebuffer estable y sincroniza `FB0`/`FB1` automáticamente sin parpadeo).
- [ ] Usar `"usb_serial"` (`PizzaDeviceApi`) para streaming binario o ráfagas >50 Hz, reservando `INPUT_KEY_BYTE` para teclas/comandos cortos.
- [ ] Incluir una salida limpia (botón táctil "Salir", tecla `q`/ESC o `INPUT_POWER_BTN`) y llamar `sleep_ms(...)` o `inp.poll()` en cada iteración del bucle principal (como respaldo ante bloqueos, `present()` y `dev_read("usb_serial")` bombean el kernel cada `5 ms`, `3× Ctrl+C` en `COM4` o **POWER >= 1.5 s** abortan limpiamente sin reiniciar incluso bucles `while(1){}` vía preempción HW PMP-NX (`pmp04`), y **POWER >= 3 s** / `MWDT0` (8 s) actúan como último respaldo).
- [ ] Verificar compilación con **0 errores y 0 warnings**.
