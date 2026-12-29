//! Cola cooperativa de eventos (`EventBus`) y trait `Slice`.
//!
//! # Contrato de concurrencia (invariante obligatoria)
//! - **Solo Core 0, fuera de ISR:** `EventBus` (`head`, `tail`, `len` y `BUS_RING`) NO es una
//!   estructura concurrente ni `Sync`. Únicamente el loop principal de Core 0 (a través de
//!   `&mut Kernel` / `&mut EventBus`) puede invocar `emit()` y `pop()`.
//! - **ISRs y Core 1 jamás deben llamar a `emit()`:** las interrupciones y Core 1 empujan a sus
//!   atómicos o ring buffers dedicados en `crate::platform`, y `Kernel::poll_once()` los drena en
//!   Core 0 hacia `EventBus`.
//! - **Cero I/O y cero locks en `emit()`:** si la cola está llena, `emit()` solo incrementa el
//!   contador atómico `DROPPED_EVENTS` (nunca imprime por consola ni toma locks, evitando
//!   reentrancia con `console::log` / `Event::ConsoleLogUpdated`).

use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::kernel::{Event, EventMask};
use crate::platform::smp;

const MAX_QUEUE_LEN: usize = 64;

static BUS_CLAIMED: AtomicBool = AtomicBool::new(false);
static DROPPED_EVENTS: AtomicU32 = AtomicU32::new(0);
static mut BUS_RING: [MaybeUninit<Event>; MAX_QUEUE_LEN] =
    [const { MaybeUninit::uninit() }; MAX_QUEUE_LEN];

/// Total de eventos descartados por cola `EventBus` llena desde el arranque.
pub fn dropped_events() -> u32 {
    DROPPED_EVENTS.load(Ordering::Relaxed)
}

pub trait Slice {
    fn name(&self) -> &'static str;
    fn interests(&self) -> EventMask {
        EventMask::ALL
    }
    fn on_event(&mut self, event: &Event, bus: &mut EventBus);
}

/// Bus de eventos FIFO de 64 slots, **exclusivo de Core 0 y fuera de ISR**.
pub struct EventBus {
    head: usize,
    tail: usize,
    len: usize,
}

impl EventBus {
    pub(super) fn new() -> Self {
        assert!(
            !BUS_CLAIMED.swap(true, Ordering::AcqRel),
            "EventBus solo puede instanciarse una vez"
        );
        Self {
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    /// Encola un evento en el ring buffer de Core 0 (solo Core 0, fuera de ISR).
    ///
    /// Si la cola está llena descarta el evento e incrementa `DROPPED_EVENTS` de forma
    /// lock-free sin imprimir ni disparar callbacks reentrantes; `Kernel::poll_once()`
    /// reporta el acumulado una vez drenada la cola.
    pub fn emit(&mut self, event: Event) {
        debug_assert_eq!(
            smp::hart_id(),
            0,
            "EventBus::emit() solo puede llamarse desde Core 0 fuera de ISR"
        );
        if self.len >= MAX_QUEUE_LEN {
            DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        unsafe {
            let ring = &raw mut BUS_RING;
            (*ring)[self.tail].write(event);
        }
        self.tail = (self.tail + 1) % MAX_QUEUE_LEN;
        self.len += 1;
    }

    pub(super) fn pop(&mut self) -> Option<Event> {
        if self.len == 0 {
            return None;
        }
        let ev = unsafe {
            let ring = &raw mut BUS_RING;
            (*ring)[self.head].assume_init_read()
        };
        self.head = (self.head + 1) % MAX_QUEUE_LEN;
        self.len -= 1;
        Some(ev)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}
