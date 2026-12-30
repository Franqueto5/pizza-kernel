//! Loop de juego de paso fijo (`35 Hz` Doom / `60 Hz`) y telemetría FPS (`pizza_game_loop.h`).

pub const TIC_DOOM_US: u32 = 28_571;
pub const TIC_60HZ_US: u32 = 16_667;

#[derive(Clone, Copy, Debug)]
pub struct GameLoop {
    pub tick_us: u32,
    pub max_steps: u32,
    last_us: u64,
    accum_us: u64,
    fps_window_us: u64,
    frames_in_sec: u32,
    pub fps: u32,
    pub frame_us: u32,
    pub tick_count: u32,
}

impl GameLoop {
    pub const fn new(tick_us: u32) -> Self {
        Self {
            tick_us: if tick_us >= 1000 { tick_us } else { TIC_DOOM_US },
            max_steps: 4,
            last_us: 0,
            accum_us: 0,
            fps_window_us: 0,
            frames_in_sec: 0,
            fps: 0,
            frame_us: 0,
            tick_count: 0,
        }
    }

    pub fn reset(&mut self, now_us: u64) {
        self.last_us = now_us;
        self.accum_us = 0;
        self.fps_window_us = now_us;
        self.frames_in_sec = 0;
        self.fps = 0;
        self.frame_us = 0;
        self.tick_count = 0;
    }

    pub fn begin_frame(&mut self, now_us: u64) -> u32 {
        let mut dt = now_us.saturating_sub(self.last_us);
        self.last_us = now_us;
        self.frame_us = dt.min(u32::MAX as u64) as u32;

        let max_dt = (self.tick_us as u64) * (self.max_steps as u64);
        if dt > max_dt {
            dt = max_dt;
        }
        self.accum_us += dt;

        let mut steps = 0u32;
        while self.accum_us >= self.tick_us as u64 && steps < self.max_steps {
            self.accum_us -= self.tick_us as u64;
            self.tick_count = self.tick_count.wrapping_add(1);
            steps += 1;
        }

        self.frames_in_sec += 1;
        if now_us.saturating_sub(self.fps_window_us) >= 1_000_000 {
            self.fps = self.frames_in_sec;
            self.frames_in_sec = 0;
            self.fps_window_us = now_us;
        }
        steps
    }
}
