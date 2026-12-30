# PizzaOS Native ABI v1 — Especificación Normativa (Fase 38 — `IFACE_DISPLAY` v3 PPA escalado, `IFACE_AUDIO` v2 PCM streaming y Game SDK C/Rust; SDK UI modular C/Rust; Aislamiento HW simétrico RISC-V U-mode + 16 PMP + bounce buffers DMA + vDSO `ecall` en Core 0 y Core 1)

Este documento congela el contrato binario **ABI C v1** entre `pizza-kernel` (ESP32-P4) y los ejecutables nativos RISC-V almacenados en `/bin` (C, C++, Rust, Zig o ensamblador).

- **Estado:** Congelada (`PIZZA_ABI_MAGIC = 0x505A4131`, `PIZZA_ABI_VERSION = 1`).
- **Archivos normativos:**
  - `src/abi.rs` — fachada pública de la capa ABI v1.
  - `src/abi/{types,bounds,registry,guard,sys_display,sys_fs,sys_net,sys_misc}.rs` — tipos C ABI, validación pura ABI/DMA (`bounds.rs`, testeada en host), registro de interfaces/dispositivos/pines, `AppExecGuard` y handlers por subsistema.
  - `src/abi/contract.rs` — aserciones en tiempo de compilación (`size_of`, `align_of`, `offset_of!`).
  - `src/abi/elf.rs` — loader ELF32 RISC-V (`PT_LOAD`, W^X) + función pura `validate_elf32_riscv` verificada en host (`tests/host-tests`).
  - `src/abi/vdso.rs` — página vDSO 4 KiB en Flash (`-R-X`) con 76 stubs `ecall` (`0..=69`, `71..=76` + `exit=70`) y las 9 vtables C v1.
  - `sdk/pizza_api.h` — cabecera C99/C11 con `_Static_assert` para RV32.
  - `sdk/pizza_app.ld` — *linker script* oficial para binarios `/bin`.

---

## 1. Política de Compatibilidad y Congelamiento

1. **Inmutabilidad de v1:** Ningún campo existente en `PizzaApi`, las 8 sub-interfaces (`0x0001`–`0x0008`) ni los 6 tipos de datos C puede reordenarse, eliminarse o cambiar de firma/tipo dentro de `ABI_VERSION = 1`.
2. **Evolución *append-only*:** Una sub-interfaz puede subir de versión (`version = 2`, `version = 3`, etc.) **solo** agregando nuevos punteros de función al final del struct y actualizando `struct_size`. Los binarios viejos siguen siendo 100% compatibles sin recompilar.
3. **Descubrimiento por capacidad:** Las apps deben validar `api->magic == 0x505A4131` y `api->abi_version >= 1`, y obtener cada subsistema mediante `api->query_interface(iface_id, min_version)`. Si devuelve `NULL`, la capacidad no está disponible o es más vieja que `min_version`.
4. **Hardware futuro sin romper la ABI:**
   - Nuevos subsistemas oficiales obtienen un nuevo `iface_id` (`0x0009..=0x7FFF`) vía `register_interface()`.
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
| **`APP_CODE`** | `4 MiB..6 MiB` | `0x4840_0000..0x4860_0000` | **2 MiB** | `.text`, `.rodata` (incl. `.data.rel.ro`), `.data`, `.bss` del ELF |
| **`APP_HEAP`** | `6 MiB..8 MiB` | `0x4860_0000..0x4880_0000` | **2 MiB** | Arena bump dinámica expuesta por `api->alloc()` |

- **Aislamiento por hardware U-mode + PMP + vDSO `ecall` en Core 0 y Core 1 (Fases 33–34, 100% retrocompatible con ABI v1):** Los binarios `/bin` corren en **RISC-V User Mode (U-mode)** en **ambos cores HP** (`pizza_main` en Core 0 y trabajos `IFACE_SMP` en Core 1) con 16 entradas PMP (alineadas dinámicamente a la granularidad real del silicio, `128 B` en ESP32-P4 v1.3) y página vDSO de 4 KiB en Flash (`-R-X`, `pmp10`) que expone las 9 vtables C v1 mediante stubs `addi t0, zero, ID; ecall; ret` (y `pizza_vdso_exit` como `ra` inicial). Todas las interrupciones CLIC y traps en ambos cores conmutan pila U↔M atómicamente vía `mscratchcsw` (`0x348`). La memoria del kernel (L2MEM, Flash), `FB0`/`FB1`/`NET_DL`/`MEDIA_RAW`, los periféricos HP MMIO (`0x5000_0000..0x5010_0000`, bloqueados en `pmp12` sobre `pmp13`) y las instrucciones/CSRs privilegiados quedan inaccesibles por hardware; `APP_SHADOW_FB` (`pmp11`) se habilita y sincroniza dinámicamente en ambos cores **solo** tras `disp->acquire()`, y la preempción de bucles infinitos (`while(1){}`) revoca el bit `X` de `pmp04` (desde `TIMG0` en Core 0 o vía `SW_TO_CORE1` en Core 1) cubriendo el 100 % de `APP_CODE`.
- **Stacks aislados y zonas rojas PMP (Fases 29, 32, 33 y 34):** Core 0 corre sobre `APP_STACK` de **24 KiB** en `.bss` (con `argv` en su extremo superior y canary `0xA5A5_5A5A`) y Core 1 corre cada trabajo `IFACE_SMP` sobre `CORE1_APP_STACK` aislado de **8 KiB** en `.bss`, ambos alineados a 256 B con zona roja inferior de **256 B** excluida de `pmp08..09` y reforzada por `tselect=1`. Toda llamada ABI entra por `ecall` al stack del kernel de su hart (`32 KiB` en Core 0, `8 KiB` en Core 1). Al salir, Core 0 reporta el pico real de uso debajo de `argv`. Aun así, alojar buffers grandes en `.bss` o `api->alloc()`.
- **Validación estricta de punteros ABI y frontera DMA (Fase 32 + Consolidación):** Todos los punteros/slices pasados por la app a la ABI (incluidos buffers de `blit_rgb565`, sockets, dispositivos y FS) se validan en `src/abi/bounds.rs` (rango y alineación dentro de `APP_CODE`, `APP_HEAP` asignado, `APP_STACK` útil o `APP_SHADOW_FB` adquirido); de lo contrario la llamada retorna `PIZZA_ERR_INVALID`. Además, **ningún puntero de usuario se entrega jamás a un descriptor DMA**: `blit_rgb565` copia el rectángulo recortado al *bounce buffer* `APP_DMA_BOUNCE` (`26..28 MiB` PSRAM, fuera de `pmp11`/U-mode) antes de disparar PPA 2D-DMA CH1 (y ante auto-blits sobre `APP_SHADOW_FB`), SDHOST (microSD y Wi-Fi C6) opera sobre `DMA_BUF` (`32 KiB` L2MEM), `I2S0` sobre `BUFS` y `hw_jpeg` no está expuesto en ABI v1.
- **Reset de arena:** `APP_HEAP` se reinicia automáticamente al entrar y al salir de `pizza_main`. No existe `free()` individual en v1.

### 3.2 Reglas del Loader (`src/abi/elf.rs`)

El cargador valida el ELF en **dos pasadas** antes de escribir en PSRAM:

1. **Cabecera ELF32:** tamaño `>= 52 B`, magia `\x7FELF`, `ELFCLASS32` (`1`), `ELFDATA2LSB` (`1`), `ET_EXEC` (`2`), `EM_RISCV` (`243`), y `e_flags` compatible (rechaza ABI flotante `EF_RISCV_FLOAT_ABI_DOUBLE` / `ilp32d`).
2. **Program Headers:** `e_phentsize >= 32`, `1 <= e_phnum <= 32`, tabla completa dentro del archivo; rechaza `PT_DYNAMIC` y `PT_INTERP`.
3. **Entry point:** `e_entry` debe estar alineado a 2 bytes (`(e_entry & 1) == 0`) y caer dentro de un segmento `PT_LOAD` marcado ejecutable (`PF_X`).
4. **Segmentos `PT_LOAD` (W^X en PMP):** al menos un segmento no vacío (hasta 16), sin solapamiento virtual entre segmentos; para cada uno, `p_filesz <= p_memsz`, rango en archivo dentro del buffer y `[p_vaddr .. p_vaddr + p_memsz)` estrictamente contenido en `APP_CODE`. `sdk/pizza_app.ld` emite dos segmentos `PT_LOAD` separados y alineados a página de 4 KiB (`rx` `PF_R|PF_X` para `.text`/`.rodata`/`.data.rel.ro` y `rw` `PF_R|PF_W` para `.data`/`.bss`), aplicados por hardware en `pmp03..06` al ejecutar en U-mode.
5. **Carga y coherencia:** limpia a cero la huella residual en `APP_CODE`, copia `p_filesz` bytes, rellena `.bss` con ceros, ejecuta `sync_icache_range` (writeback L1/L2 DCache + invalidación L1 ICache + `fence rw, rw` + `fence.i`) y programa `fence.i` diferido en Core 1 antes de saltar a `pizza_main`.

---

## 4. Códigos de Retorno Estándar

Todas las funciones que devuelven `int32_t` usan valores `>= 0` para éxito (o descriptor/bytes/conteo) y valores `< 0` para error:

| Constante C | Constante Rust | Valor | Significado |
| :--- | :--- | :---: | :--- |
| `PIZZA_OK` | `PIZZA_OK` | `0` | Operación exitosa |
| `PIZZA_ERR_INVALID` | `PIZZA_ERR_INVALID` | `-1` | Parámetro nulo, UTF-8 inválido, rango o handle incorrecto |
| `PIZZA_ERR_NOT_FOUND` | `PIZZA_ERR_NOT_FOUND` | `-2` | Archivo, directorio o dispositivo inexistente |
| `PIZZA_ERR_NO_PERM` | `PIZZA_ERR_NO_PERM` | `-3` | Permiso denegado (ej. display no adquirido, pin del kernel, escritura prohibida) |
| `PIZZA_ERR_BUSY` | `PIZZA_ERR_BUSY` | `-4` | Recurso ocupado (dispositivo abierto, puerto ocupado, cola Core 1 llena, escritor activo en VFS) |
| `PIZZA_ERR_NO_MEM` | `PIZZA_ERR_NO_MEM` | `-5` | Sin memoria disponible |
| `PIZZA_ERR_IO` | `PIZZA_ERR_IO` | `-6` | Error de E/S en hardware o FAT32 |
| `PIZZA_ERR_NOT_READY` | `PIZZA_ERR_NOT_READY` | `-7` | Subsistema no inicializado, sin conexión pendiente (`tcp_accept`) o timeout |
| `PIZZA_ERR_UNSUPPORTED` | `PIZZA_ERR_UNSUPPORTED` | `-8` | Operación o `ioctl` no soportado |
| `PIZZA_ERR_TOO_MANY` | `PIZZA_ERR_TOO_MANY` | `-9` | Límite de descriptores/recursos alcanzado (ej. máximo 8 FDs o 4 sockets TCP/UDP) |
| `PIZZA_ERR_TIMEOUT` | `PIZZA_ERR_TIMEOUT` | `-10` | Timeout o aborto limpio del App Supervisor (Fase 27) |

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
| `PizzaDisplayApi` | `0x0001` | `3` | `64 B` | `acquire@8` (v1) / `present_rect@40` (v2) / `blit_rgb565_scaled@56` (v3) | `present_scaled_rgb565@60` |
| `PizzaInputApi` | `0x0002` | `1` | `20 B` | `poll@8` | `pending@16` |
| `PizzaFsApi` | `0x0003` | `3` | `52 B` | `open@8` (v1) / `rename@44` (v2) / `mkdir@48` (v3) | `mkdir@48` |
| `PizzaTelemetryApi` | `0x0004` | `2` | `16 B` | `snapshot@8` (v1) / `rtc_set@12` (v2) | `rtc_set@12` |
| `PizzaAudioApi` | `0x0005` | `2` | `44 B` | `init@8` (v1) / `pcm_open@28` (v2) | `pcm_close@40` |
| `PizzaSmpApi` | `0x0006` | `1` | `20 B` | `hart_id@8` | `wait@16` |
| `PizzaDeviceApi` | `0x0007` | `1` | `40 B` | `dev_open@8` | `pin_release@36` |
| `PizzaNetApi` (`IFACE_NET`) | `0x0008` | `3` | `68 B` | `status@8` (v1) / `tcp_connect@24` (v2) / `tcp_listen@60` (v3) | `tcp_accept@64` |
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

### 6.2 `IFACE_DISPLAY` (`0x0001`, `PizzaDisplayApi` v3 — append-only, `64 B`)
- `acquire(out_surface)` entra en `ActiveView::App` (silencia el shell/gestos de sistema mientras la app corre) y opcionalmente llena `out_surface`. Requiere que el display esté inicializado (`disp init` o botón Power); si no, devuelve `PIZZA_ERR_NOT_READY`.
- `release()` devuelve el control al compositor del sistema.
- `surface(out_surface)` consulta el descriptor RGB565 actual (`fb_ptr`, `width`, `height`, `stride_px`, `orientation`, `ready`).
- `present(dirty_offset, dirty_len)` envía el shadow framebuffer al panel (`0, 0` = pantalla completa). Requiere `acquire()` previo (`PIZZA_ERR_NO_PERM` en caso contrario).
- `set_orientation(orient)` cambia rotación lógica (`0=0°`, `1=90°`, `2=180°`, `3=270°`).
- `clear(r, g, b)`, `fill_rect(x, y, w, h, r, g, b)` y `draw_text(x, y, text, len, scale, r, g, b)` (`scale` acotado a `1..=8`) operan sobre el shadow framebuffer respetando la orientación activa. Desde la **Fase 30**, la fuente 8×8 del kernel (`src/gfx/font.rs`) soporta además los 15 glifos Latin-1 en español (`áéíóúÁÉÍÓÚñÑüÜ°¡¿`) de forma transparente a la ABI.
- **Extensión v2 (Fase 25, consultar con `query_interface(IFACE_DISPLAY, 2)`):**
  - `present_rect(x, y, w, h) -> i32` (`@40`): presenta un rectángulo 2D en **coordenadas lógicas** (el kernel convierte a físicas según `orientation` y sincroniza `APP_SHADOW_FB -> FB0/FB1` usando la unión 2D con el rectángulo previo). `(0, 0, 0, 0)` equivale a pantalla completa; un rectángulo fuera de pantalla o con `w <= 0 || h <= 0` (con `x/y != 0`) es no-op (`PIZZA_OK`). Bombea `poll_once()` con throttle igual que `present()`.
  - `draw_text_bg(x, y, text, len, scale, fg_rgb565, bg_rgb565) -> i32` (`@44`): dibuja texto con color de frente y fondo sólido RGB565 en una sola pasada (elimina el `fill_rect` previo en contadores en vivo).
  - `measure_text(text, len, scale, out_w, out_h) -> i32` (`@48`): calcula el ancho y alto exactos en píxeles (`8*scale` por carácter, `10*scale` por salto `\n`, `8*scale` última línea) y escribe en `out_w`/`out_h` si no son `NULL`. Devuelve el ancho medido `>= 0` o `< 0` si el texto no es UTF-8 válido.
  - `blit_rgb565(dst_x, dst_y, w, h, src, src_stride_px) -> i32` (`@52`): copia un bloque/sprite RGB565 (`u16` LE) al shadow framebuffer respetando `orientation` y clipping. Si `src_stride_px == 0` usa `w`; rechaza `src == NULL` o `src_stride_px < w` con `PIZZA_ERR_INVALID`.
- **Extensión v3 (Fase 38, consultar con `query_interface(IFACE_DISPLAY, 3)`):**
  - `blit_rgb565_scaled(dst_x, dst_y, dst_w, dst_h, src, src_w, src_h, src_stride_px) -> i32` (`@56`): escala y rota un buffer RGB565 (`src_w × src_h`, `<= 2 MiB`) al shadow framebuffer usando PPA SRM desde `APP_DMA_BOUNCE` (con fallback CPU nearest-neighbor ante recortes o razones no exactas en 8.4).
  - `present_scaled_rgb565(src, src_w, src_h, src_stride_px, flags) -> i32` (`@60`): copia el frame compacto (`<= 2 MiB`, ej. `320×200 = 128 KiB`) a `APP_DMA_BOUNCE` y dispara PPA SRM directo al backbuffer HW `FB0`/`FB1` + `commit_dma` en 1 pasada 2D-DMA (`flags`: `PIZZA_PRESENT_SCALE_FIT = 0` con bandas negras, `PIZZA_PRESENT_SCALE_STRETCH = 1`). Alimenta `app_checkpoint()` y `pump_kernel_throttled()`.
  - **Aceleración hardware PPA / 2D-DMA (Fases 26–27, transparente a la ABI):** `present_rect` y `blit_rgb565` delegan automáticamente al motor PPA SRM + 2D-DMA CH1 (burst `64 B` para proteger el ancho de banda PSRAM del VDMA MIPI-DSI) para bloques `>= 4 KiB`; `clear` y `fill_rect` operan en caché L1/L2 sobre `APP_SHADOW_FB` para evitar tormentas de flush/invalidate en medio del frame.
  - **Supervisor anti-congelamiento (Fase 27):** las apps `/bin` deben llamar a `sleep_ms`, `yield_kernel`, `inp->poll`, `present` o `present_rect` al menos cada **4.5 s**; en caso contrario el kernel aborta limpiamente el binario (o reinicia por `TIMG0` a 5.5 s / `MWDT0` hardware a 8 s). **POWER 1.5 s** o **3× `Ctrl+C`** en COM4 abortan la app y devuelven al shell sin reiniciar la placa.

### 6.3 `IFACE_INPUT` (`0x0002`, `PizzaInputApi` v1)
- `poll(out_ev) -> i32`: ejecuta un `poll_once()` y extrae el siguiente evento del ring-buffer de **64 entradas** (ampliado en Fase 39 con coalescing in-place de `TOUCH_MOVE` por `finger_id` y protección contra descarte de `TOUCH_DOWN`/`TOUCH_UP`; `1` = evento leído, `0` = cola vacía, `-1` = puntero nulo).
- `clear()` vacía la cola (y reinicia el diferenciador táctil); `pending() -> u32` devuelve cuántos eventos esperan (utilizado para pacing reactivo sin espera ciega).
- Tipos de evento: `TOUCH_DOWN=1`, `TOUCH_MOVE=2`, `TOUCH_UP=3` (`x, y` lógicos, `flags` = ID persistente de dedo `1..=255` hasta 5 dedos simultáneos generados por `src/kernel/touch_tracker.rs` con emisión individual de `TOUCH_UP` al levantar cualquier dedo), `KEY_BYTE=4` (`key` = byte serial), `POWER_BTN=5`.

### 6.4 `IFACE_FS` (`0x0003`, `PizzaFsApi` v3 — retrocompatible con v1 y v2)
- Opera síncronamente sobre `FdTable` en FAT32 (`PIZZAOS`) con hasta **8 FDs abiertos simultáneos** (1-based) y **1 escritor activo** (protegiendo el archivo temporal `~PIZZADL.PRT`). Los offsets `0..44` de v1 permanecen congelados.
- `open(path, len, mode)`: `FS_READ=0`, `FS_WRITE_TRUNC=1`, `FS_APPEND=2` (Fase 30: apertura al final en FAT32 sin reescribir el contenido previo; crea el archivo si no existe). Devuelve `fd >= 1` o `< 0`.
- `open_dir(path, len)` abre un directorio para iterar con `readdir(fd, out_entry)` (`1` = entrada leída, `0` = fin de directorio, `< 0` = error).
- `read(fd, out, len)` / `write(fd, data, len)` devuelven bytes transferidos (`>= 0`) o error `< 0`.
- `seek(fd, offset, whence)` (`SEEK_START=0`, `SEEK_CURRENT=1`, `SEEK_END=2`) devuelve la nueva posición o `< 0`.
- `stat(path, len, out_stat)`, `remove(path, len)`, `close(fd)`.
- **Extensión append-only v2 (Fase 23 — `query_interface(IFACE_FS, 2)`, `struct_size = 48 B`):**
  - `rename(src, src_len, dst, dst_len) -> PIZZA_OK | < 0` (`offset 44`): renombra o mueve un archivo regular de forma segura ante cortes de luz. Si `dst` ya existe como archivo regular, actualiza `first_cluster` y `size` en la entrada SFN de destino en una única escritura de sector (512 B), luego desvincula `src` y libera la cadena anterior de `dst` — evitando cualquier ventana con el destino ausente o en 0 bytes. Rechaza directorios (`PIZZA_ERR_NO_PERM` / `NotAFile`) y `~PIZZADL.PRT` con escritor activo (`PIZZA_ERR_BUSY`).
- **Extensión append-only v3 (Fase 29 — `query_interface(IFACE_FS, 3)`, `struct_size = 52 B`):**
  - `mkdir(path, path_len) -> PIZZA_OK | < 0` (`offset 48`): crea un subdirectorio FAT32 (8.3) de forma **idempotente** — retorna `PIZZA_OK` si el directorio ya existe y `PIZZA_ERR_NO_PERM` si la ruta existe como archivo regular.
- **Política de protección del sistema de archivos (Fase 32):** desde `IFACE_FS` (y `IFACE_NET::http_get_to_file`), las apps `/bin` pueden leer `/bin/*` y `/cfg/init.rc`, pero cualquier escritura, append, borrado, renombrado o `mkdir` sobre `/bin` o `/cfg/init.rc` (así como rutas con `..` o `~PIZZADL.PRT`) devuelve `PIZZA_ERR_NO_PERM (-3)`. El puente `Event::FsSync` opera sin asignaciones en heap.

### 6.5 `IFACE_TELEMETRY` (`0x0004`, `PizzaTelemetryApi` v2 — retrocompatible con v1)
- `snapshot(out_snap)`: copia el último estado muestreado de RTC, energía/batería e IMU. Verificar `valid_mask` con `PIZZA_TELEM_RTC` (`1<<0`), `PIZZA_TELEM_POWER` (`1<<1`) y `PIZZA_TELEM_IMU` (`1<<2`). Desde la **Fase 31**, el RTC PCF8563 se sincroniza automáticamente por SNTP (UDP:123) al conectar Wi-Fi y actualiza el snapshot al instante.
- **Extensión append-only v2 (Fase 31 — `query_interface(IFACE_TELEMETRY, 2)`, `struct_size = 16 B`):**
  - `rtc_set(year, month, day, hour, min, sec) -> PIZZA_OK | < 0` (`offset 12`): valida el calendario (`year` en `2000..=2099`, días exactos por mes incluyendo bisiestos), escribe el RTC PCF8563 y refresca el snapshot de telemetría. Devuelve `PIZZA_ERR_INVALID` si la fecha u hora está fuera de rango.

### 6.6 `IFACE_AUDIO` (`0x0005`, `PizzaAudioApi` v2 — append-only, `44 B`)
- `init()`, `set_volume(pct)` (`0..=100`), `set_mute(muted)`, `beep(freq_hz, duration_ms)`, `stop()`.
- **Extensión append-only v2 (Fase 38 — `query_interface(IFACE_AUDIO, 2)`, `struct_size = 44 B`):**
  - `pcm_open(sample_rate_hz, channels, bits) -> i32` (`@28`): abre un stream PCM no bloqueante (`8000..=48000 Hz`, `1|2` canales, `8` bits unsigned DMX o `16` bits signed LE), inicializa ES8311+I2S0 automáticamente y reserva una ventana de baja latencia (`32 KiB`, prime `4 KiB` ≈ 23 ms) en el anillo PCM del kernel.
  - `pcm_write(data, len) -> bytes_accepted | < 0` (`@32`): valida `data` vía `src/abi/bounds.rs`, remuestrea si difiere de 44.1 kHz 16-bit estéreo y empuja sin bloquear al anillo del kernel (0 punteros de usuario a AHB-GDMA CH0).
  - `pcm_queued() -> bytes | < 0` (`@36`): bytes en cola pendientes de reproducción (a `44.1 kHz` estéreo 16-bit = `176_400 B/s`).
  - `pcm_close() -> PIZZA_OK` (`@40`): detiene y limpia el anillo I2S0 (también invocado automáticamente por `AppExecGuard::drop`).

### 6.7 `IFACE_SMP` (`0x0006`, `PizzaSmpApi` v1)
- `hart_id() -> u32`: devuelve `0` en Core 0 o `1` en Core 1.
- `submit(func, a0, a1, a2) -> i32`: valida que `func` esté alineado a 2 B y pertenezca al rango ejecutable (`PF_X`) del binario cargado; encola `uint32_t func(size_t, size_t, size_t)` en HP Core 1 (que ejecuta `fence.i` tras cada carga ELF) y devuelve `seq > 0` o `< 0`.
- `wait(seq, timeout_ms, out_val) -> i32`: espera cooperativamente en tramos de 20 ms alimentando el App Watchdog (`app_checkpoint`) hasta `timeout_ms` y escribe el resultado en `out_val` (validado si no es `NULL`). Devuelve `PIZZA_OK` o `PIZZA_ERR_NOT_READY` por timeout.
- **Restricción de Core 1 y drenado seguro (Fase 32):** Las funciones ejecutadas en Core 1 **no deben** invocar métodos de `PizzaApi` que despachen sobre `Kernel` (el kernel rechaza llamadas desde `mhartid != 0` con `PIZZA_ERR_NO_PERM`); deben limitarse a cómputo puro, memoria compartida en PSRAM y `hart_id()`/`uptime_*()`. Al salir de la app, `AppExecGuard::drop` cancela trabajos en cola y drena Core 1 (hasta 500 ms) antes de desmontar `APP_CODE`/`APP_HEAP`.

### 6.8 `IFACE_DEVICE` (`0x0007`, `PizzaDeviceApi` v1)
- Hasta `MAX_DEVICES = 16` dispositivos nombrados registrados en el kernel (`register_device`).
- `dev_open(name, len) -> handle (>= 0)` (búsqueda case-insensitive; acceso exclusivo mientras esté abierto), `dev_close(handle)`, `dev_ioctl(handle, cmd, arg, arg_len)`, `dev_read(handle, out, len)`, `dev_write(handle, data, len)`.
- **Propiedad de pines GPIO (`0..=54` en ESP32-P4):**
  - `pin_status(gpio)` devuelve `PIN_FREE=0`, `PIN_KERNEL=1`, `PIN_APP=2` o `PIZZA_ERR_INVALID` si `gpio >= 55`.
  - `pin_claim(gpio)` asigna un pin libre a la app (`PIZZA_OK`), o rechaza con `PIZZA_ERR_NO_PERM` (reservado por el kernel) / `PIZZA_ERR_BUSY` (ya reclamado).
  - `pin_release(gpio)` libera un pin previamente reclamado por la app.
  - **Pines reservados por el kernel en reTerminal D1001 (`init_board_pins`):** `3, 4, 6..=18, 20..=23, 30..=33, 36..=48`. Los demás pines (`0, 1, 2, 5, 19, 24..=29, 34, 35, 49..=54`) arrancan como `PIN_FREE`.
- **Dispositivos integrados registrados:** `"i2c0"`, `"i2c1"` (Fase 32: direcciones críticas del sistema `0x18` ES8311, `0x20` PCA9535, `0x40` GSL3670/ES7210 y `0x51` RTC protegidas con `PIZZA_ERR_NO_PERM` ante `WRITE`/`WRITE_READ`; `SCAN` y periféricos externos permanecen habilitados), `"gpio"` (Fase 18; en Fase 32 `pin_release` y `AppExecGuard::drop` devuelven los pines liberados a entrada física hi-Z segura), `"usb_serial"` (Fase 20, ring ISR 2 KiB + RX 4 KiB + TX 64 B) y `"uart1"` (Fase 24, **EXPERIMENTAL / NO PROBADO / DESCONECTADO POR DEFECTO**).
  - **`"uart1"` / RS-485:** Arranca sin pines conectados (`dev_open("uart1")` devuelve `PIZZA_ERR_NOT_READY` hasta descomentar `drivers::uart1::attach(...)` en `src/main.rs`). Soporta `dev_read` (no bloqueante desde FIFO RX), `dev_write` (con control automático de `DE/RE` + `flush()` si está habilitado) e `ioctl`: `0x01` (`AVAILABLE`), `0x02` (`FLUSH`), `0x03` (`CONFIG`: `[baud_le:4, data_bits(5..8), parity(0=N,1=E,2=O), stop(1=1,2=2,3=1.5)]`) y `0x04` (`SET_DE_RE`: `[pin | 0xFF=off]`).

### 6.9 `IFACE_NET` (`0x0008`, `PizzaNetApi` v3 — retrocompatible con v1 y v2)
- Los offsets `0..24` (v1) y `24..60` (v2) permanecen congelados (`query_interface(IFACE_NET, 1)` y `query_interface(IFACE_NET, 2)` siguen funcionando sin recompilar).
- **Extensión append-only v2 (Fase 21 — `query_interface(IFACE_NET, 2)`):** stack TCP/IP embebido mínimo en `.bss` orientado a LAN local (sin TLS ni control de congestión completo; **no constituye una frontera de seguridad de red**) con **4 sockets TCP** (`2 KiB` RX / **`4 KiB` TX** desde Fase 30, `TCP_TX_CAP = 4096`, MSS TX `440 B`, ventana fija y retransmisión con backoff exponencial RTO hasta `8 s`) y **4 sockets UDP** (cola de 4 datagramas × `512 B`, payload TX máximo `458 B`, soporta broadcast `255.255.255.255`). Todos los sockets abiertos se cierran automáticamente en `AppExecGuard::drop`.
  - `tcp_connect(ip, port, timeout_ms) -> sock (0..3) | < 0`: si `timeout_ms > 0`, espera cooperativamente hasta `PIZZA_TCP_ESTABLISHED`; si `timeout_ms == 0`, retorna de inmediato en estado `PIZZA_TCP_CONNECTING`.
  - `tcp_send(sock, data, len) -> bytes_queued (>= 0) | < 0`: encola sin bloquear y despacha segmentos de hasta `440 B` con retransmisión automática.
  - `tcp_recv(sock, out, len) -> bytes_read (> 0) | 0 (sin datos aún) | PIZZA_ERR_NOT_READY (EOF) | PIZZA_ERR_IO (RST/abortado)`.
  - `tcp_state(sock) -> PIZZA_TCP_CLOSED(0) | CONNECTING(1) | ESTABLISHED(2) | CLOSE_WAIT(3) | CLOSING(4) | LISTEN(5)`.
  - `tcp_close(sock) -> PIZZA_OK`: desde Fase 29, drena cooperativamente los bytes pendientes en TX (hasta **150 ms**, bombeando `app_checkpoint()` y consultando `tcp_tx_pending`) antes de emitir `FIN|ACK` y liberar el slot (si era listener, limpia también cualquier conexión hija aún no aceptada).
  - `udp_open(local_port) -> sock (0..3) | < 0`: `local_port = 0` asigna puerto efímero (`49152..65535`).
  - `udp_send_to(sock, ip, port, data, len) -> bytes_sent | < 0`: resuelve ARP automáticamente (hasta `500 ms` si la caché ARP está fría).
  - `udp_recv_from(sock, out, len, out_ip, out_port) -> bytes_read (> 0) | 0 (sin datagramas)`.
  - `udp_close(sock) -> PIZZA_OK`.
- **Extensión append-only v3 (Fase 22 — `query_interface(IFACE_NET, 3)`, `struct_size = 68 B`):**
  - `tcp_listen(local_port) -> listener_sock (0..3) | < 0` (`offset 60`): abre un socket TCP en estado `PIZZA_TCP_LISTEN (5)` en el puerto `local_port` (`1..=65535`). Comparte el pool de 4 slots TCP (1 slot para el listener + hasta 3 clientes simultáneos). Devuelve `PIZZA_ERR_BUSY` si el puerto ya está en uso o `PIZZA_ERR_TOO_MANY` si no quedan slots.
  - `tcp_accept(listener_sock, out_ip, out_port) -> client_sock (0..3) | PIZZA_ERR_NOT_READY | < 0` (`offset 64`): **no bloqueante**. Si algún cliente completó el 3-way handshake TCP (incluso con payload HTTP piggybacked en el ACK final), devuelve el `client_sock` listo para `tcp_recv`/`tcp_send`/`tcp_close` y escribe opcionalmente IPv4 (`4 B`) y puerto remoto si `out_ip`/`out_port` no son `NULL`. Si no hay conexiones listas, devuelve `PIZZA_ERR_NOT_READY (-7)`.

---

## 7. Ciclo de Vida y Garantías RAII (`AppExecGuard`)

El kernel ejecuta cada binario dentro de `AppExecGuard::enter(kernel)` → `pizza_main(...)` → `drop(guard)`. Al retornar `pizza_main` (sea con código `0` o con error), el kernel garantiza automáticamente:

1. Desarme de `MWDT0`, triggers hardware (`tselect=1, 2`) y restauración de `mtvec`, `mtvt` y las entradas PMP originales de la ROM.
2. Cancelación de trabajos en cola y drenado obligatorio de Core 1 (hasta 500 ms) antes de liberar memoria de la app.
3. Aborto limpio de descargas HTTP `wget` / streaming pendientes (`NetCommand::AbortWget`, `Event::FsStreamAbort`) y detención de audio (`AudioCommand::Stop`).
4. Cierre de todos los sockets TCP (clientes y listeners) y UDP abiertos en `IFACE_NET` (`SockOp::CloseAll`, enviando `FIN|ACK` si corresponde).
5. Cierre de todos los file descriptors abiertos en `FdTable` (`close_all`, vía `Event::FsSync` sin heap).
6. Cierre de todos los dispositivos abiertos vía `PizzaDeviceApi` (`close_all_devices`).
7. Reset físico a entrada hi-Z segura y liberación de todos los pines marcados como `PIN_OWNER_APP` (`release_all_app_pins`).
8. Salida de `ActiveView::App` si la app adquirió la pantalla y no llamó a `release()`, limpieza de latches de rescate (`POWER`/`3× Ctrl+C`) y reinicio de `APP_HEAP` (`app_arena::reset()`).

**Responsabilidad de la app, excepciones recuperables y rescate (Fases 27, 29 y 32):** en bucles largos, llamar periódicamente a `api->yield_kernel()`, `api->sleep_ms(...)`, `input->poll(...)`, `disp->present()` o `disp->present_rect(...)` al menos cada **4.5 s** (las esperas internas de `IFACE_NET`, `IFACE_SMP::wait` y `audio->beep` ya alimentan el watchdog automáticamente). El **App Supervisor** protege al kernel en 4 niveles: (1) **excepciones síncronas recuperables** (`pizza_app_trap_entry` en `mtvec` + watchpoint HW `tselect=1` en la zona roja de `APP_STACK`): `IllegalInstruction`, accesos inválidos o desbordamiento de stack se diagnostican (`mcause`/`mepc`/`mtval`/`sp`/`ra`) y devuelven al shell sin reiniciar; (2) **aborto limpio cooperativo o por preempción HW (`tselect=2` sobre `APP_CODE`)**: **3× `Ctrl+C`** en COM4, **POWER >= 1.5 s** o **4.5 s** sin cooperar abortan incluso bucles `while(1){}` sin llamadas ABI y ejecutan `AppExecGuard::drop()`; (3) **reinicio de software silencioso** desde la ISR de `TIMG0` a los **5.5 s** (o **POWER >= 3 s** / **1 s** tras 3× `Ctrl+C` sin respuesta); (4) **reset hardware `MWDT0`** a los **8 s**. Nunca mantener secciones críticas globales cruzando `wfi()`.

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
  -Os -fno-pic -ffreestanding -nostdlib -fno-builtin \
  -I sdk -T sdk/pizza_app.ld \
  sdk/examples/hello_c/hello.c -o hello_c.elf
```
*(Si el compilador no tiene soporte de coma flotante hardware habilitado, usar `-mabi=ilp32` mientras el binario no pase `float`/`double` a través de la ABI — ninguna firma de ABI v1 usa tipos flotantes).*
