# Guía para Programar Aplicaciones `/bin` en `pizza-kernel` (ABI v1 + `pizza-sdk` + `pizza_helpers.h`)

> **Documento autocontenido para desarrolladores y agentes de IA.**
>
> Contiene todo lo necesario para diseñar, compilar y desplegar ejecutables nativos RISC-V (`ELF32`) en **Rust**, **C99/C11** o **C++17** que corren en la PSRAM de **Seeed Studio reTerminal D1001 (ESP32-P4 v1.3)** sobre `pizza-kernel` (actualizado hasta **Fase 21**, numeración unificada).

---

## 1. Reglas Duras (Leer antes de escribir código)

1. **Target y arquitectura:** `riscv32imafc-unknown-none-elf` (ESP32-P4 dual-core 360 MHz, FPU hardware RV32F, ABI `ilp32f` *Little-Endian*, punteros y `size_t` de **4 bytes**).
2. **Entorno freestanding obligatorio:**
   - En **Rust:** `#![no_std]`, `#![no_main]`, sin `Vec`/`String`/`Box` por defecto y cero crates externos (solo `core` y `pizza-sdk`).
   - En **C/C++:** `-ffreestanding -nostdlib -fno-builtin` (y en C++ además `-fno-exceptions -fno-rtti -fno-threadsafe-statics`).
3. **Mapa de memoria PSRAM para apps (`/bin`):**
   - `APP_CODE`: `0x4840_0000..0x4860_0000` (**2 MiB** para `.text`, `.rodata`, `.data`, `.bss`).
   - `APP_HEAP`: `0x4860_0000..0x4880_0000` (**2 MiB** de arena *bump* vía `alloc(size, align)`, se resetea automáticamente al entrar y salir).
   - `APP_SHADOW_FB`: **2 MiB** (`24..26 MiB` en PSRAM, compartido con `MEDIA_RGB` cuando no hay video activo). El kernel entrega este buffer como `surf.fb_ptr` estable y se encarga del doble buffer hardware (`FB0`/`FB1`).
   - El binario **debe** enlazarse con `sdk/pizza_app.ld` y modelo estático (`-C relocation-model=static` en Rust).
   - En Rust, el `Cargo.toml` de la app **debe** incluir `[workspace]` arriba de todo para no heredar la configuración del kernel padre.
4. **Sin `.init_array` (crítico en C++):** El loader ELF32 del kernel carga segmentos `PT_LOAD` y salta directo a `pizza_main`; **no ejecuta constructores globales (`.init_array`/`.ctors`)**. En C++ mantené todas las globales como POD en `.bss` e inicializalas explícitamente dentro de `pizza_main`.
5. **Multitarea cooperativa:** La app corre en Core 0 sobre el stack del kernel. En cualquier bucle continuo llamá periódicamente a `yield_kernel()`, `sleep_ms(ms)` o `input.poll()` para que el kernel procese interrupciones, timers, touch y Wi-Fi.
6. **Restricción de Core 1 (`IFACE_SMP`):** Una función enviada a Core 1 (`unsafe extern "C" fn(usize, usize, usize) -> u32`) **solo puede hacer cómputo puro y acceder a memoria compartida (`.bss`/PSRAM) o `hart_id()`**. Nunca debe invocar callbacks de `PizzaApi` que despachen eventos del kernel (display, FS, red, audio, logs).
7. **Garantías RAII del kernel (`AppExecGuard`):** Al retornar `pizza_main(...) -> i32`, el kernel cierra automáticamente FDs abiertos, cierra dispositivos abiertos (incluyendo `"usb_serial"`), libera pines reclamados por la app, sale de `ActiveView::App` y resetea `APP_HEAP`. Igual es buena práctica liberar recursos ordenadamente.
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

*(Si trabajás en horizontal con `ORIENT_90`/`ORIENT_270`, recordá que `fb_ptr` siempre tiene layout físico `800×1280`: podés usar `draw_text`/`fill_rect` del kernel para elementos rotados o rotar tus coordenadas al escribir en `fb_ptr`.)*

### 3.3 Entrada Táctil y Teclado (`app.input() -> Option<Input>`)

Ring-buffer de **32 eventos**. `poll()` ya invoca `yield_kernel()` internamente:

```rust
while let Some(ev) = inp.poll() {
    match ev.kind {
        ffi::INPUT_TOUCH_DOWN => { /* ev.x, ev.y (lógicos), ev.flags = dedo ID */ }
        ffi::INPUT_TOUCH_MOVE => { /* arrastre / pan / zoom */ }
        ffi::INPUT_TOUCH_UP   => { /* soltó */ }
        ffi::INPUT_KEY_BYTE   => { /* ev.key as u8 (ej. b'q' o 27 = ESC) */ }
        ffi::INPUT_POWER_BTN  => { /* botón físico POWER */ }
        _ => {}
    }
}
```

También existen `inp.clear()` y `inp.pending() -> u32`.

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

Otros métodos: `fs.open_write(path)`, `fs.open_dir(path)` (`dir.next_entry()? -> Option<PizzaDirEntry>`), `fs.stat(path)`, `fs.remove(path)`.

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

### 3.7 Hardware Extensible: `"usb_serial"`, I2C y GPIO (`app.device() -> Option<Device>`)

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

#### B. Buses I2C (`"i2c0"` a 400 kHz, `"i2c1"` a 100 kHz)

```rust
let mut i2c1 = dev.open_i2c(1)?;
let mut found = [0u8; 16];
let n = i2c1.scan(&mut found)?;

// Leer WHO_AM_I (reg 0x0F) del IMU LSM6DS3TR-C en 0x6A:
let mut who = [0u8; 1];
i2c1.write_read(0x6A, &[0x0F], &mut who)?;
```

#### C. GPIO con Protección de Pines (`0..=54` en ESP32-P4)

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

### 3.8 Red Síncrona y Sockets TCP/UDP (`app.net() -> Option<Net>`, `IFACE_NET = 0x0008` v2)

Requiere Wi-Fi conectado con DHCP asignado (`info.bound != 0`). Desde **Fase 21**, `IFACE_NET` v2 expone hasta **4 sockets TCP** (`2 KiB` RX / `1 KiB` TX c/u) y **4 sockets UDP** (hasta `458 B` por datagrama TX, soporta broadcast `255.255.255.255`), con cierre automático RAII al salir de la app:

```rust
if let Some(net) = app.net() {
    let info = net.status()?;
    if info.bound != 0 {
        let rtt_ms = net.ping(info.gateway, 2000)?;
        let ip = net.dns_resolve("example.com", 3000)?;
        let _bytes = net.http_get_to_file("http://192.168.1.200:8000/data.csv", "/logs/data.csv", 5000)?;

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
  -Os -ffreestanding -nostdlib -fno-builtin \
  -I sdk -T sdk/pizza_app.ld \
  mi_app.c -o mi_app.elf
```

**C++17:**
```bash
clang++ --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f \
  -Os -std=c++17 -ffreestanding -nostdlib -fno-builtin \
  -fno-exceptions -fno-rtti -fno-threadsafe-statics \
  -I sdk -T sdk/pizza_app.ld \
  mi_app.cpp -o mi_app.elf
```

### 4.2 Helpers incluidos en `sdk/pizza_helpers.h`

- **Consultas tipadas:** `pizza_get_display(api)`, `pizza_get_input(api)`, `pizza_get_fs(api)`, `pizza_get_telemetry(api)`, `pizza_get_audio(api)`, `pizza_get_smp(api)`, `pizza_get_device(api)`, `pizza_get_net(api)`.
- **Utilidades:** `pizza_strlen(s)`, `pizza_rgb565(r, g, b)`.
- **Logs y pantalla:**
  - `pizza_log(api, PIZZA_LOG_INFO, "app", "mensaje")`
  - `pizza_draw_text(disp, x, y, "texto", scale, r, g, b)`
  - `pizza_present_and_swap(disp, &surf, dirty_offset, dirty_len)`
- **I2C:** `pizza_dev_open_cstr(dev, "i2c1")`, `pizza_i2c_write(...)`, `pizza_i2c_write_read(...)`, `pizza_i2c_scan(...)`.
- **GPIO:** `pizza_gpio_config(dev, h, pin, is_output, pull)`, `pizza_gpio_write(dev, h, pin, high)`, `pizza_gpio_read(dev, h, pin)`.
- **Streaming USB (`"usb_serial"`):**
  - `int32_t h = pizza_usb_serial_open(dev);`
  - `pizza_usb_serial_flush(dev, h);`
  - `pizza_usb_serial_available(dev, h, &pending_bytes);`
  - `dev->dev_read(h, buf, sizeof(buf))` / `dev->dev_write(h, buf, len)` / `dev->dev_close(h)`.
- **Sockets TCP/UDP (`IFACE_NET` v2, Fase 21):**
  - `const PizzaNetApi *net = pizza_net_v2(api);`
  - TCP: `pizza_tcp_connect(net, ip, port, timeout_ms)`, `pizza_tcp_send(...)`, `pizza_tcp_recv(...)`, `pizza_tcp_state(...)`, `pizza_tcp_close(...)`.
  - UDP: `pizza_udp_open(net, local_port)`, `pizza_udp_send_to(net, s, ip, port, data, len)`, `pizza_udp_recv_from(net, s, buf, sizeof(buf), src_ip, &src_port)`, `pizza_udp_close(net, s)`.

### 4.3 Reglas específicas para C++ freestanding (sin `libc` ni `.init_array`)

1. **Sin constructores globales:** Todas las variables `static` o globales deben ser tipos POD trivialmente inicializados a cero (`.bss`) y configurados con una función `init()` llamada desde `pizza_main`.
2. **Sin `libc`:** No usar `snprintf`, `printf`, `memcpy`, `memset`, `new`/`delete`, ni `std::vector`/`std::string`. Escribí helpers propios breves para formateo entero/decimal.
3. **Evitar división/módulo de 64 bits (`int64_t / int64_t`):** En RV32 con `-nostdlib`, el compilador emite llamadas a `__divdi3`/`__udivdi3` (de `libgcc`/`compiler-rt`) que fallarán al enlazar. Mantené divisiones y escalados en `int32_t`/`uint32_t` o usá `float` (RV32F hardware).
4. **Si `-Os` emite `memset`/`memcpy` implícitos** al copiar structs grandes, agregá `extern "C" void *memcpy(...)` / `memset(...)` minimalistas o copiá campo por campo.

---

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

## 6. Checklist Rápido Anti-Errores (para otra IA)

- [ ] No usar `std`, `libc` ni crates externos; enlazar siempre con `sdk/pizza_app.ld` y `pizza_main` en `.text.pizza_main`.
- [ ] En C++, todas las globales son POD en `.bss` inicializadas dentro de `pizza_main` (no existe `.init_array`), y evitar divisiones de 64 bits (`int64_t /`).
- [ ] Buffers grandes (historiales de 1000+ muestras) van en `static` (`.bss`) o en `app.alloc(...)`, **nunca** en el stack de `pizza_main`.
- [ ] Verificar `disp.acquire()` antes de dibujar; si devuelve `PIZZA_ERR_NOT_READY`, loguear aviso y salir limpiamente.
- [ ] Llamar a `disp.present(off, len)` o `disp.present_all()` tras dibujar (el kernel maneja el shadow framebuffer estable y sincroniza `FB0`/`FB1` automáticamente sin parpadeo).
- [ ] Usar `"usb_serial"` (`PizzaDeviceApi`) para streaming binario o ráfagas >50 Hz, reservando `INPUT_KEY_BYTE` para teclas/comandos cortos.
- [ ] Incluir una salida limpia (botón táctil "Salir", tecla `q`/ESC o `INPUT_POWER_BTN`) y llamar `sleep_ms(...)` o `inp.poll()` en cada iteración del bucle principal (como respaldo ante bloqueos, `present()` y `dev_read("usb_serial")` bombean el kernel cada `5 ms`, `5× Ctrl+C` en `COM4` dispara rescate suave o reinicio en `500 ms`, y **POWER mantenido >= 3 s** reinicia por hardware desde la ISR de `TIMG0`).
- [ ] Verificar compilación con **0 errores y 0 warnings**.
