//! Matemática punto fijo Q16.16, LUT trigonométrica (1024 pasos) y PRNG (`pizza_game_math.h`).

pub type Fx16 = i32;

pub const FX_SHIFT: u32 = 16;
pub const FX_ONE: Fx16 = 1 << FX_SHIFT;
pub const FX_HALF: Fx16 = 1 << (FX_SHIFT - 1);

pub const ANG_90: i32 = 256;
pub const ANG_180: i32 = 512;
pub const ANG_270: i32 = 768;
pub const ANG_360: i32 = 1024;
pub const ANG_MASK: i32 = 1023;

#[inline]
pub const fn fx_from_int(n: i32) -> Fx16 {
    n << FX_SHIFT
}

#[inline]
pub const fn fx_to_int(x: Fx16) -> i32 {
    x >> FX_SHIFT
}

#[inline]
pub const fn fx_mul(a: Fx16, b: Fx16) -> Fx16 {
    (((a as i64) * (b as i64)) >> FX_SHIFT) as Fx16
}

/// División Q16.16 en 32 bits puros (cero llamadas a `__divdi3`).
#[inline]
pub fn fx_div(num: Fx16, den: Fx16) -> Fx16 {
    if den == 0 {
        return if num >= 0 { i32::MAX } else { -i32::MAX };
    }
    let neg = (num ^ den) < 0;
    let a = num.unsigned_abs();
    let b = den.unsigned_abs();
    let q_int = a / b;
    let mut rem = a % b;
    if q_int >= 0x7FFF {
        return if neg { -i32::MAX } else { i32::MAX };
    }
    let mut q_frac = 0u32;
    let mut bit = 1u32 << 15;
    while bit != 0 {
        rem <<= 1;
        if rem >= b {
            rem -= b;
            q_frac |= bit;
        }
        bit >>= 1;
    }
    let res = (q_int << 16) | q_frac;
    if neg { -(res as i32) } else { res as i32 }
}

/// Raíz cuadrada entera exacta sobre `u32`.
#[inline]
pub const fn isqrt_u32(mut n: u32) -> u32 {
    let mut res = 0u32;
    let mut bit = 1u32 << 30;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if n >= res + bit {
            n -= res + bit;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    res
}

#[inline]
pub const fn fx_sqrt(x: Fx16) -> Fx16 {
    if x <= 0 {
        return 0;
    }
    (isqrt_u32(x as u32) << 8) as Fx16
}

const SIN_Q: [u16; 65] = [
    0, 1608, 3216, 4821, 6424, 8022, 9616, 11204, 12785, 14359, 15924, 17479, 19024, 20557,
    22078, 23586, 25080, 26558, 28020, 29466, 30893, 32303, 33692, 35062, 36410, 37736, 39040,
    40320, 41576, 42806, 44011, 45190, 46341, 47464, 48559, 49624, 50660, 51665, 52639, 53581,
    54491, 55368, 56212, 57022, 57798, 58538, 59244, 59914, 60547, 61145, 61705, 62228, 62714,
    63162, 63572, 63944, 64277, 64571, 64827, 65043, 65220, 65358, 65457, 65516, 65535,
];

#[inline]
pub const fn fx_sin(angle1024: i32) -> Fx16 {
    let mut a = (angle1024 & ANG_MASK) as u32;
    let mut neg = false;
    if a >= 512 {
        a -= 512;
        neg = true;
    }
    if a > 256 {
        a = 512 - a;
    }
    if a == 256 {
        return if neg { -FX_ONE } else { FX_ONE };
    }
    let idx = (a >> 2) as usize;
    let frac = (a & 3) as i32;
    let v0 = SIN_Q[idx] as i32;
    let v1 = SIN_Q[idx + 1] as i32;
    let v = v0 + (((v1 - v0) * frac) >> 2);
    if neg { -v } else { v }
}

#[inline]
pub const fn fx_cos(angle1024: i32) -> Fx16 {
    fx_sin(angle1024 + ANG_90)
}

/// Generador xorshift32 determinista (`const fn`).
#[derive(Clone, Copy, Debug)]
pub struct Rng {
    state: u32,
}

impl Rng {
    pub const fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9 } else { seed },
        }
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        if x == 0 {
            x = 0x9E37_79B9;
        }
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }
}
