//! Gamepad virtual multitouch (3 dedos) + WASD serial (`pizza_game_pad.h`).

use crate::ffi::{
    INPUT_KEY_BYTE, INPUT_POWER_BTN, INPUT_TOUCH_DOWN, INPUT_TOUCH_MOVE, INPUT_TOUCH_UP,
    InputEvent,
};
use super::surface::{GameSurface, rgb565};

pub const BTN_UP: u32 = 1 << 0;
pub const BTN_DOWN: u32 = 1 << 1;
pub const BTN_LEFT: u32 = 1 << 2;
pub const BTN_RIGHT: u32 = 1 << 3;
pub const BTN_FIRE: u32 = 1 << 4;
pub const BTN_USE: u32 = 1 << 5;
pub const BTN_STRAFE_L: u32 = 1 << 6;
pub const BTN_STRAFE_R: u32 = 1 << 7;
pub const BTN_WEAPON: u32 = 1 << 8;
pub const BTN_MENU: u32 = 1 << 9;

#[derive(Clone, Copy)]
pub struct PadButton {
    pub cx: i32,
    pub cy: i32,
    pub radius: i32,
    pub bit: u32,
    pub label: &'static str,
}

impl PadButton {
    const fn empty() -> Self {
        Self {
            cx: 0,
            cy: 0,
            radius: 0,
            bit: 0,
            label: "",
        }
    }
}

#[derive(Clone, Copy)]
struct PadFinger {
    active: bool,
    finger_id: u8,
    role: i8,
    x: i32,
    y: i32,
}

impl PadFinger {
    const fn empty() -> Self {
        Self {
            active: false,
            finger_id: 0,
            role: -2,
            x: 0,
            y: 0,
        }
    }
}

pub struct VirtualPad {
    pub screen_w: i32,
    pub screen_h: i32,
    pub stick_cx: i32,
    pub stick_cy: i32,
    pub stick_radius: i32,
    pub stick_deadzone: i32,
    pub stick_x: i32,
    pub stick_y: i32,
    pub stick_held: bool,
    pub buttons: [PadButton; 6],
    pub btn_count: usize,
    fingers: [PadFinger; 5],
    touch_bits: u32,
    key_bits: u32,
    key_expire_ms: [u32; 10],
    pub held: u32,
    prev_held: u32,
    pub just_pressed: u32,
    pub just_released: u32,
}

impl VirtualPad {
    pub const fn empty() -> Self {
        Self {
            screen_w: 1280,
            screen_h: 800,
            stick_cx: 160,
            stick_cy: 640,
            stick_radius: 120,
            stick_deadzone: 24,
            stick_x: 0,
            stick_y: 0,
            stick_held: false,
            buttons: [PadButton::empty(); 6],
            btn_count: 0,
            fingers: [PadFinger::empty(); 5],
            touch_bits: 0,
            key_bits: 0,
            key_expire_ms: [0; 10],
            held: 0,
            prev_held: 0,
            just_pressed: 0,
            just_released: 0,
        }
    }

    pub fn init(&mut self, screen_w: i32, screen_h: i32) {
        *self = Self::empty();
        self.screen_w = if screen_w > 0 { screen_w } else { 1280 };
        self.screen_h = if screen_h > 0 { screen_h } else { 800 };

        let min_dim = self.screen_w.min(self.screen_h);
        let r_stick = (min_dim / 6).clamp(72, 135);
        let r_btn = (r_stick * 55) / 100;

        self.stick_cx = r_stick + 36;
        self.stick_cy = self.screen_h - r_stick - 36;
        self.stick_radius = r_stick;
        self.stick_deadzone = r_stick / 5;

        let rx = self.screen_w - r_btn - 36;
        let by = self.screen_h - r_btn - 36;
        self.btn_count = 5;
        self.buttons[0] = PadButton { cx: rx, cy: by, radius: r_btn + 10, bit: BTN_FIRE, label: "FIRE" };
        self.buttons[1] = PadButton { cx: rx - r_btn * 2 - 22, cy: by - 10, radius: r_btn, bit: BTN_USE, label: "USE" };
        self.buttons[2] = PadButton { cx: rx - r_btn * 2 - 22, cy: by - r_btn * 2 - 34, radius: (r_btn * 85) / 100, bit: BTN_STRAFE_L, label: "SL" };
        self.buttons[3] = PadButton { cx: rx, cy: by - r_btn * 2 - 34, radius: (r_btn * 85) / 100, bit: BTN_STRAFE_R, label: "SR" };
        self.buttons[4] = PadButton { cx: self.screen_w - 58, cy: 44, radius: 40, bit: BTN_MENU, label: "EXIT" };
    }

    fn hit_role(&self, x: i32, y: i32) -> i8 {
        for i in 0..self.btn_count {
            let dx = x - self.buttons[i].cx;
            let dy = y - self.buttons[i].cy;
            let r = self.buttons[i].radius + 14;
            if dx * dx + dy * dy <= r * r {
                return i as i8;
            }
        }
        if x < self.screen_w / 2 && y > self.screen_h / 4 {
            return -1;
        }
        -2
    }

    fn recompute_touch(&mut self) {
        let mut bits = 0u32;
        self.stick_x = 0;
        self.stick_y = 0;
        self.stick_held = false;

        for f in &self.fingers {
            if !f.active {
                continue;
            }
            if f.role == -1 {
                let dx = f.x - self.stick_cx;
                let dy = f.y - self.stick_cy;
                let r = self.stick_radius.max(1);
                let sx = ((dx * 256) / r).clamp(-256, 256);
                let sy = ((dy * 256) / r).clamp(-256, 256);
                let dz = (self.stick_deadzone * 256) / r;
                self.stick_x = if sx.abs() > dz { sx } else { 0 };
                self.stick_y = if sy.abs() > dz { sy } else { 0 };
                self.stick_held = true;
                if self.stick_y < -80 { bits |= BTN_UP; }
                if self.stick_y >  80 { bits |= BTN_DOWN; }
                if self.stick_x < -80 { bits |= BTN_LEFT; }
                if self.stick_x >  80 { bits |= BTN_RIGHT; }
            } else if f.role >= 0 && (f.role as usize) < self.btn_count {
                bits |= self.buttons[f.role as usize].bit;
            }
        }
        self.touch_bits = bits;
    }

    pub fn feed_event(&mut self, ev: &InputEvent, now_ms: u32) {
        match ev.kind {
            INPUT_TOUCH_DOWN => {
                let fid = (ev.flags & 0xFF) as u8;
                let existing = self.fingers.iter().position(|f| f.active && f.finger_id == fid);
                let mut role = self.hit_role(ev.x, ev.y);
                if role == -1 {
                    let stick_taken = self
                        .fingers
                        .iter()
                        .enumerate()
                        .any(|(i, f)| f.active && f.role == -1 && Some(i) != existing);
                    if stick_taken {
                        role = -2;
                    }
                }
                if role != -2 {
                    let slot = existing.or_else(|| self.fingers.iter().position(|f| !f.active));
                    if let Some(idx) = slot {
                        self.fingers[idx] = PadFinger {
                            active: true,
                            finger_id: fid,
                            role,
                            x: ev.x,
                            y: ev.y,
                        };
                    }
                } else if let Some(idx) = existing {
                    self.fingers[idx].active = false;
                }
                self.recompute_touch();
            }
            INPUT_TOUCH_MOVE => {
                // Nunca adquirir controles nuevos en MOVE: solo actualizar el dedo dueño del control
                let fid = (ev.flags & 0xFF) as u8;
                let screen_w = self.screen_w;
                let btn_count = self.btn_count;
                let buttons = self.buttons;
                if let Some(slot) = self.fingers.iter_mut().find(|f| f.active && f.finger_id == fid) {
                    if slot.role == -1 {
                        if ev.x > (screen_w * 60) / 100 {
                            slot.active = false;
                        } else {
                            slot.x = ev.x;
                            slot.y = ev.y;
                        }
                    } else if slot.role >= 0 && (slot.role as usize) < btn_count {
                        let b = &buttons[slot.role as usize];
                        let dx = ev.x - b.cx;
                        let dy = ev.y - b.cy;
                        let r = b.radius + 56;
                        if dx * dx + dy * dy > r * r {
                            slot.active = false;
                        } else {
                            slot.x = ev.x;
                            slot.y = ev.y;
                        }
                    }
                }
                self.recompute_touch();
            }
            INPUT_TOUCH_UP => {
                let fid = (ev.flags & 0xFF) as u8;
                for f in &mut self.fingers {
                    if f.active && f.finger_id == fid {
                        f.active = false;
                    }
                }
                self.recompute_touch();
            }
            INPUT_KEY_BYTE => {
                let ch = (ev.key & 0xFF) as u8;
                let idx = match ch {
                    b'w' | b'W' => Some(0usize),
                    b's' | b'S' => Some(1),
                    b'a' | b'A' => Some(2),
                    b'd' | b'D' => Some(3),
                    b' ' | b'f' | b'F' => Some(4),
                    b'e' | b'E' | b'\r' | b'\n' => Some(5),
                    b'q' | b'Q' => Some(6),
                    b'c' | b'C' => Some(7),
                    b'1' | b'2' => Some(8),
                    27 | b'x' | b'X' => Some(9),
                    _ => None,
                };
                if let Some(i) = idx {
                    self.key_bits |= 1u32 << i;
                    self.key_expire_ms[i] = now_ms.wrapping_add(180);
                }
            }
            INPUT_POWER_BTN => {
                self.key_bits |= BTN_MENU;
                self.key_expire_ms[9] = now_ms.wrapping_add(250);
            }
            _ => {}
        }
    }

    pub fn update(&mut self, now_ms: u32) {
        for i in 0..10 {
            if (self.key_bits & (1u32 << i)) != 0
                && (now_ms.wrapping_sub(self.key_expire_ms[i]) as i32) >= 0
            {
                self.key_bits &= !(1u32 << i);
            }
        }
        self.prev_held = self.held;
        self.held = self.touch_bits | self.key_bits;
        self.just_pressed = self.held & !self.prev_held;
        self.just_released = !self.held & self.prev_held;
    }

    pub fn draw_overlay(&self, gs: &mut GameSurface<'_>) {
        if self.screen_w <= 0 || self.screen_h <= 0 {
            return;
        }
        let sx = (self.stick_cx * gs.w as i32) / self.screen_w;
        let sy = (self.stick_cy * gs.h as i32) / self.screen_h;
        let sr = ((self.stick_radius * gs.w as i32) / self.screen_w).max(12);
        let base_col = rgb565(90, 120, 160);
        let hi_col = rgb565(255, 190, 60);
        gs.fill_rect_alpha50(sx - sr, sy - sr, sr * 2, sr * 2, base_col);
        gs.draw_rect(sx - sr, sy - sr, sr * 2, sr * 2, if self.stick_held { hi_col } else { base_col });
        let kx = sx + (self.stick_x * (sr - 5)) / 256;
        let ky = sy + (self.stick_y * (sr - 5)) / 256;
        gs.fill_rect(kx - 4, ky - 4, 9, 9, if self.stick_held { hi_col } else { 0xFFFF });

        for i in 0..self.btn_count {
            let b = &self.buttons[i];
            let bx = (b.cx * gs.w as i32) / self.screen_w;
            let by = (b.cy * gs.h as i32) / self.screen_h;
            let br = ((b.radius * gs.w as i32) / self.screen_w).max(8);
            let active = (self.held & b.bit) != 0;
            let col = if b.bit == BTN_FIRE {
                rgb565(220, 60, 50)
            } else if b.bit == BTN_MENU {
                rgb565(180, 60, 90)
            } else {
                base_col
            };
            gs.fill_rect_alpha50(bx - br, by - br, br * 2, br * 2, if active { hi_col } else { col });
            gs.draw_rect(bx - br, by - br, br * 2, br * 2, if active { 0xFFFF } else { col });
            if !b.label.is_empty() {
                gs.draw_text(bx - br + 3, by - 2, b.label, 1, 0xFFFF);
            }
        }
    }
}
