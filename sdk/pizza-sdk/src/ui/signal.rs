//! Cola reactiva de señales sin heap y temporizador periódico sin deriva (espejo de `sdk/ui/pizza_signal.h`).

pub const SIGNAL_CAP: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalKind {
    None,
    // Botones
    ButtonDown,
    ButtonClick,
    ButtonLong,
    ButtonToggle,
    // Listas táctiles
    ListSelect,
    ListActivate,
    ListScroll,
    // Capas y tema
    LayerOpen,
    LayerClose,
    ThemeChanged,
    // Señales externas / sistema
    TimerTick,
    Telemetry,
    NetEvent,
    SerialEvent,
    Alert,
    // Controles continuos y selectores
    ValueChanged,
    ValueCommit,
    SwitchChanged,
    TabChanged,
    // Entrada de texto y teclado táctil
    InputFocus,
    KbdKey,
    KbdSubmit,
    KbdCancel,
    // Diálogos y notificaciones
    DialogResult,
    // Extensión libre de aplicación
    User(u16),
}

#[derive(Clone, Copy, Debug)]
pub struct Signal {
    pub kind: SignalKind,
    pub flags: u16,
    pub source_id: i32,
    pub i0: i32,
    pub i1: i32,
    pub text: &'static str,
}

impl Signal {
    pub const EMPTY: Self = Self {
        kind: SignalKind::None,
        flags: 0,
        source_id: 0,
        i0: 0,
        i1: 0,
        text: "",
    };

    #[inline]
    pub const fn new(kind: SignalKind, source_id: i32, i0: i32, i1: i32) -> Self {
        Self {
            kind,
            flags: 0,
            source_id,
            i0,
            i1,
            text: "",
        }
    }

    #[inline]
    pub const fn with_text(
        kind: SignalKind,
        source_id: i32,
        i0: i32,
        i1: i32,
        text: &'static str,
    ) -> Self {
        Self {
            kind,
            flags: 0,
            source_id,
            i0,
            i1,
            text,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SignalQueue {
    slots: [Signal; SIGNAL_CAP],
    head: usize,
    tail: usize,
    count: usize,
    pub dropped: u32,
}

impl SignalQueue {
    pub const fn new() -> Self {
        Self {
            slots: [Signal::EMPTY; SIGNAL_CAP],
            head: 0,
            tail: 0,
            count: 0,
            dropped: 0,
        }
    }

    #[inline]
    pub const fn pending(&self) -> usize {
        self.count
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn emit(&mut self, sig: Signal) -> bool {
        if sig.kind == SignalKind::None {
            return false;
        }
        if self.count >= SIGNAL_CAP {
            self.dropped = self.dropped.wrapping_add(1);
            return false;
        }
        self.slots[self.tail] = sig;
        self.tail = (self.tail + 1) % SIGNAL_CAP;
        self.count += 1;
        true
    }

    pub fn emit_values(&mut self, kind: SignalKind, source_id: i32, i0: i32, i1: i32) -> bool {
        self.emit(Signal::new(kind, source_id, i0, i1))
    }

    pub fn emit_alert(&mut self, source_id: i32, role_code: i32, msg: &'static str) -> bool {
        self.emit(Signal::with_text(SignalKind::Alert, source_id, role_code, 0, msg))
    }

    pub fn pop(&mut self) -> Option<Signal> {
        if self.count == 0 {
            return None;
        }
        let s = self.slots[self.head];
        self.head = (self.head + 1) % SIGNAL_CAP;
        self.count -= 1;
        Some(s)
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.count = 0;
    }
}

/// Temporizador periódico sin deriva, seguro ante wraparound de 32 bits (espejo de `PizzaUiTimer`).
#[derive(Clone, Copy, Debug)]
pub struct Timer {
    pub period_ms: u32,
    pub last_ms: u32,
    pub enabled: bool,
    started: bool,
}

impl Timer {
    pub const fn new(period_ms: u32, enabled: bool) -> Self {
        Self {
            period_ms: if period_ms > 0 { period_ms } else { 1 },
            last_ms: 0,
            enabled,
            started: false,
        }
    }

    pub fn reset(&mut self, now_ms: u32) {
        self.last_ms = now_ms;
        self.started = true;
    }

    /// Retorna `true` cuando transcurrió al menos `period_ms` desde el último disparo.
    pub fn tick(&mut self, now_ms: u32) -> bool {
        if !self.enabled {
            return false;
        }
        if !self.started {
            self.last_ms = now_ms;
            self.started = true;
            return false;
        }
        if now_ms.wrapping_sub(self.last_ms) >= self.period_ms {
            self.last_ms = now_ms;
            true
        } else {
            false
        }
    }
}
