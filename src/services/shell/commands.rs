use alloc::boxed::Box;

use crate::kernel::{
    ArbiterCommand, AudioCommand, C6Command, CompositorCommand, DashboardCommand, DateTime, DisplayCommand, Event, EventBus, ExpanderCommand, FsCommand, FsDirKind, FsStr, I2cCommand,
    ImuCommand, LedAction, LedColor, NetCommand, Orientation, PowerCommand, PsramCommand, RtcCommand, SdCommand, SmpCommand,
    TerminalCommand, TouchCommand, VideoCommand, VideoPlayRequest, WgetRequest, WifiCommand, WifiConnectRequest,
};
use crate::platform::{app_guard, boot, console, system, timer};

pub(super) fn execute(line: &str, bus: &mut EventBus) {
    let mut parts = line.split_whitespace();
    let Some(cmd) = parts.next() else {
        return;
    };

    match cmd {
        "help" => {
            console::info!(
                "shell",
                "Comandos: help | info | mem | uptime | pmp | led <color|on|off|toggle|status> | i2c scan [0|1] | exp status | bl <on|off> | reboot | psram | rtc | ntp | imu | power | touch | disp | dash | term | smp | sd | wifi | net | ping | dns | wget | audio | aud | sleep | initrc"
            );
        }
        "pmp" => {
            app_guard::log_hw_security_probe();
        }
        "info" => {
            console::info!(
                "shell",
                "{} v{} (ESP32-P4 v1.3) | bus_dropped={}",
                boot::project_name(),
                boot::version(),
                crate::kernel::bus_dropped_events()
            );
        }
        "mem" => {
            bus.emit(Event::MemoryReportRequested);
        }
        "uptime" => {
            console::info!(
                "shell",
                "Uptime: {} ms ({} ticks)",
                system::uptime_ms(),
                timer::ticks()
            );
        }
        "led" => match parts.next() {
            Some("off") => bus.emit(Event::Led(LedAction::Set(LedColor::Off))),
            Some("on") => bus.emit(Event::Led(LedAction::Set(LedColor::White))),
            Some("red") => bus.emit(Event::Led(LedAction::Set(LedColor::Red))),
            Some("green") => bus.emit(Event::Led(LedAction::Set(LedColor::Green))),
            Some("blue") => bus.emit(Event::Led(LedAction::Set(LedColor::Blue))),
            Some("yellow") => bus.emit(Event::Led(LedAction::Set(LedColor::Yellow))),
            Some("cyan") => bus.emit(Event::Led(LedAction::Set(LedColor::Cyan))),
            Some("magenta") => bus.emit(Event::Led(LedAction::Set(LedColor::Magenta))),
            Some("white") => bus.emit(Event::Led(LedAction::Set(LedColor::White))),
            Some("toggle") => bus.emit(Event::Led(LedAction::Toggle)),
            Some("status") => bus.emit(Event::Led(LedAction::Status)),
            _ => console::warn!(
                "shell",
                "Uso: led <on|off|red|green|blue|yellow|cyan|magenta|white|toggle|status>"
            ),
        },
        "i2c" => match parts.next() {
            Some("scan") => {
                let bus_id = match parts.next() {
                    Some("0") => 0,
                    _ => 1,
                };
                bus.emit(Event::I2c(I2cCommand::Scan(bus_id)));
            }
            _ => console::warn!("shell", "Uso: i2c scan [0|1]"),
        },
        "exp" => match parts.next() {
            Some("status") => bus.emit(Event::Expander(ExpanderCommand::Status)),
            Some("lcd") => match parts.next() {
                Some("on") => bus.emit(Event::Expander(ExpanderCommand::LcdPower(true))),
                Some("off") => bus.emit(Event::Expander(ExpanderCommand::LcdPower(false))),
                _ => console::warn!("shell", "Uso: exp lcd <on|off>"),
            },
            _ => console::warn!("shell", "Uso: exp <status|lcd on|lcd off>"),
        },
        "bl" => match parts.next() {
            Some("on") => bus.emit(Event::Expander(ExpanderCommand::Backlight(true))),
            Some("off") => bus.emit(Event::Expander(ExpanderCommand::Backlight(false))),
            _ => console::warn!("shell", "Uso: bl <on|off>"),
        },
        "psram" => match parts.next() {
            Some("info") => bus.emit(Event::Psram(PsramCommand::Info)),
            Some("test") => bus.emit(Event::Psram(PsramCommand::Test)),
            _ => console::warn!("shell", "Uso: psram <info|test>"),
        },
        "reboot" => {
            console::warn!("shell", "Reiniciando ESP32-P4 por software...");
            system::reboot();
        }
        "rtc" => match parts.next() {
            None | Some("get") => bus.emit(Event::Rtc(RtcCommand::Get)),
            Some("set") => {
                let parsed = parts
                    .next()
                    .zip(parts.next())
                    .and_then(|(date, time)| parse_datetime(date, time));
                match parsed {
                    Some(dt) => bus.emit(Event::Rtc(RtcCommand::Set(dt))),
                    None => console::warn!("shell", "Uso: rtc set YYYY-MM-DD HH:MM:SS"),
                }
            }
            _ => console::warn!("shell", "Uso: rtc [get | set YYYY-MM-DD HH:MM:SS]"),
        },
        "imu" => match parts.next() {
            None | Some("read") => bus.emit(Event::Imu(ImuCommand::Read)),
            Some("live") => bus.emit(Event::Imu(ImuCommand::ToggleLive)),
            _ => console::warn!("shell", "Uso: imu [read | live]"),
        },
        "power" | "bat" => bus.emit(Event::Power(PowerCommand::Status)),
        "touch" => match parts.next() {
            Some("init") => bus.emit(Event::Touch(TouchCommand::Init)),
            None | Some("read") => bus.emit(Event::Touch(TouchCommand::Read)),
            Some("live") => bus.emit(Event::Touch(TouchCommand::ToggleLive)),
            _ => console::warn!("shell", "Uso: touch <init|read|live>"),
        },
        "disp" => match parts.next() {
            Some("init") => bus.emit(Event::Display(DisplayCommand::Init)),
            Some("bist") => bus.emit(Event::Display(DisplayCommand::InitBist)),
            Some("bars") => bus.emit(Event::Compositor(CompositorCommand::ShowBars)),
            Some("demo") => bus.emit(Event::Compositor(CompositorCommand::ShowDemo)),
            Some("vpg") => bus.emit(Event::Display(DisplayCommand::ToggleVpg)),
            Some("regs") => bus.emit(Event::Display(DisplayCommand::DumpRegs)),
            Some("rot") => match parts.next() {
                Some("0") => bus.emit(Event::Compositor(CompositorCommand::SetOrientation(
                    Orientation::Portrait0,
                ))),
                Some("90") => bus.emit(Event::Compositor(CompositorCommand::SetOrientation(
                    Orientation::Landscape90,
                ))),
                Some("180") => bus.emit(Event::Compositor(CompositorCommand::SetOrientation(
                    Orientation::Portrait180,
                ))),
                Some("270") => bus.emit(Event::Compositor(CompositorCommand::SetOrientation(
                    Orientation::Landscape270,
                ))),
                _ => console::warn!("shell", "Uso: disp rot <0|90|180|270>"),
            },
            Some("fill") => match parts.next() {
                Some("red") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0xF800))),
                Some("green") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0x07E0))),
                Some("blue") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0x001F))),
                Some("white") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0xFFFF))),
                Some("black") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0x0000))),
                Some("pizza") => bus.emit(Event::Compositor(CompositorCommand::ShowFill(0xF460))),
                _ => console::warn!(
                    "shell",
                    "Uso: disp fill red-green-blue-white-black-pizza>"
                ),
            },
            _ => console::warn!("shell", "Uso: disp <init|bist|bars|demo|rot 0, 90, 180, 270|vpg|regs|fill red-green-blue-white-black-pizza>"),
        },
        "dash" => match parts.next() {
            Some("on") => bus.emit(Event::Dashboard(DashboardCommand::On)),
            Some("off") => bus.emit(Event::Dashboard(DashboardCommand::Off)),
            None | Some("toggle") => bus.emit(Event::Dashboard(DashboardCommand::Toggle)),
            _ => console::warn!("shell", "Uso: dash [on|off|toggle]"),
        },
        "term" => match parts.next() {
            Some("on") => bus.emit(Event::Terminal(TerminalCommand::Open)),
            Some("off") => bus.emit(Event::Terminal(TerminalCommand::Close)),
            None | Some("toggle") => bus.emit(Event::Terminal(TerminalCommand::Toggle)),
            _ => console::warn!("shell", "Uso: term [on|off|toggle]"),
        },
        "smp" | "cpu" => match parts.next() {
            None | Some("status") => bus.emit(Event::Smp(SmpCommand::Status)),
            Some("ping") => bus.emit(Event::Smp(SmpCommand::Ping)),
            Some("bench") => bus.emit(Event::Smp(SmpCommand::Bench)),
            Some("bg") => {
                let millions = parts
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(100);
                bus.emit(Event::Smp(SmpCommand::Bg(millions)));
            }
            _ => console::warn!("shell", "Uso: smp [status|ping|bench|bg [1..200]]"),
        },
        "sd" => match parts.next() {
            Some("init") => bus.emit(Event::Sd(SdCommand::Init)),
            None | Some("info") => bus.emit(Event::Sd(SdCommand::Info)),
            Some("dump") => {
                let lba = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                bus.emit(Event::Sd(SdCommand::Dump(lba)));
            }
            Some("format") => match parts.next() {
                Some("confirm") => bus.emit(Event::Sd(SdCommand::Format)),
                _ => console::warn!(
                    "shell",
                    "ATENCION: esto borrara toda la microSD. Ejecuta: sd format confirm"
                ),
            },
            _ => console::warn!("shell", "Uso: sd <init|info|dump [lba]|format confirm>"),
        },
        "ls" => {
            let arg = parts.next().unwrap_or("");
            bus.emit(Event::Fs(Box::new(FsCommand::Ls(FsStr::from_str(arg)))));
        }
        "cat" => match parts.next() {
            Some(path) => bus.emit(Event::Fs(Box::new(FsCommand::Cat(FsStr::from_str(path))))),
            None => console::warn!("shell", "Uso: cat /<cfg|logs>/<archivo>"),
        },
        "write" => {
            let rest = line
                .trim_start()
                .strip_prefix("write")
                .unwrap_or("")
                .trim_start();
            match rest.split_once(char::is_whitespace) {
                Some((path, text)) => {
                    let text = text.trim_start();
                    if text.is_empty() {
                        console::warn!("shell", "Uso: write /<carpeta>/<archivo> <texto>");
                    } else {
                        bus.emit(Event::Fs(Box::new(FsCommand::Write {
                            path: FsStr::from_str(path),
                            text: FsStr::from_str(text),
                        })));
                    }
                }
                None => console::warn!("shell", "Uso: write /<carpeta>/<archivo> <texto>"),
            }
        }
        "rm" => match parts.next() {
            Some(path) => bus.emit(Event::Fs(Box::new(FsCommand::Rm(FsStr::from_str(path))))),
            None => console::warn!("shell", "Uso: rm /<carpeta>/<archivo>"),
        },
        "bin" => {
            let rest = line
                .trim_start()
                .strip_prefix("bin")
                .unwrap_or("")
                .trim_start();
            if rest.is_empty() {
                console::warn!("shell", "Uso: bin <nombre> [args...]");
            } else {
                let (target, args) = match rest.split_once(char::is_whitespace) {
                    Some((t, a)) => (t, a.trim()),
                    None => (rest, ""),
                };
                crate::kernel::runtime::exec::set_pending_args(args);
                bus.emit(Event::Fs(Box::new(FsCommand::Open {
                    kind: FsDirKind::Bin,
                    target: FsStr::from_str(target),
                })));
            }
        }
        "img" => match parts.next() {
            Some(target) => bus.emit(Event::Fs(Box::new(FsCommand::Open {
                kind: FsDirKind::Img,
                target: FsStr::from_str(target),
            }))),
            None => console::warn!("shell", "Uso: img <nombre>"),
        },
        "aud" => match parts.next() {
            Some(target) => bus.emit(Event::Fs(Box::new(FsCommand::Open {
                kind: FsDirKind::Aud,
                target: FsStr::from_str(target),
            }))),
            None => console::warn!("shell", "Uso: aud <nombre>"),
        },
        "vid" => match parts.next() {
            Some("stop") => bus.emit(Event::Video(VideoCommand::Stop)),
            Some("pause") => bus.emit(Event::Video(VideoCommand::Pause)),
            Some("resume") => bus.emit(Event::Video(VideoCommand::Resume)),
            Some("toggle") => bus.emit(Event::Video(VideoCommand::TogglePause)),
            Some("status") => bus.emit(Event::Video(VideoCommand::Status)),
            Some("seek") => match parts.next().and_then(parse_seek_arg) {
                Some((seconds, absolute)) => {
                    bus.emit(Event::Video(VideoCommand::Seek { seconds, absolute }));
                }
                None => console::warn!("shell", "Uso: vid seek <+seg|-seg|seg|min:seg>"),
            },
            Some("--loop") => match parts.next() {
                Some(target) => bus.emit(Event::Video(VideoCommand::Play(Box::new(
                    VideoPlayRequest {
                        target: FsStr::from_str(target),
                        looping: true,
                    },
                )))),
                None => console::warn!("shell", "Uso: vid <nombre> [--loop]"),
            },
            Some(target) => {
                let looping = matches!(parts.next(), Some("--loop"));
                bus.emit(Event::Video(VideoCommand::Play(Box::new(
                    VideoPlayRequest {
                        target: FsStr::from_str(target),
                        looping,
                    },
                ))));
            }
            None => console::warn!(
                "shell",
                "Uso: vid <nombre> [--loop] | vid <pause|resume|toggle|stop|seek <+/-s|s|m:s>|status>"
            ),
        },
        "arbiter" => match parts.next() {
            None | Some("status") => bus.emit(Event::Arbiter(ArbiterCommand::Status)),
            Some("lock") => bus.emit(Event::Arbiter(ArbiterCommand::LockSdWrite)),
            Some("unlock") => bus.emit(Event::Arbiter(ArbiterCommand::UnlockSdWrite)),
            _ => console::warn!("shell", "Uso: arbiter [status|lock|unlock]"),
        },
        "c6" => match parts.next() {
            Some("init") => bus.emit(Event::C6(C6Command::Init)),
            None | Some("status") => bus.emit(Event::C6(C6Command::Status)),
            Some("regs") => bus.emit(Event::C6(C6Command::Regs)),
            Some("open") => bus.emit(Event::C6(C6Command::Open)),
            Some("rx") => bus.emit(Event::C6(C6Command::Rx)),
            Some("reset") => bus.emit(Event::C6(C6Command::Reset)),
            _ => console::warn!("shell", "Uso: c6 <init|status|regs|open|rx|reset>"),
        },
        "wifi" => match parts.next() {
            Some("mac") => bus.emit(Event::Wifi(WifiCommand::Mac)),
            Some("scan") => bus.emit(Event::Wifi(WifiCommand::Scan)),
            Some("status") => bus.emit(Event::Wifi(WifiCommand::Status)),
            Some("disconnect") | Some("off") => bus.emit(Event::Wifi(WifiCommand::Disconnect)),
            Some(first) if first.starts_with("-ssid:") || first.starts_with("-pwd:") => {
                let mut ssid: Option<&str> = None;
                let mut pwd: &str = "";
                for tok in core::iter::once(first).chain(parts) {
                    if let Some(v) = tok.strip_prefix("-ssid:") {
                        ssid = Some(v);
                    } else if let Some(v) = tok.strip_prefix("-pwd:") {
                        pwd = v;
                    }
                }
                match ssid {
                    Some(s) if !s.is_empty() => bus.emit(Event::Wifi(WifiCommand::Connect(
                        Box::new(WifiConnectRequest {
                            ssid: FsStr::from_str(s),
                            pwd: FsStr::from_str(pwd),
                        }),
                    ))),
                    _ => console::warn!("shell", "Uso: wifi -ssid:<red> [-pwd:<clave>]"),
                }
            }
            _ => console::warn!(
                "shell",
                "Uso: wifi <scan|mac|status|disconnect|-ssid:<red> -pwd:<clave>>"
            ),
        },
        "net" | "ip" => match parts.next() {
            None | Some("status") => bus.emit(Event::Net(NetCommand::Status)),
            Some("dhcp") => bus.emit(Event::Net(NetCommand::Dhcp)),
            _ => console::warn!("shell", "Uso: net [status|dhcp]"),
        },
        "ping" => match parts.next().and_then(crate::net::parse_ipv4) {
            Some(ip) => bus.emit(Event::Net(NetCommand::Ping(ip))),
            None => console::warn!("shell", "Uso: ping <a.b.c.d> (ej: ping 8.8.8.8)"),
        },
        "dns" => match parts.next() {
            Some(host) if !host.is_empty() && host.len() <= 48 => {
                bus.emit(Event::Net(NetCommand::Dns(FsStr::from_str(host))));
            }
            _ => console::warn!("shell", "Uso: dns <host> (ej: dns example.com)"),
        },
        "ntp" => match parts.next() {
            None | Some("status") => bus.emit(Event::Net(NetCommand::NtpStatus)),
            Some("sync") => {
                let host = parts.next().unwrap_or("");
                if host.len() > 48 {
                    console::warn!("shell", "ntp: nombre de servidor demasiado largo (max 48)");
                } else {
                    bus.emit(Event::Net(NetCommand::NtpSync(FsStr::from_str(host))));
                }
            }
            Some("tz") => match parts.next().and_then(crate::net::parse_tz_offset_min) {
                Some(min) => bus.emit(Event::Net(NetCommand::NtpSetTz(min))),
                None => console::warn!("shell", "Uso: ntp tz <-12..+14 | H:MM> (ej: ntp tz -3)"),
            },
            Some("server") => match parts.next() {
                Some(host) if !host.is_empty() && host.len() <= 48 => {
                    bus.emit(Event::Net(NetCommand::NtpSetServer(FsStr::from_str(host))));
                }
                _ => console::warn!("shell", "Uso: ntp server <host|ip> (ej: ntp server pool.ntp.org)"),
            },
            Some("auto") => match parts.next() {
                Some("on") => bus.emit(Event::Net(NetCommand::NtpSetAuto(true))),
                Some("off") => bus.emit(Event::Net(NetCommand::NtpSetAuto(false))),
                _ => console::warn!("shell", "Uso: ntp auto <on|off>"),
            },
            _ => console::warn!(
                "shell",
                "Uso: ntp [status | sync [host|ip] | tz <-3|+2|UTC-3:30> | server <host|ip> | auto <on|off>]"
            ),
        },
        "wget" => match (parts.next(), parts.next()) {
            (Some(url), Some(dst)) => match crate::net::parse_wget_args(url, dst) {
                Ok((host, port, url_path, dst_path)) => bus.emit(Event::Net(NetCommand::Wget(
                    Box::new(WgetRequest {
                        host,
                        port,
                        url_path,
                        dst_path,
                    }),
                ))),
                Err(msg) => console::warn!("shell", "wget: {}", msg),
            },
            _ => console::warn!(
                "shell",
                "Uso: wget <http://host[:puerto]/ruta> </bin|/img|/aud|/vid|/cfg|/logs>[/archivo]"
            ),
        },
        "audio" => match parts.next() {
            Some("init") => bus.emit(Event::Audio(AudioCommand::Init)),
            None | Some("status") => bus.emit(Event::Audio(AudioCommand::Status)),
            Some("vol") => match parts.next().and_then(|s| s.parse::<u8>().ok()) {
                Some(v) => bus.emit(Event::Audio(AudioCommand::Volume(v))),
                None => console::warn!("shell", "Uso: audio vol <0..100>"),
            },
            Some("mute") => bus.emit(Event::Audio(AudioCommand::Mute(true))),
            Some("unmute") => bus.emit(Event::Audio(AudioCommand::Mute(false))),
            Some("amp") => match parts.next() {
                Some("on") => bus.emit(Event::Audio(AudioCommand::Amp(true))),
                Some("off") => bus.emit(Event::Audio(AudioCommand::Amp(false))),
                _ => console::warn!("shell", "Uso: audio amp <on|off>"),
            },
            Some("beep") => {
                let freq_hz = parts
                    .next()
                    .and_then(|s| s.parse::<u16>().ok())
                    .unwrap_or(440);
                let duration_ms = parts
                    .next()
                    .and_then(|s| s.parse::<u16>().ok())
                    .unwrap_or(250);
                bus.emit(Event::Audio(AudioCommand::Beep {
                    freq_hz,
                    duration_ms,
                }));
            }
            Some("test") => bus.emit(Event::Audio(AudioCommand::Test)),
            Some("stop") => bus.emit(Event::Audio(AudioCommand::Stop)),
            _ => console::warn!(
                "shell",
                "Uso: audio <init|status|vol 0..100|mute|unmute|amp on|off|beep [hz] [ms]|test>"
            ),
        },
        "sleep" => match parts.next().and_then(|s| s.parse::<u32>().ok()) {
            Some(ms) => {
                let ms = ms.min(30_000);
                if crate::kernel::runtime::init_rc::is_active() {
                    crate::kernel::runtime::init_rc::delay_ms(ms, system::uptime_ms());
                } else {
                    console::info!("shell", "sleep {} ms (pausa activa dentro de /cfg/init.rc)", ms);
                }
            }
            None => console::warn!("shell", "Uso: sleep <ms> (max 30000)"),
        },
        "initrc" => match parts.next() {
            None | Some("show") => {
                bus.emit(Event::Fs(Box::new(FsCommand::Cat(FsStr::from_str(
                    "/cfg/init.rc",
                )))));
            }
            Some("run") => {
                if crate::kernel::runtime::init_rc::is_active() {
                    console::warn!("init", "/cfg/init.rc ya esta en ejecucion");
                } else {
                    bus.emit(Event::Sd(SdCommand::RunInitRc));
                }
            }
            Some("stop") => {
                crate::kernel::runtime::init_rc::stop();
                console::info!("init", "Ejecucion de /cfg/init.rc detenida");
            }
            Some("clear") => {
                crate::kernel::runtime::init_rc::stop();
                bus.emit(Event::Fs(Box::new(FsCommand::Rm(FsStr::from_str(
                    "/cfg/init.rc",
                )))));
            }
            Some("set") => {
                let raw = line
                    .trim_start()
                    .strip_prefix("initrc")
                    .map(str::trim_start)
                    .and_then(|s| s.strip_prefix("set"))
                    .map(str::trim)
                    .unwrap_or("");
                if raw.is_empty() {
                    console::warn!(
                        "shell",
                        "Uso: initrc set <cmd1>; <cmd2>; ... (ej: initrc set c6 init; sleep 800; wifi -ssid:MI_RED -pwd:CLAVE)"
                    );
                } else {
                    let mut out = [0u8; crate::kernel::runtime::init_rc::MAX_SCRIPT_LEN];
                    let mut pos = 0usize;
                    for seg in raw.split(';') {
                        let s = seg.trim();
                        if s.is_empty() {
                            continue;
                        }
                        let b = s.as_bytes();
                        if pos + b.len() + 1 > out.len() {
                            break;
                        }
                        out[pos..pos + b.len()].copy_from_slice(b);
                        pos += b.len();
                        out[pos] = b'\n';
                        pos += 1;
                    }
                    if pos == 0 {
                        console::warn!("shell", "initrc set: no hay comandos validos");
                    } else {
                        crate::kernel::runtime::init_rc::set_pending_save(&out[..pos]);
                        bus.emit(Event::Sd(SdCommand::SaveInitRc { append: false }));
                    }
                }
            }
            Some("add") => {
                let raw = line
                    .trim_start()
                    .strip_prefix("initrc")
                    .map(str::trim_start)
                    .and_then(|s| s.strip_prefix("add"))
                    .map(str::trim)
                    .unwrap_or("");
                if raw.is_empty() {
                    console::warn!("shell", "Uso: initrc add <comando>");
                } else {
                    let mut out = [0u8; crate::kernel::runtime::init_rc::MAX_SCRIPT_LEN];
                    let b = raw.as_bytes();
                    let n = b.len().min(out.len() - 1);
                    out[..n].copy_from_slice(&b[..n]);
                    out[n] = b'\n';
                    crate::kernel::runtime::init_rc::set_pending_save(&out[..n + 1]);
                    bus.emit(Event::Sd(SdCommand::SaveInitRc { append: true }));
                }
            }
            _ => console::warn!(
                "shell",
                "Uso: initrc <show|run|stop|clear|set <cmd1>; <cmd2>|add <cmd>>"
            ),
        },
        _ => {
            console::warn!(
                "shell",
                "Comando desconocido: '{}' (escribi 'help')",
                cmd
            );
        }
    }
}

fn parse_datetime(date: &str, time: &str) -> Option<DateTime> {
    let mut d = date.split('-');
    let year: u16 = d.next()?.parse().ok()?;
    let month: u8 = d.next()?.parse().ok()?;
    let day: u8 = d.next()?.parse().ok()?;

    let mut t = time.split(':');
    let hour: u8 = t.next()?.parse().ok()?;
    let min: u8 = t.next()?.parse().ok()?;
    let sec: u8 = t.next()?.parse().ok()?;

    if !(2000..=2099).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 59
    {
        return None;
    }

    Some(DateTime {
        year,
        month,
        day,
        hour,
        min,
        sec,
    })
}

fn parse_seek_arg(s: &str) -> Option<(i32, bool)> {
    if let Some(rest) = s.strip_prefix('+') {
        let secs = rest.parse::<i32>().ok()?;
        return Some((secs, false));
    }
    if let Some(rest) = s.strip_prefix('-') {
        let secs = rest.parse::<i32>().ok()?;
        return Some((-secs, false));
    }
    if let Some((m, sec)) = s.split_once(':') {
        let mins = m.parse::<i32>().ok()?;
        let secs = sec.parse::<i32>().ok()?;
        if mins < 0 || !(0..60).contains(&secs) {
            return None;
        }
        return Some((mins.saturating_mul(60).saturating_add(secs), true));
    }
    let secs = s.parse::<i32>().ok()?;
    Some((secs, true))
}