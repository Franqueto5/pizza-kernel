//! Syscalls ABI de raíz (PizzaApi), Input, Telemetry v2, Audio, SMP (Core 1) y Devices/Pins.

use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::kernel::{
    AudioCommand, DateTime, Event, ExpanderCommand, LedAction, LedColor, RtcCommand,
    runtime::{self, AudioPcmOp, InputEvent, TelemetrySnapshot},
};
use crate::platform::{
    app_guard, console,
    psram::app_arena,
    smp::{self, Core1Job},
    system,
};

use super::guard::*;
use super::registry::{DEVICES, EXTRA_IFACES, MAX_DEVICES, PIN_OWNERS, reset_physical_pin};
use super::types::*;
use super::vdso;
// ---------------------------------------------------------------------------
// Implementaciones `extern "C"` de la vtable raíz y sub-interfaces
// ---------------------------------------------------------------------------

pub(crate) extern "C" fn abi_query_interface(iface_id: u32, min_version: u32) -> *const c_void {
    app_guard::enter_kernel_abi(|| {
        let builtin = vdso::query_builtin_interface(iface_id, min_version);
        if !builtin.is_null() {
            return builtin;
        }
        critical_section::with(|cs| {
            let list = EXTRA_IFACES.borrow_ref(cs);
            for slot in list.iter() {
                if slot.id == iface_id && slot.version >= min_version && slot.ptr_addr != 0 {
                    return slot.ptr_addr as *const c_void;
                }
            }
            core::ptr::null()
        })
    })
    .unwrap_or(core::ptr::null())
}

pub(crate) extern "C" fn abi_log_write(
    level: u32,
    tag_ptr: *const u8,
    tag_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    abi_unit(|| {
        let tag_len = tag_len.min(32);
        let msg_len = msg_len.min(512);
        let tag = unsafe { slice_from_c(tag_ptr, tag_len) }
            .and_then(|b| core::str::from_utf8(b).ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("app");
        let Some(msg) =
            unsafe { slice_from_c(msg_ptr, msg_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return;
        };
        let lvl = match level {
            LOG_WARN => console::Level::Warn,
            LOG_ERROR => console::Level::Error,
            _ => console::Level::Info,
        };
        console::log(lvl, tag, format_args!("{}", msg));
    });
}

pub(crate) extern "C" fn abi_uptime_ms() -> u64 {
    system::uptime_ms()
}

pub(crate) extern "C" fn abi_uptime_us() -> u64 {
    system::uptime_us()
}

pub(crate) extern "C" fn abi_yield_kernel() {
    abi_unit(|| {
        app_checkpoint();
        let _ = with_kernel(|k| {
            k.poll_once();
        });
    });
}

pub(crate) extern "C" fn abi_sleep_ms(ms: u32) {
    abi_unit(|| {
        let start = system::uptime_ms();
        let target = u64::from(ms);
        loop {
            app_checkpoint();
            if system::uptime_ms().saturating_sub(start) >= target {
                break;
            }
            let processed = with_kernel(|k| k.poll_once()).unwrap_or(false);
            if !processed {
                core::hint::spin_loop();
            }
        }
    });
}

pub(crate) extern "C" fn abi_alloc(size: usize, align: usize) -> *mut u8 {
    app_arena::alloc(size, align)
}

pub(crate) extern "C" fn abi_arena_used() -> usize {
    app_arena::used()
}

pub(crate) extern "C" fn abi_arena_free() -> usize {
    app_arena::free()
}

pub(crate) extern "C" fn abi_led_set(color_code: u32) -> i32 {
    abi_i32(|| {
        let color = match color_code {
            0 => LedColor::Off,
            1 => LedColor::Red,
            2 => LedColor::Green,
            3 => LedColor::Blue,
            4 => LedColor::Yellow,
            5 => LedColor::Cyan,
            6 => LedColor::Magenta,
            7 => LedColor::White,
            _ => return PIZZA_ERR_INVALID,
        };
        emit_and_dispatch(Event::Led(LedAction::Set(color)))
    })
}

pub(crate) extern "C" fn abi_backlight_set(on: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Expander(ExpanderCommand::Backlight(on != 0))))
}


// --- Input ---

pub(crate) extern "C" fn abi_input_poll(out_ev: *mut InputEvent) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        let Some(dst) = (unsafe { typed_mut_from_c(out_ev) }) else {
            return PIZZA_ERR_INVALID;
        };
        let _ = with_kernel(|k| {
            k.poll_once();
        });
        match runtime::input::pop() {
            Some(ev) => {
                *dst = ev;
                1
            }
            None => 0,
        }
    })
}

pub(crate) extern "C" fn abi_input_clear() {
    abi_unit(|| runtime::input::clear());
}

pub(crate) extern "C" fn abi_input_pending() -> u32 {
    runtime::input::pending() as u32
}


// --- Telemetry ---

pub(crate) extern "C" fn abi_telemetry_snapshot(out_snap: *mut TelemetrySnapshot) -> i32 {
    abi_i32(|| {
        let Some(dst) = (unsafe { typed_mut_from_c(out_snap) }) else {
            return PIZZA_ERR_INVALID;
        };
        *dst = runtime::telemetry::snapshot();
        PIZZA_OK
    })
}

pub(crate) extern "C" fn abi_telemetry_rtc_set(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    min: u8,
    sec: u8,
) -> i32 {
    abi_i32(|| {
        if !(2000..=2099).contains(&year)
            || !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || min > 59
            || sec > 59
        {
            return PIZZA_ERR_INVALID;
        }
        let max_day = match month {
            4 | 6 | 9 | 11 => 30,
            2 => {
                let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
                if leap { 29 } else { 28 }
            }
            _ => 31,
        };
        if day > max_day {
            return PIZZA_ERR_INVALID;
        }
        emit_and_dispatch(Event::Rtc(RtcCommand::Set(DateTime {
            year,
            month,
            day,
            hour,
            min,
            sec,
        })))
    })
}

// --- Audio ---

pub(crate) extern "C" fn abi_audio_init() -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Init)))
}

pub(crate) extern "C" fn abi_audio_set_volume(pct: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Volume(pct.min(100)))))
}

pub(crate) extern "C" fn abi_audio_set_mute(muted: u8) -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Mute(muted != 0))))
}

pub(crate) extern "C" fn abi_audio_beep(freq_hz: u16, duration_ms: u16) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        let rc = emit_and_dispatch(Event::Audio(AudioCommand::Beep {
            freq_hz,
            duration_ms,
        }));
        app_checkpoint();
        rc
    })
}

pub(crate) extern "C" fn abi_audio_stop() -> i32 {
    abi_i32(|| emit_and_dispatch(Event::Audio(AudioCommand::Stop)))
}

fn dispatch_audio_pcm_op(op: AudioPcmOp) -> i32 {
    runtime::audio_pcm::set_req(op);
    let rc = emit_and_dispatch(Event::Audio(AudioCommand::AppPcmSync));
    if rc != PIZZA_OK {
        let _ = runtime::audio_pcm::take_req();
        return rc;
    }
    runtime::audio_pcm::take_result()
}

pub(crate) extern "C" fn abi_audio_pcm_open(sample_rate_hz: u32, channels: u8, bits: u8) -> i32 {
    abi_i32(|| {
        dispatch_audio_pcm_op(AudioPcmOp::Open {
            sample_rate: sample_rate_hz,
            channels,
            bits,
        })
    })
}

pub(crate) extern "C" fn abi_audio_pcm_write(data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        app_checkpoint();
        if data_len > 0 && !validate_app_range(data_ptr as usize, data_len, 1, false) {
            return PIZZA_ERR_INVALID;
        }
        dispatch_audio_pcm_op(AudioPcmOp::Write {
            data_ptr: data_ptr as usize,
            data_len,
        })
    })
}

pub(crate) extern "C" fn abi_audio_pcm_queued() -> i32 {
    abi_i32(|| dispatch_audio_pcm_op(AudioPcmOp::Queued))
}

pub(crate) extern "C" fn abi_audio_pcm_close() -> i32 {
    abi_i32(|| dispatch_audio_pcm_op(AudioPcmOp::Close))
}

// --- SMP (Core 1) ---

pub(super) fn log_pending_core1_fault(ctx: &str) {
    if let Some((f, was_preempt, is_stack_guard)) = app_guard::take_core1_fault_info() {
        let cause = f.mcause & 0xFFF;
        if was_preempt {
            console::warn!(
                "smp",
                "Core 1 U-mode abortado por preempción HW PMP-NX ({}) | PC=0x{:08X} SP=0x{:08X}",
                ctx,
                f.mepc,
                f.sp,
            );
        } else if is_stack_guard {
            console::error!(
                "smp",
                "FAULT STACK OVERFLOW CORE 1 (PMP/Watchpoint, mcause={}) en {} — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X}",
                cause,
                ctx,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
            );
        } else {
            console::error!(
                "smp",
                "FAULT U-MODE CORE 1 ({}, mcause={}) en {} — recuperado sin reiniciar | mepc=0x{:08X} mtval=0x{:08X} sp=0x{:08X} ra=0x{:08X}",
                app_guard::exception_name(f.mcause),
                cause,
                ctx,
                f.mepc,
                f.mtval,
                f.sp,
                f.ra,
            );
        }
    }
}

fn c_core1_trampoline(args: [usize; 4]) -> u32 {
    let func_addr = args[0];
    if func_addr == 0 {
        return 0;
    }
    unsafe {
        app_guard::run_core1_user_fn(
            func_addr,
            args[1],
            args[2],
            args[3],
            vdso::exit_trampoline_addr(),
        )
    }
}

pub(crate) extern "C" fn abi_smp_hart_id() -> u32 {
    smp::hart_id()
}

pub(crate) extern "C" fn abi_smp_submit(func: PizzaCore1Fn, a0: usize, a1: usize, a2: usize) -> i32 {
    abi_i32(|| {
        let addr = func as usize;
        let m = current_app_mem_map();
        // Validar que `func` pertenezca al rango ejecutable (`PF_X`) del binario cargado y esté alineado
        if !m.active || (addr & 1) != 0 || addr < m.exec_min || addr >= m.exec_max {
            return PIZZA_ERR_INVALID;
        }
        match smp::submit_fn(Core1Job::Custom, c_core1_trampoline, [addr, a0, a1, a2], false) {
            Some(seq) => {
                APP_LAST_CORE1_SEQ.store(seq, Ordering::Release);
                seq as i32
            }
            None => PIZZA_ERR_BUSY,
        }
    })
}

pub(crate) extern "C" fn abi_smp_wait(seq: u32, timeout_ms: u32, out_val: *mut u32) -> i32 {
    abi_i32(|| {
        let out_slot = match unsafe { opt_typed_mut_from_c(out_val) } {
            Ok(s) => s,
            Err(()) => return PIZZA_ERR_INVALID,
        };
        let start = system::uptime_ms();
        let limit = u64::from(timeout_ms);
        loop {
            app_checkpoint();
            let elapsed = system::uptime_ms().saturating_sub(start);
            let rem = limit.saturating_sub(elapsed);
            let slice_ms = rem.min(20);
            if let Some(val) = smp::wait_seq(seq, slice_ms) {
                log_pending_core1_fault("IFACE_SMP");
                if let Some(dst) = out_slot {
                    *dst = val;
                }
                return PIZZA_OK;
            }
            if elapsed >= limit {
                return PIZZA_ERR_NOT_READY;
            }
        }
    })
}

// --- Devices & Pins ---

pub(crate) extern "C" fn abi_dev_open(name_ptr: *const u8, name_len: usize) -> i32 {
    abi_i32(|| {
        let Some(name) =
            unsafe { slice_from_c(name_ptr, name_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let found = critical_section::with(|cs| {
            let mut list = DEVICES.borrow_ref_mut(cs);
            for (idx, slot) in list.iter_mut().enumerate() {
                if let Some(ops) = slot.ops {
                    if slot.name.eq_ignore_ascii_case(name) {
                        if slot.opened {
                            return Err(PIZZA_ERR_BUSY);
                        }
                        slot.opened = true;
                        return Ok((idx as i32, ops.open));
                    }
                }
            }
            Err(PIZZA_ERR_NOT_FOUND)
        });
        match found {
            Ok((handle, open_fn)) => {
                let rc = open_fn();
                if rc < 0 {
                    critical_section::with(|cs| {
                        DEVICES.borrow_ref_mut(cs)[handle as usize].opened = false;
                    });
                    rc
                } else {
                    handle
                }
            }
            Err(e) => e,
        }
    })
}

pub(crate) extern "C" fn abi_dev_close(handle: i32) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let close_fn = critical_section::with(|cs| {
            let mut list = DEVICES.borrow_ref_mut(cs);
            let slot = &mut list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.opened = false;
            slot.ops.map(|o| o.close)
        });
        match close_fn {
            Some(f) => f(),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_ioctl(handle: i32, cmd: u32, arg_ptr: *mut u8, arg_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(arg) = (unsafe { slice_mut_from_c(arg_ptr, arg_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let ioctl_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.ioctl)
        });
        match ioctl_fn {
            Some(f) => f(cmd, arg),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_read(handle: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(out) = (unsafe { slice_mut_from_c(out_ptr, out_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let read_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.read)
        });
        match read_fn {
            Some(f) => f(out),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_dev_write(handle: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        if handle < 0 || (handle as usize) >= MAX_DEVICES {
            return PIZZA_ERR_INVALID;
        }
        let Some(data) = (unsafe { slice_from_c(data_ptr, data_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        let write_fn = critical_section::with(|cs| {
            let list = DEVICES.borrow_ref(cs);
            let slot = &list[handle as usize];
            if !slot.opened {
                return None;
            }
            slot.ops.map(|o| o.write)
        });
        match write_fn {
            Some(f) => f(data),
            None => PIZZA_ERR_INVALID,
        }
    })
}

pub(crate) extern "C" fn abi_pin_status(gpio: u32) -> i32 {
    let g = gpio as usize;
    if g >= MAX_GPIOS {
        return PIZZA_ERR_INVALID;
    }
    critical_section::with(|cs| i32::from(PIN_OWNERS.borrow_ref(cs)[g]))
}

pub(crate) extern "C" fn abi_pin_claim(gpio: u32) -> i32 {
    abi_i32(|| {
        let g = gpio as usize;
        if g >= MAX_GPIOS {
            return PIZZA_ERR_INVALID;
        }
        critical_section::with(|cs| {
            let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
            match pins[g] {
                PIN_FREE => {
                    pins[g] = PIN_OWNER_APP;
                    PIZZA_OK
                }
                PIN_OWNER_KERNEL => PIZZA_ERR_NO_PERM,
                _ => PIZZA_ERR_BUSY,
            }
        })
    })
}

pub(crate) extern "C" fn abi_pin_release(gpio: u32) -> i32 {
    abi_i32(|| {
        let g = gpio as usize;
        if g >= MAX_GPIOS {
            return PIZZA_ERR_INVALID;
        }
        let released = critical_section::with(|cs| {
            let mut pins = PIN_OWNERS.borrow_ref_mut(cs);
            if pins[g] == PIN_OWNER_APP {
                pins[g] = PIN_FREE;
                true
            } else {
                false
            }
        });
        if released {
            reset_physical_pin(g);
            PIZZA_OK
        } else {
            PIZZA_ERR_NO_PERM
        }
    })
}

