//! Tracker multitouch puro (`no_std`, 0 heap, 0 floats) para controladores capacitivos
//! sin ID hardware persistente (Silead GSL3670 / `gsl3670_fw.bin`, Fase 39).
//!
//! Dos etapas limpias y verificables en host:
//! 1. [`TouchTracker`]: asocia puntos crudos `(x, y)` entre frames consecutivos (~60 Hz)
//!    mediante predicción lineal amortiguada ($\hat{p}_t = p_{t-1} + 0.75 v_{t-1}$),
//!    asignación global óptima de costo mínimo (exacta para $\le 5$ dedos) y compuerta
//!    de salto máximo (`TRACKER_MAX_STEP_PX`) que impide mezclar dedos distantes.
//! 2. [`TouchDiffer`]: transforma frames con IDs persistentes en eventos individuales
//!    `Down` / `Move` / `Up` por dedo (emitiendo `Up` antes de `Down` y aplicando
//!    deadband de ruido quieto `MOVE_DEADBAND_PX`).

#![allow(dead_code)]

/// Cantidad máxima de dedos rastreados simultáneamente (cabe en 24 B del RX FIFO I2C0 de 32 B).
pub const MAX_TOUCH_POINTS: usize = 5;

/// Salto máximo permitido entre frames consecutivos (~16.7 ms @ 60 Hz) respecto a la
/// posición predicha por velocidad (en píxeles físicos 800×1280).
/// 180 px/frame ≈ 10 800 px/s: admite gestos muy rápidos pero bloquea cualquier confusión
/// entre controles separados (ej. stick izquierdo vs. botón FIRE derecho).
pub const TRACKER_MAX_STEP_PX: i32 = 180;

/// Tolerancia máxima respecto a la última posición real (cubre frenadas o arranques rápidos).
const TRACKER_MAX_CURR_PX: i32 = 220;

const TRACKER_MAX_STEP_SQ: i64 = (TRACKER_MAX_STEP_PX as i64) * (TRACKER_MAX_STEP_PX as i64);
const TRACKER_MAX_CURR_SQ: i64 = (TRACKER_MAX_CURR_PX as i64) * (TRACKER_MAX_CURR_PX as i64);

/// Velocidad máxima retenida por eje (px/frame) para evitar extrapolaciones desbocadas.
const TRACKER_MAX_VEL_PX: i32 = 120;

/// Deadband de movimiento (px lógicos) para suprimir jitter capacitivo (±1 px) con el dedo quieto.
pub const MOVE_DEADBAND_PX: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackedPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

impl TrackedPoint {
    pub const ZERO: Self = Self { id: 0, x: 0, y: 0 };
}

#[derive(Clone, Copy, Debug)]
struct TrackSlot {
    active: bool,
    id: u8,
    x: i32,
    y: i32,
    vx: i32,
    vy: i32,
}

impl TrackSlot {
    const EMPTY: Self = Self {
        active: false,
        id: 0,
        x: 0,
        y: 0,
        vx: 0,
        vy: 0,
    };
}

/// Rastreador de identidad multitouch por slots persistentes (estilo Linux `input_mt_assign_slots`).
pub struct TouchTracker {
    slots: [TrackSlot; MAX_TOUCH_POINTS],
    next_id: u8,
}

impl TouchTracker {
    pub const fn new() -> Self {
        Self {
            slots: [TrackSlot::EMPTY; MAX_TOUCH_POINTS],
            next_id: 1,
        }
    }

    /// Libera todos los dedos activos conservando `next_id` monotónico para que el siguiente
    /// toque nunca reutilice de inmediato el ID recién soltado.
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.active = false;
        }
    }

    fn alloc_id(&mut self) -> u8 {
        for _ in 0..255 {
            let cand = self.next_id;
            self.next_id = if cand == u8::MAX { 1 } else { cand + 1 };
            let used = self.slots.iter().any(|s| s.active && s.id == cand);
            if !used {
                return cand;
            }
        }
        1
    }

    /// Procesa los puntos crudos `(x, y)` del frame actual y devuelve `(points, count)` con
    /// IDs persistentes en `1..=255`.
    pub fn update(&mut self, raw: &[(u16, u16)]) -> ([TrackedPoint; MAX_TOUCH_POINTS], u8) {
        let mut out = [TrackedPoint::ZERO; MAX_TOUCH_POINTS];
        let raw_n = raw.len().min(MAX_TOUCH_POINTS);
        if raw_n == 0 {
            self.reset();
            return (out, 0);
        }

        // Recolectar índices de slots activos del frame anterior
        let mut active_slots = [0usize; MAX_TOUCH_POINTS];
        let mut prev_n = 0usize;
        for (idx, s) in self.slots.iter().enumerate() {
            if s.active {
                active_slots[prev_n] = idx;
                prev_n += 1;
            }
        }

        // Construir matriz de costos `cost[p][r]` = d_pred^2 o i64::MAX si supera el gate
        let mut cost = [[i64::MAX; MAX_TOUCH_POINTS]; MAX_TOUCH_POINTS];
        for p in 0..prev_n {
            let s = self.slots[active_slots[p]];
            let pred_x = s.x + ((s.vx * 3) / 4);
            let pred_y = s.y + ((s.vy * 3) / 4);
            for (r, &(rx_u16, ry_u16)) in raw.iter().take(raw_n).enumerate() {
                let rx = i32::from(rx_u16);
                let ry = i32::from(ry_u16);

                let dpx = i64::from(rx - pred_x);
                let dpy = i64::from(ry - pred_y);
                let d_pred_sq = dpx * dpx + dpy * dpy;

                let dcx = i64::from(rx - s.x);
                let dcy = i64::from(ry - s.y);
                let d_curr_sq = dcx * dcx + dcy * dcy;

                if d_pred_sq <= TRACKER_MAX_STEP_SQ && d_curr_sq <= TRACKER_MAX_CURR_SQ {
                    cost[p][r] = d_pred_sq;
                }
            }
        }

        // Búsqueda exacta de la asignación global óptima (maximiza #matches, minimiza suma d^2)
        let mut best_matches = 0usize;
        let mut best_cost = i64::MAX;
        let mut best_assign = [usize::MAX; MAX_TOUCH_POINTS];
        let mut cur_assign = [usize::MAX; MAX_TOUCH_POINTS];

        if prev_n > 0 {
            search_optimal(
                0,
                prev_n,
                raw_n,
                &cost,
                0u8,
                0,
                0,
                &mut cur_assign,
                &mut best_matches,
                &mut best_cost,
                &mut best_assign,
            );
        }

        let mut raw_matched = [false; MAX_TOUCH_POINTS];
        let mut out_n = 0usize;

        // 1. Actualizar slots emparejados y liberar los que desaparecieron
        for p in 0..prev_n {
            let slot_idx = active_slots[p];
            let r = best_assign[p];
            if r < raw_n {
                raw_matched[r] = true;
                let (rx_u16, ry_u16) = raw[r];
                let rx = i32::from(rx_u16);
                let ry = i32::from(ry_u16);
                let s = &mut self.slots[slot_idx];
                s.vx = (rx - s.x).clamp(-TRACKER_MAX_VEL_PX, TRACKER_MAX_VEL_PX);
                s.vy = (ry - s.y).clamp(-TRACKER_MAX_VEL_PX, TRACKER_MAX_VEL_PX);
                s.x = rx;
                s.y = ry;
                out[out_n] = TrackedPoint {
                    id: s.id,
                    x: rx_u16,
                    y: ry_u16,
                };
                out_n += 1;
            } else {
                self.slots[slot_idx].active = false;
            }
        }

        // 2. Abrir nuevos slots para puntos crudos no emparejados
        for r in 0..raw_n {
            if raw_matched[r] || out_n >= MAX_TOUCH_POINTS {
                continue;
            }
            if let Some(free_idx) = self.slots.iter().position(|s| !s.active) {
                let id = self.alloc_id();
                let (rx_u16, ry_u16) = raw[r];
                self.slots[free_idx] = TrackSlot {
                    active: true,
                    id,
                    x: i32::from(rx_u16),
                    y: i32::from(ry_u16),
                    vx: 0,
                    vy: 0,
                };
                out[out_n] = TrackedPoint {
                    id,
                    x: rx_u16,
                    y: ry_u16,
                };
                out_n += 1;
            }
        }

        (out, out_n as u8)
    }
}

#[allow(clippy::too_many_arguments)]
fn search_optimal(
    p: usize,
    prev_n: usize,
    raw_n: usize,
    cost: &[[i64; MAX_TOUCH_POINTS]; MAX_TOUCH_POINTS],
    used_mask: u8,
    matched: usize,
    acc_cost: i64,
    cur_assign: &mut [usize; MAX_TOUCH_POINTS],
    best_matches: &mut usize,
    best_cost: &mut i64,
    best_assign: &mut [usize; MAX_TOUCH_POINTS],
) {
    if p == prev_n {
        if matched > *best_matches || (matched == *best_matches && acc_cost < *best_cost) {
            *best_matches = matched;
            *best_cost = acc_cost;
            *best_assign = *cur_assign;
        }
        return;
    }

    // Poda por cota superior de emparejamientos restantes
    let remaining_slots = prev_n - p;
    let remaining_raw = raw_n.saturating_sub(used_mask.count_ones() as usize);
    let max_possible = matched + remaining_slots.min(remaining_raw);
    if max_possible < *best_matches {
        return;
    }

    // Probar asignar el slot `p` a cada punto crudo válido `r` aún libre
    for r in 0..raw_n {
        let bit = 1u8 << r;
        if (used_mask & bit) != 0 {
            continue;
        }
        let c = cost[p][r];
        if c == i64::MAX {
            continue;
        }
        let next_cost = acc_cost.saturating_add(c);
        if max_possible == *best_matches && next_cost >= *best_cost {
            continue;
        }
        cur_assign[p] = r;
        search_optimal(
            p + 1,
            prev_n,
            raw_n,
            cost,
            used_mask | bit,
            matched + 1,
            next_cost,
            cur_assign,
            best_matches,
            best_cost,
            best_assign,
        );
    }

    // También considerar que el dedo `p` haya sido levantado (sin match)
    if matched + (remaining_slots - 1).min(remaining_raw) >= *best_matches {
        cur_assign[p] = usize::MAX;
        search_optimal(
            p + 1,
            prev_n,
            raw_n,
            cost,
            used_mask,
            matched,
            acc_cost,
            cur_assign,
            best_matches,
            best_cost,
            best_assign,
        );
    }
}

/// Tipo de transición producida por [`TouchDiffer`] por cada dedo individual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchDiffKind {
    Down,
    Move,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchDiffEvent {
    pub kind: TouchDiffKind,
    pub x: i32,
    pub y: i32,
    pub id: u8,
}

impl TouchDiffEvent {
    pub const ZERO: Self = Self {
        kind: TouchDiffKind::Up,
        x: 0,
        y: 0,
        id: 0,
    };
}

#[derive(Clone, Copy, Debug)]
struct ActiveFinger {
    active: bool,
    id: u8,
    x: i32,
    y: i32,
}

impl ActiveFinger {
    const EMPTY: Self = Self {
        active: false,
        id: 0,
        x: 0,
        y: 0,
    };
}

/// Diferenciador por dedo: convierte frames de puntos lógicos `(id, x, y)` en eventos
/// individuales `Down` / `Move` / `Up` sin perder flancos cuando otros dedos siguen apoyados.
pub struct TouchDiffer {
    fingers: [ActiveFinger; MAX_TOUCH_POINTS],
}

impl TouchDiffer {
    pub const fn new() -> Self {
        Self {
            fingers: [ActiveFinger::EMPTY; MAX_TOUCH_POINTS],
        }
    }

    pub fn reset(&mut self) {
        for f in &mut self.fingers {
            f.active = false;
        }
    }

    /// Calcula el conjunto de transiciones `Up` / `Down` / `Move` respecto al frame previo.
    /// Emite primero todos los `Up` (dedos levantados) y después los `Down`/`Move`.
    pub fn diff(
        &mut self,
        points: &[(u8, i32, i32)],
        out: &mut [TouchDiffEvent; MAX_TOUCH_POINTS * 2],
    ) -> usize {
        let mut n = 0usize;

        // 1. Emitir `Up` para todo dedo previo ausente en el frame actual
        for f in &mut self.fingers {
            if !f.active {
                continue;
            }
            let still_present = points.iter().any(|&(id, _, _)| id == f.id);
            if !still_present {
                if n < out.len() {
                    out[n] = TouchDiffEvent {
                        kind: TouchDiffKind::Up,
                        x: f.x,
                        y: f.y,
                        id: f.id,
                    };
                    n += 1;
                }
                f.active = false;
            }
        }

        // 2. Emitir `Down` para dedos nuevos y `Move` para dedos que superan el deadband
        for &(id, lx, ly) in points.iter().take(MAX_TOUCH_POINTS) {
            if let Some(f) = self.fingers.iter_mut().find(|f| f.active && f.id == id) {
                if (lx - f.x).abs() >= MOVE_DEADBAND_PX || (ly - f.y).abs() >= MOVE_DEADBAND_PX {
                    f.x = lx;
                    f.y = ly;
                    if n < out.len() {
                        out[n] = TouchDiffEvent {
                            kind: TouchDiffKind::Move,
                            x: lx,
                            y: ly,
                            id,
                        };
                        n += 1;
                    }
                }
            } else if let Some(slot) = self.fingers.iter_mut().find(|f| !f.active) {
                *slot = ActiveFinger {
                    active: true,
                    id,
                    x: lx,
                    y: ly,
                };
                if n < out.len() {
                    out[n] = TouchDiffEvent {
                        kind: TouchDiffKind::Down,
                        x: lx,
                        y: ly,
                        id,
                    };
                    n += 1;
                }
            }
        }

        n
    }
}
