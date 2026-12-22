#![no_std]
#![no_main]

use pizza_sdk::{App, Args, ffi};

pizza_sdk::pizza_entry!(run);
pizza_sdk::default_panic_handler!();

unsafe extern "C" fn core1_work(a: usize, b: usize, c: usize) -> u32 {
    (a as u32).wrapping_mul(b as u32).wrapping_add(c as u32)
}

fn run(app: &App, args: Args<'_>) -> i32 {
    app.info("hello", "Hola desde /bin/hello.elf (usando pizza-sdk)!");
    app.log_fmt(
        ffi::LOG_INFO,
        "hello",
        format_args!("argc={} | prog='{}'", args.len(), args.program()),
    );
    for (idx, arg) in args.iter().enumerate().skip(1) {
        app.log_fmt(
            ffi::LOG_INFO,
            "hello",
            format_args!("  argv[{}] = '{}'", idx, arg),
        );
    }

    // 1) Probar HP Core 1 vía IFACE_SMP
    if let Some(smp) = app.smp() {
        if let Ok(val) = smp.run(core1_work, 6, 7, 100, 500) {
            if val == 142 {
                app.info("hello", "SMP Core 1 OK (6 * 7 + 100 = 142)");
            }
        }
    }

    // 2) Probar VFS síncrono con RAII File
    if let Some(fs) = app.fs() {
        if let Ok(mut f) = fs.open_write("/cfg/hello.txt") {
            let _ = f.write(b"PizzaOS /bin ABI v1 + pizza-sdk OK!");
        }
        if let Ok(mut f) = fs.open_read("/cfg/hello.txt") {
            let mut buf = [0u8; 64];
            if let Ok(n) = f.read(&mut buf) {
                if let Ok(s) = core::str::from_utf8(&buf[..n]) {
                    app.info("hello", s);
                }
            }
        }
    }

    // 3) Leer telemetría síncrona
    if let Some(telem) = app.telemetry() {
        if let Ok(snap) = telem.snapshot() {
            if snap.valid_mask != 0 {
                app.log_fmt(
                    ffi::LOG_INFO,
                    "hello",
                    format_args!("Telemetria OK (mask=0x{:X}, bat={}%)", snap.valid_mask, snap.bat_pct),
                );
            }
        }
    }

    // 3.5) Probar dispositivos extensibles ("i2c1" y "gpio" con protección de pines)
    if let Some(dev) = app.device() {
        if let Ok(mut i2c1) = dev.open_i2c(1) {
            let mut addrs = [0u8; 16];
            if let Ok(n) = i2c1.scan(&mut addrs) {
                app.log_fmt(
                    ffi::LOG_INFO,
                    "hello",
                    format_args!("I2C1 scan via PizzaDeviceApi: {} disp(s)", n),
                );
            }
        }
        // GPIO3 pertenece al kernel (POWER_KEY): debe rechazarse con PIZZA_ERR_NO_PERM
        let k_deny = dev.pin_claim(3).is_err();
        // GPIO24 es libre en reTerminal D1001: reclamar, leer como entrada y liberar
        if dev.pin_claim(24).is_ok() {
            if let Ok(mut gpio) = dev.open_gpio() {
                if gpio.config_input(24, ffi::GPIO_PULL_UP).is_ok() {
                    if let Ok(lvl) = gpio.read(24) {
                        app.log_fmt(
                            ffi::LOG_INFO,
                            "hello",
                            format_args!("GPIO24 claim+read OK (lvl={}, GPIO3 kernel protegido={})", u8::from(lvl), k_deny),
                        );
                    }
                }
            }
            let _ = dev.pin_release(24);
        }
    }

    // 3.6) Probar IFACE_NET síncrona (estado IP + ping al gateway + DNS)
    if let Some(net) = app.net() {
        if let Ok(info) = net.status() {
            if info.bound != 0 {
                app.log_fmt(
                    ffi::LOG_INFO,
                    "hello",
                    format_args!(
                        "Net IP={}.{}.{}.{} GW={}.{}.{}.{}",
                        info.ip[0], info.ip[1], info.ip[2], info.ip[3],
                        info.gateway[0], info.gateway[1], info.gateway[2], info.gateway[3],
                    ),
                );
                if let Ok(rtt) = net.ping(info.gateway, 1500) {
                    app.log_fmt(ffi::LOG_INFO, "hello", format_args!("Ping GW via IFACE_NET OK ({} ms)", rtt));
                }
                if let Ok(ip) = net.dns_resolve("localhost", 1500) {
                    app.log_fmt(
                        ffi::LOG_INFO,
                        "hello",
                        format_args!("DNS 'localhost' -> {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]),
                    );
                }
            }
        }
    }

    // 4) Si la pantalla está activa, dibujar tarjeta y esperar 4s o toque/tecla
    if let Some(disp) = app.display() {
        if disp.acquire().is_ok() {
            let _ = disp.clear(18, 22, 30);
            let _ = disp.fill_rect(40, 80, 720, 180, 30, 56, 92);
            let _ = disp.draw_text(70, 120, "PIZZA-KERNEL /BIN APP", 3, 255, 255, 255);
            let _ = disp.draw_text(
                70,
                190,
                "pizza-sdk + argc/argv - toca o espera 4s",
                2,
                140,
                220,
                255,
            );
            let _ = disp.present_all();

            let input = app.input();
            let t0 = app.uptime_ms();
            while app.uptime_ms().saturating_sub(t0) < 4000 {
                if let Some(inp) = input {
                    if let Some(ev) = inp.poll() {
                        if ev.kind == ffi::INPUT_TOUCH_DOWN || ev.kind == ffi::INPUT_KEY_BYTE {
                            break;
                        }
                    }
                }
                app.sleep_ms(20);
            }
            let _ = disp.release();
        }
    }

    0
}
