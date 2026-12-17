use core::hint::black_box;
use core::sync::atomic::{AtomicUsize, Ordering, compiler_fence};

use esp_hal::{
    peripherals::PSRAM,
    psram::{Psram, PsramConfig},
};

use crate::kernel::{Event, EventBus, PsramCommand, Slice};
use crate::platform::{console, system};

static PSRAM_BASE: AtomicUsize = AtomicUsize::new(0);
static PSRAM_SIZE: AtomicUsize = AtomicUsize::new(0);

pub unsafe fn slice_at(offset: usize, len: usize) -> Option<&'static mut [u8]> {
    let base = PSRAM_BASE.load(Ordering::Acquire);
    let size = PSRAM_SIZE.load(Ordering::Acquire);
    if base == 0 || offset % 64 != 0 || offset.checked_add(len)? > size {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut((base + offset) as *mut u8, len) })
}

pub struct PsramManager {
    _psram: Psram,
    base: *mut u8,
    size: usize,
}

impl PsramManager {
        pub fn new(peri: PSRAM<'static>) -> Self {
        let psram = Psram::new(peri, PsramConfig::default());
        let (base, size) = psram.raw_parts();
        PSRAM_BASE.store(base as usize, Ordering::Release);
        PSRAM_SIZE.store(size, Ordering::Release);
        Self {
            _psram: psram,
            base,
            size,
        }
    }

    fn report(&self) {
        let l2_conf = unsafe { (0x3FF1_0278 as *const u32).read_volatile() };
        let sp_probe = 0u32;
        console::info!(
            "psram",
            "L2_CACHE_CACHESIZE_CONF = 0x{:04X} | SP aprox = 0x{:08X}",
            l2_conf,
            (&raw const sp_probe) as usize
        );
    }

    fn run_test(&mut self) {
        if self.base.is_null() || self.size == 0 {
            console::error!("psram", "PSRAM no inicializada (size = 0)");
            return;
        }

        let total_words = self.size / 4;
        let words =
            unsafe { core::slice::from_raw_parts_mut(self.base as *mut u32, total_words) };

        // 1) Barrido por todas las páginas MMU de 64 KiB a lo largo de los 32 MiB
        const PAGE_WORDS: usize = (64 * 1024) / 4;
        let mut page_errors: u32 = 0;

        let mut idx = 0;
        while idx < total_words {
            words[idx] = 0xA55A_0000u32 ^ (idx as u32);
            idx += PAGE_WORDS;
        }

        idx = 0;
        while idx < total_words {
            let expected = 0xA55A_0000u32 ^ (idx as u32);
            if words[idx] != expected {
                page_errors += 1;
            }
            idx += PAGE_WORDS;
        }

        const FB_BYTES: usize = 1280 * 800 * 2;
        const FB_WORDS: usize = FB_BYTES / 4;

        if total_words < FB_WORDS {
            console::warn!("psram", "PSRAM menor a 2 MB, omitiendo prueba de framebuffer");
            return;
        }

        let t0 = system::uptime_ms();
        compiler_fence(Ordering::SeqCst);
        for (i, slot) in words[..FB_WORDS].iter_mut().enumerate() {
            *slot = black_box((i as u32).wrapping_mul(0x0101_0101));
        }
        compiler_fence(Ordering::SeqCst);
        let t_write = system::uptime_ms().saturating_sub(t0);

        let t1 = system::uptime_ms();
        compiler_fence(Ordering::SeqCst);
        let mut fb_errors: u32 = 0;
        for (i, &val) in words[..FB_WORDS].iter().enumerate() {
            if black_box(val) != (i as u32).wrapping_mul(0x0101_0101) {
                fb_errors += 1;
            }
        }
        compiler_fence(Ordering::SeqCst);
        let t_read = system::uptime_ms().saturating_sub(t1);

        console::info!(
            "psram",
            "Test MMU (64 KiB/pag): {} err | Framebuffer 1280x800 (2 MB): write={} ms, read={} ms, err={}",
            page_errors,
            t_write,
            t_read,
            fb_errors
        );
    }
}

impl Slice for PsramManager {
    fn name(&self) -> &'static str {
        "psram"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete => self.report(),
            &Event::Psram(cmd) => match cmd {
                PsramCommand::Info => self.report(),
                PsramCommand::Test => self.run_test(),
            },
            _ => {}
        }
    }
}