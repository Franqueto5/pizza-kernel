use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};

use embedded_alloc::LlffHeap as Heap;

use crate::kernel::{Event, EventBus, Slice};
use crate::platform::console;

pub const HEAP_SIZE: usize = 64 * 1024;

#[repr(C, align(16))]
struct HeapArena([MaybeUninit<u8>; HEAP_SIZE]);

#[global_allocator]
static HEAP: Heap = Heap::empty();

static INITIALIZED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct MemoryStats {
    pub total: usize,
    pub used: usize,
    pub free: usize,
}

pub fn init() {
    if INITIALIZED.swap(true, Ordering::AcqRel) {
        return;
    }

    static mut ARENA: HeapArena = HeapArena([MaybeUninit::uninit(); HEAP_SIZE]);

    unsafe {
        let start = (&raw mut ARENA) as usize;
        HEAP.init(start, HEAP_SIZE);
    }
}

pub fn stats() -> MemoryStats {
    let used = HEAP.used();
    let free = HEAP.free();

    MemoryStats {
        total: used + free,
        used,
        free,
    }
}

pub struct MemoryMonitor;

impl Slice for MemoryMonitor {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn on_event(&mut self, event: &Event, _bus: &mut EventBus) {
        match event {
            Event::BootComplete | Event::MemoryReportRequested => {
                let s = stats();
                console::info!(
                    "memory",
                    "Heap: {} B usados / {} B libres (total: {} B)",
                    s.used,
                    s.free,
                    s.total
                );
            }
            _ => {}
        }
    }
}
