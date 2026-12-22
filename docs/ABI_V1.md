# PizzaOS Native ABI v1 — Especificación Normativa (Fase 21 — `IFACE_NET` v2)

Este documento congela el contrato binario **ABI C v1** entre `pizza-kernel` (ESP32-P4) y los ejecutables nativos RISC-V almacenados en `/bin` (C, C++, Rust, Zig o ensamblador).

- **Estado:** Congelada (`PIZZA_ABI_MAGIC = 0x505A4131`, `PIZZA_ABI_VERSION = 1`).
- **Archivos normativos:**
  - `src/abi.rs` — implementación y tablas estáticas del kernel.
  - `src/abi/contract.rs` — aserciones en tiempo de compilación (`size_of`, `align_of`, `offset_of!`).
  - `src/abi/elf.rs` — loader ELF32 RISC-V (`PT_LOAD`).
  - `sdk/pizza_api.h` — cabecera C99/C11 con `_Static_assert` para RV32.
  - `sdk/pizza_app.ld` — *linker script* oficial para binarios `/bin`.

---

## 1. Política de Compatibilidad y Congelamiento

1. **Inmutabilidad de v1:** Ningún campo existente en `PizzaApi`, las 8 sub-interfaces (`0x0001`–`0x0008`) ni los 6 tipos de datos C puede reordenarse, eliminarse o cambiar de firma/tipo dentro de `ABI_VERSION = 1`.
2. **Evolución *append-only*:** Una sub-interfaz puede subir de versión (`version = 2`, etc.) **solo** agregando nuevos punteros de función al final del struct y actualizando `struct_size`. Los binarios viejos siguen siendo 100% compatibles sin recompilar.
3. **Descubrimiento por capacidad:** Las apps deben validar `api->magic == 0x505A4131` y `api->abi_version >= 1`, y obtener cada subsistema mediante `api->query_interface(iface_id, min_version)`. Si devuelve `NULL`, la capacidad no está disponible o es más vieja que `min_version`.
4. **Hardware futuro sin romper la ABI:**
   - Nuevos subsistemas oficiales obtienen un nuevo `iface_id` (`0x0008..=0x7FFF`) vía `register_interface()`.
   - Extensiones privadas o experimentales de placa/proyecto usan `0x8000..=0xFFFF` (`PIZZA_IFACE_VENDOR_BASE`).
   - Periféricos genéricos (buses, sensores, actuadores) se exponen vía `register_device(name, DeviceOps)` y se consumen con `PizzaDeviceApi` (`dev_open` / `dev_ioctl` / `dev_read` / `dev_write` / `dev_close`) sin tocar ninguna tabla C.
5. **Cuándo se requiere `ABI_VERSION = 2`:** Solo ante cambios incompatibles en `PizzaApi` raíz, en el punto de entrada `pizza_main`, en la convención de llamada o en los tipos de datos compartidos.

---

## 2. Target, ISA y Convención de Llamada

| Parámetro | Valor congelado |
| :--- | :--- |
| **Arquitectura / Target** | `riscv32imafc-unknown-none-elf` (ESP32-P4 v1.3 / eco2, 360 MHz) |
| **Modelo de datos / Endianness** | ILP32 (punteros y `size_t` = 4 B), *Little-Endian* (`ELFDATA2LSB`) |
| **Punto de entrada** | `int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv)` |
| **Sección de entrada** | `.text.pizza_main` ubicada al inicio de `.text` (`ENTRY(pizza_main)`) |
| **Código de salida** | `0` = éxito; distinto de `0` = código de error definido por la app (registrado en consola) |
| **`argc` / `argv`** | Hasta **16 argumentos** NUL-terminados (`argc` en `1..=16`, con soporte de comillas simples y dobles); `argv[0]` es el nombre del binario (hasta 64 B) y el pool de argumentos soporta hasta 272 B. |

---

## 3. Mapa de Memoria y Contrato ELF32

### 3.1 Particiones PSRAM reservadas para `/bin`

La PSRAM externa de 32 MiB está mapeada en `0x4800_0000..0x4A00_0000`. Las particiones de apps están verificadas en compilación en `src/platform/psram.rs` y `src/abi/contract.rs`:

| Región | Offset PSRAM | Dirección virtual/física | Tamaño | Uso |
| :--- | :--- | :--- | :--- | :--- |
| **`APP_CODE`** | `4 MiB..6 MiB` | `0x4840_0000..0x4860_0000` | **2 MiB** | `.text`, `.rodata`, `.data`, `.bss` del ELF |
| **`APP_HEAP`** | `6 MiB..8 MiB` | `0x4860_0000..0x4880_0000` | **2 MiB** | Arena bump dinámica expuesta por `api->alloc()` |

- **Stack:** La app corre sobre el stack activo de Core 0 (no debe alojar buffers grandes en stack; usar `.bss` o `api->alloc()`).
- **Reset de arena:** `APP_HEAP` se reinicia automáticamente al entrar y al salir de `pizza_main`. No existe `free()` individual en v1.

### 3.2 Reglas del Loader (`src/abi/elf.rs`)

El cargador valida el ELF en **dos pasadas** antes de escribir en PSRAM:

1. **Cabecera ELF32:** tamaño `>= 52 B`, magia `\x7FELF`, `ELFCLASS32` (`1`), `ELFDATA2LSB` (`1`), `ET_EXEC` (`2`), `EM_RISCV` (`243`).
2. **Program Headers:** `e_phentsize >= 32`, `1 <= e_phnum <= 32`, tabla completa dentro del archivo.
3. **Entry point:** `e_entry` debe estar dentro de `[0x4840_0000 .. 0x4860_0000)` y alineado a 2 bytes (`(e_entry & 1) == 0`, compatible con RV32C).
4. **Segmentos `PT_LOAD`:** al menos un segmento no vacío; para cada uno, `p_filesz <= p_memsz`, rango en archivo dentro del buffer y `[p_vaddr .. p_vaddr + p_memsz)` estrictamente contenido en `APP_CODE`.
5. **Carga y coherencia:** copia `p_filesz` bytes, rellena `p_memsz - p_filesz` bytes (`.bss`) con ceros y ejecuta `sync_icache_range` (writeback L1/L2 DCache + invalidación L1 ICache en Core 0/1 + `fence rw, rw` + `fence.i`) antes de saltar a `pizza_main`.

---

## 4. Códigos de Retorno Estándar

Todas las funciones que devuelven `int32_t` usan valores `>= 0` para éxito (o descriptor/bytes/conteo) y valores `< 0` para error:

| Constante C | Constante Rust | Valor | Significado |
| :--- | :--- | :---: | :--- |
| `PIZZA_OK` | `PIZZA_OK` | `0` | Operación exitosa |
| `PIZZA_ERR_INVALID` | `PIZZA_ERR_INVALID` | `-1` | Parámetro nulo, UTF-8 inválido, rango o handle incorrecto |
| `PIZZA_ERR_NOT_FOUND` | `PIZZA_ERR_NOT_FOUND` | `-2` | Archivo, directorio o dispositivo inexistente |
| `PIZZA_ERR_NO_PERM` | `PIZZA_ERR_NO_PERM` | `-3` | Permiso denegado (ej. display no adquirido, pin del kernel, escritura prohibida) |
| `PIZZA_ERR_BUSY` | `PIZZA_ERR_BUSY` | `-4` | Recurso ocupado (dispositivo abierto, cola Core 1 llena, escritor activo en VFS) |
| `PIZZA_ERR_NO_MEM` | `PIZZA_ERR_NO_MEM` | `-5` | Sin memoria disponible |
| `PIZZA_ERR_IO` | `PIZZA_ERR_IO` | `-6` | Error de E/S en hardware o FAT32 |
| `PIZZA_ERR_NOT_READY` | `PIZZA_ERR_NOT_READY` | `-7` | Subsistema no inicializado o timeout (ej. display sin `disp init`, SMP wait) |
| `PIZZA_ERR_UNSUPPORTED` | `PIZZA_ERR_UNSUPPORTED` | `-8` | Operación o `ioctl` no soportado |
| `PIZZA_ERR_TOO_MANY` | `PIZZA_ERR_TOO_MANY` | `-9` | Límite de descriptores/recursos alcanzado (ej. máximo 8 FDs abiertos) |

---

## 5. Layouts Binarios Congelados (RV32 / ILP32)

Todos los structs usan `#[repr(C)]` y alineación de 4 bytes en `riscv32imafc-unknown-none-elf`. Estos valores están bloqueados tanto en `src/abi/contract.rs` como en `sdk/pizza_api.h`:

### 5.1 Tipos de datos compartidos

| Tipo C | Tipo Rust | Tamaño | Align | Offsets clave |
| :--- | :--- | :---: | :---: | :--- |
| `PizzaInputEvent` | `InputEvent` | `20 B` | `4` | `kind@0`, `x@4`, `y@8`, `key@12`, `flags@16` |
| `PizzaAppSurface` | `AppSurface` | `12 B` | `4` | `fb_ptr@0`, `width@4`, `height@6`, `stride_px@8`, `orientation@10`, `ready@11` |
| `PizzaFileStat` | `FdStatOut` | `8 B` | `4` | `size@0`, `is_dir@4`, `_pad[3]@5` |
| `PizzaDirEntry` | `FdDirOut` | `88 B` | `4` | `name[80]@0`, `name_len@80`, `is_dir@81`, `_pad[2]@82`, `size@84` |
| `PizzaTelemetrySnapshot` | `TelemetrySnapshot` | `52 B` | `4` | `valid_mask@0`, `rtc_year@4`, `rtc_ok@11`, `_pad0@12` (+3 B pad), `vbus_mv@16`, `vbat_mv@20`, `bat_pct@24`, `accel_mg@28`, `temp_dc@34`, `gyro_mdps@36`, `updated_ms@48` |
| `PizzaNetInfo` | `NetInfo` | `20 B` | `1` | `bound@0`, `ip[4]@4`, `subnet[4]@8`, `gateway[4]@12`, `dns[4]@16` |

### 5.2 Tablas de funciones (vtables)

| Vtable | `iface_id` | `version` | Tamaño (RV32) | Primer método | Último método |
| :--- | :---: | :---: | :---: | :--- | :--- |
| `PizzaApi` (raíz) | — | `1` | `60 B` | `query_interface@16` | `backlight_set@56` |
| `PizzaDisplayApi` | `0x0001` | `1` | `40 B` | `acquire@8` | `draw_text@36` |
| `PizzaInputApi` | `0x0002` | `1` | `20 B` | `poll@8` | `pending@16` |
| `PizzaFsApi` | `0x0003` | `1` | `44 B` | `open@8` | `close@40` |
| `PizzaTelemetryApi` | `0x0004` | `1` | `12 B` | `snapshot@8` | `snapshot@8` |
| `PizzaAudioApi` | `0x0005` | `1` | `28 B` | `init@8` | `stop@24` |
| `PizzaSmpApi` | `0x0006` | `1` | `20 B` | `hart_id@8` | `wait@16` |
| `PizzaDeviceApi` | `0x0007` | `1` | `40 B` | `dev_open@8` | `pin_release@36` |
| `PizzaNetApi` (`IFACE_NET`) | `0x0008` | `2` | `60 B` | `status@8` (v1) / `tcp_connect@24` (v2) | `udp_close@56` |
| *(Reservado)* Vendor | `0x8000..=0xFFFF` | — | — | Extensiones de placa/proyecto | — |

---

## 6. Referencia de Interfaces v1

### 6.1 Tabla raíz `PizzaApi`
- `query_interface(iface_id, min_version) -> const void*`: devuelve el puntero inmutable a la sub-interfaz si `version >= min_version`, o `NULL`.
- `log_write(level, tag_ptr, tag_len, msg_ptr, msg_len)`: escribe en la consola del kernel (`LOG_INFO=0`, `LOG_WARN=1`, `LOG_ERROR=2`). Si `tag` está vacío o es nulo usa `"app"`.
- `uptime_ms() -> u64` / `uptime_us() -> u64`: tiempo monotónico desde el arranque.
- `sleep_ms(ms)`: espera cooperativa que bombea `Kernel::poll_once()` mientras duerme.
- `yield_kernel()`: cede un ciclo de despacho cooperativo al kernel (IRQs, timers, entrada, Wi-Fi).
- `alloc(size, align) -> *mut u8`: asigna memoria en `APP_HEAP` (`6..8 MiB`); devuelve `NULL` si se agota.
- `arena_used() -> usize` / `arena_free() -> usize`: ocupación actual de `APP_HEAP`.
- `led_set(color_code) -> i32`: LED RGB de placa (`0=OFF..7=WHITE`).
- `backlight_set(on) -> i32`: enciende (`!= 0`) o apaga (`0`) el backlight vía PCA9535.

### 6.2 `IFACE_DISPLAY` (`0x0001`, `PizzaDisplayApi` v1)
- `acquire(out_surface)` entra en `ActiveView::App` (silencia el shell/gestos de sistema mientras la app corre) y opcionalmente llena `out_surface`. Requiere que el display esté inicializado (`disp init` o botón Power); si no, devuelve `PIZZA_ERR_NOT_READY`.
- `release()` devuelve el control al compositor del sistema.
- `surface(out_surface)` consulta el descriptor RGB565 actual (`fb_ptr`, `width`, `height`, `stride_px`, `orientation`, `ready`).
- `present(dirty_offset, dirty_len)` envía el backbuffer al panel (`0, 0` = pantalla completa). Requiere `acquire()` previo (`PIZZA_ERR_NO_PERM` en caso contrario).
- `set_orientation(orient)` cambia rotación lógica (`0=0°`, `1=90°`, `2=180°`, `3=270°`).
- `clear(r, g, b)`, `fill_rect(x, y, w, h, r, g, b)` y `draw_text(x, y, text, len, scale, r, g, b)` (`scale` acotado a `1..=8`) operan sobre el backbuffer respetando la orientación activa.

### 6.3 `IFACE_INPUT` (`0x0002`, `PizzaInputApi` v1)
- `poll(out_ev) -> i32`: ejecuta un `poll_once()` y extrae el siguiente evento del ring-buffer de 32 entradas (`1` = evento leído, `0` = cola vacía, `-1` = puntero nulo).
- `clear()` vacía la cola; `pending() -> u32` devuelve cuántos eventos esperan.
- Tipos de evento: `TOUCH_DOWN=1`, `TOUCH_MOVE=2`, `TOUCH_UP=3` (`x, y` lógicos, `flags` = ID de dedo), `KEY_BYTE=4` (`key` = byte serial), `POWER_BTN=5`.

### 6.4 `IFACE_FS` (`0x0003`, `PizzaFsApi` v1)
- Opera síncronamente sobre `FdTable` en FAT32 (`PIZZAOS`) con hasta **8 FDs abiertos simultáneos** (1-based) y **1 escritor activo** (protegiendo el archivo temporal `~PIZZADL.PRT`).
- `open(path, len, mode)`: `FS_READ=0`, `FS_WRITE_TRUNC=1`. Devuelve `fd >= 1` o `< 0`.
- `open_dir(path, len)` abre un directorio para iterar con `readdir(fd, out_entry)` (`1` = entrada leída, `0` = fin de directorio, `< 0` = error).
- `read(fd, out, len)` / `write(fd, data, len)` devuelven bytes transferidos (`>= 0`) o error `< 0`.
- `seek(fd, offset, whence)` (`SEEK_START=0`, `SEEK_CURRENT=1`, `SEEK_END=2`) devuelve la nueva posición o `< 0`.
- `stat(path, len, out_stat)`, `remove(path, len)`, `close(fd)`.

### 6.5 `IFACE_TELEMETRY` (`0x0004`, `PizzaTelemetryApi` v1)
- `snapshot(out_snap)`: copia el último estado muestreado de RTC, energía/batería e IMU. Verificar `valid_mask` con `PIZZA_TELEM_RTC` (`1<<0`), `PIZZA_TELEM_POWER` (`1<<1`) y `PIZZA_TELEM_IMU` (`1<<2`).

### 6.6 `IFACE_AUDIO` (`0x0005`, `PizzaAudioApi` v1)
- `init()`, `set_volume(pct)` (`0..=100`), `set_mute(muted)`, `beep(freq_hz, duration_ms)`, `stop()`.

### 6.7 `IFACE_SMP` (`0x0006`, `PizzaSmpApi` v1)
- `hart_id() -> u32`: devuelve `0` en Core 0 o `1` en Core 1.
- `submit(func, a0, a1, a2) -> i32`: encola `uint32_t func(size_t, size_t, size_t)` en HP Core 1; devuelve `seq > 0` o `PIZZA_ERR_BUSY`.
- `wait(seq, timeout_ms, out_val) -> i32`: espera hasta `timeout_ms` y escribe el resultado en `out_val` (si no es `NULL`). Devuelve `PIZZA_OK` o `PIZZA_ERR_NOT_READY` por timeout.
- **Restricción de Core 1:** Las funciones ejecutadas en Core 1 **no deben** invocar métodos de `PizzaApi` que despachen sobre `Kernel` (display, FS, audio, LED); deben limitarse a cómputo puro, memoria en PSRAM/buffers compartidos y `hart_id()`.

### 6.8 `IFACE_DEVICE` (`0x0007`, `PizzaDeviceApi` v1)
- Hasta `MAX_DEVICES = 16` dispositivos nombrados registrados en el kernel (`register_device`).
- `dev_open(name, len) -> handle (>= 0)` (búsqueda case-insensitive; acceso exclusivo mientras esté abierto), `dev_close(handle)`, `dev_ioctl(handle, cmd, arg, arg_len)`, `dev_read(handle, out, len)`, `dev_write(handle, data, len)`.
- **Propiedad de pines GPIO (`0..=54` en ESP32-P4):**
  - `pin_status(gpio)` devuelve `PIN_FREE=0`, `PIN_KERNEL=1`, `PIN_APP=2` o `PIZZA_ERR_INVALID` si `gpio >= 55`.
  - `pin_claim(gpio)` asigna un pin libre a la app (`PIZZA_OK`), o rechaza con `PIZZA_ERR_NO_PERM` (reservado por el kernel) / `PIZZA_ERR_BUSY` (ya reclamado).
  - `pin_release(gpio)` libera un pin previamente reclamado por la app.
  - **Pines reservados por el kernel en reTerminal D1001 (`init_board_pins`):** `3, 4, 6..=18, 20..=23, 30..=33, 36..=48`. Los demás pines (`0, 1, 2, 5, 19, 24..=29, 34, 35, 49..=54`) arrancan como `PIN_FREE`.
- **Dispositivos integrados registrados:** `"i2c0"`, `"i2c1"`, `"gpio"` (Fase 18) y `"usb_serial"` (Fase 20, ring ISR 2 KiB + RX 4 KiB + TX 64 B).

### 6.9 `IFACE_NET` (`0x0008`, `PizzaNetApi` v2 — retrocompatible con v1)
- Los offsets `0..24` (`version`, `struct_size`, `status`, `dns_resolve`, `ping`, `http_get_to_file`) permanecen congelados respecto de v1 (`query_interface(IFACE_NET, 1)` sigue funcionando sin recompilar).
- **Extensión append-only v2 (Fase 21 — `query_interface(IFACE_NET, 2)`):** pool estático en `.bss` con **4 sockets TCP** (`2 KiB` RX / `1 KiB` TX / MSS TX `440 B` c/u) y **4 sockets UDP** (cola de 4 datagramas × `512 B`, payload TX máximo `458 B`, soporta broadcast `255.255.255.255`). Todos los sockets abiertos se cierran automáticamente en `AppExecGuard::drop`.
  - `tcp_connect(ip, port, timeout_ms) -> sock (0..3) | < 0`: si `timeout_ms > 0`, espera cooperativamente hasta `PIZZA_TCP_ESTABLISHED`; si `timeout_ms == 0`, retorna de inmediato en estado `PIZZA_TCP_CONNECTING`.
  - `tcp_send(sock, data, len) -> bytes_queued (>= 0) | < 0`: encola sin bloquear y despacha segmentos de hasta `440 B` con retransmisión automática.
  - `tcp_recv(sock, out, len) -> bytes_read (> 0) | 0 (sin datos aún) | PIZZA_ERR_NOT_READY (EOF) | PIZZA_ERR_IO (RST/abortado)`.
  - `tcp_state(sock) -> PIZZA_TCP_CLOSED(0) | CONNECTING(1) | ESTABLISHED(2) | CLOSE_WAIT(3) | CLOSING(4)`.
  - `tcp_close(sock) -> PIZZA_OK`: envía `FIN|ACK` si corresponde y libera el slot.
  - `udp_open(local_port) -> sock (0..3) | < 0`: `local_port = 0` asigna puerto efímero (`49152..65535`).
  - `udp_send_to(sock, ip, port, data, len) -> bytes_sent | < 0`: resuelve ARP automáticamente (hasta `500 ms` si la caché ARP está fría).
  - `udp_recv_from(sock, out, len, out_ip, out_port) -> bytes_read (> 0) | 0 (sin datagramas)`.
  - `udp_close(sock) -> PIZZA_OK`.

---

## 7. Ciclo de Vida y Garantías RAII (`AppExecGuard`)

El kernel ejecuta cada binario dentro de `AppExecGuard::enter(kernel)` → `pizza_main(...)` → `drop(guard)`. Al retornar `pizza_main` (sea con código `0` o con error), el kernel garantiza automáticamente:

1. Cierre de todos los file descriptors abiertos en `FdTable` (`close_all`).
2. Cierre de todos los sockets TCP/UDP abiertos en `IFACE_NET` v2 (`SockOp::CloseAll`, enviando `FIN|ACK` si corresponde).
3. Cierre de todos los dispositivos abiertos vía `PizzaDeviceApi` (`close_all_devices`).
4. Liberación de todos los pines marcados como `PIN_OWNER_APP` (`release_all_app_pins`).
5. Salida de `ActiveView::App` si la app adquirió la pantalla y no llamó a `release()`.
6. Reinicio de `APP_HEAP` (`app_arena::reset()`).

**Responsabilidad de la app y rescate de emergencia:** en bucles largos, llamar periódicamente a `api->yield_kernel()`, `api->sleep_ms(...)` o `input->poll(...)`. Como respaldo ante bloqueos en `ActiveView::App`, `disp->present()` y `dev_read("usb_serial")` bombean cooperativamente el kernel (al menos cada 5 ms), **5× `Ctrl+C` (`0x03`) consecutivos** en `COM4` inyectan `INPUT_POWER_BTN` (o reinician en `500 ms` si Core 0 no responde) y mantener el botón físico **POWER >= 3 s** dispara un reinicio directo desde la ISR de `TIMG0`. Nunca mantener secciones críticas globales cruzando `wfi()`.

---

## 8. Guía Rápida de Compilación para `/bin`

### Rust (`#![no_std]`, edición 2024)
Tomar `sdk/examples/hello_rs` como plantilla:
```bash
cd sdk/examples/hello_rs
cargo build --release
```
El binario generado en `target/riscv32imafc-unknown-none-elf/release/<nombre>` ya está enlazado en `0x48400000` con `sdk/pizza_app.ld` y listo para subir por `wget` o copiar a `/bin/<nombre>.elf` en la microSD.

### C99 / C11 (Clang / GCC RISC-V)
Tomar `sdk/examples/hello_c/hello.c` como plantilla:
```bash
clang --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f \
  -Os -ffreestanding -nostdlib -fno-builtin \
  -I sdk -T sdk/pizza_app.ld \
  sdk/examples/hello_c/hello.c -o hello_c.elf
```
*(Si el compilador no tiene soporte de coma flotante hardware habilitado, usar `-mabi=ilp32` mientras el binario no pase `float`/`double` a través de la ABI — ninguna firma de ABI v1 usa tipos flotantes).*
