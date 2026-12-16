Contexto del proyecto: pizza-kernel
Objetivo: Construir desde cero un microkernel bare-metal modular en Rust (#![no_std], #![no_main]) llamado pizza-kernel, priorizando arquitectura limpia, comprensión de internals de OS/hardware y confiabilidad antes que usar un RTOS armado.

Hardware y toolchain:

MCU: ESP32-P4 RISC-V (riscv32imafc, silicio v1.3), montado en una Seeed Studio reTerminal D1001 (con esquemático KiCad de 13 hojas adjunto en la conversación; incluye ESP32-P4, 32 MB PSRAM, 256 Mb QSPI Flash, ESP32-C6, Wio-LR1121, LCD DSI, cámara CSI, audio ES8311/ES7210, IMU LSM6DS3TR-C, RTC PCF8563, expansor I2C PCA9535, botones y LEDs/RGB).

HAL: esp-hal renombrado como esp-hal-p4-pre-v3 (1.1.0-p4v13.2, features ["esp32p4", "unstable"]), esp-println (0.19, jtag-serial), critical-section (1.2), embedded-alloc (0.7, feature llff). En esta versión del HAL, UsbSerialJtag vive en esp_hal::usb::usb_serial_jtag::UsbSerialJtag.

Compilación: En Windows PowerShell con cargo run --release y espflash monitor. (Nota de Rust 2024: en patrones sobre &Event usar &Event::SerialByte(byte)).

Arquitectura y decisiones de diseño
Patrón de slices + Event Bus:

src/kernel.rs define enum Event, trait Slice (name(), on_event(&mut self, event: &Event, bus: &mut EventBus)), EventBus (cola VecDeque en heap con tope defensivo MAX_QUEUE_LEN = 64) y el despachador Kernel (Vec<Box<dyn Slice>>).

Las slices se desacoplan emitiendo eventos (bus.emit(...)) en vez de importarse entre sí.

Memoria:

Arena estática de 64 KiB (65536 bytes) en .bss alineada a 16 bytes (MaybeUninit<u8>, &raw mut ARENA, inicialización idempotente con AtomicBool) administrada por embedded_alloc::LlffHeap + extern crate alloc.

Stack crece hacia abajo (ABI RISC-V); el heap vive acotado dentro de la arena de 64 KiB sin sbrk libre hacia el stack.

Regla del kernel: las ISRs nunca tocan el heap ni imprimen por consola; solo limpian flags de hardware y actualizan atómicos o ring buffers estáticos protegidos con critical_section::Mutex.

Ejecución de bajo consumo:

Bucle principal en Kernel::run() drena timer::take_tick() y shell::take_byte(), despacha eventos pendientes y, si la cola está vacía, ejecuta system::wait_for_interrupt() (wfi en asm RISC-V).

Estado actual (Fases 1 a 5)
Fase 1 (Bring-up): boot.rs, console.rs (macros de log con timestamps y write_str), system.rs (System::init, uptime_ms, wait_for_interrupt, reboot).

Fase 2 (Timer / IRQ): timer.rs con TIMG0 (PeriodicTimer), ISR on_tick limpiando interrupción y actualizando AtomicU32 / AtomicBool. Verificado en placa: ticks clavados cada 1000 ms sin deriva y wfi estable en silicio v1.3.

Fase 3 (Memoria): memory.rs con 64 KiB de heap y MemoryMonitor (Slice). Verificado: 65536 B totales, Vec prueba/drop limpio a 0 B usados, y ~168 B constantes de estructuras iniciales del bus/slices.

Fase 4 (Event Bus): kernel.rs y heartbeat.rs (Slice que emite MemoryReportRequested cada N ticks y soporta ToggleHeartbeat). Verificado en placa.

Fase 5 (I/O y Drivers — casi cerrada):

shell.rs: toma USB_DEVICE (UsbSerialJtag), habilita interrupción RX (on_usb_rx), drena FIFO en un ring buffer circular estático de 64 bytes (RxRing), hace eco/line discipline (\r\n, backspace) y parsea comandos sin allocar (help, info, mem, uptime, hb, led <on|off|toggle|status>, reboot). Heap estable en 256 B con MemoryMonitor + Heartbeat + Shell + Led.

gpio.rs: slice Led (Output<'static>) ya creada y respondiendo a comandos led on/off/toggle/status por el bus. Pendiente verificar en hardware físico: GPIO2 conmuta en el driver, pero no encendió ningún LED visible en la reTerminal D1001 (en el esquemático figuran señales LED_R, LED_G, LED_B, Charge_LED, Boot_Button, Reset_Button y expansor I2C PCA9535 en 0x20, faltando confirmar el pin/canal exacto en las hojas del esquemático o probar con LED externo/multímetro / botón con IRQ).

Próximos pasos sugeridos
Cerrar Fase 5 (confirmar pin de LED/RGB/botón con IRQ en el esquemático de la D1001 o con prueba externa y hacer commit).

Fase 6: Multicore / SMP (despertar el segundo core del ESP32-P4 con stack propio y coordinación segura).