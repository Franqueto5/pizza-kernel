/*
 * pizza_game_math.h — Matemática punto fijo Q16.16, LUT trigonométrica y PRNG
 *
 * Freestanding C99/C11/C++17, 0 heap, 0 libc, 0 llamadas a libgcc `__divdi3` en RV32.
 * Ángulos en unidades de 1024 por vuelta completa (`PIZZA_ANG_360 = 1024`).
 */
#ifndef PIZZA_GAME_MATH_H
#define PIZZA_GAME_MATH_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef int32_t pizza_fx16_t;

#define PIZZA_FX_SHIFT 16
#define PIZZA_FX_ONE   ((pizza_fx16_t)(1 << PIZZA_FX_SHIFT))
#define PIZZA_FX_HALF  ((pizza_fx16_t)(1 << (PIZZA_FX_SHIFT - 1)))

#define PIZZA_ANG_90   256
#define PIZZA_ANG_180  512
#define PIZZA_ANG_270  768
#define PIZZA_ANG_360  1024
#define PIZZA_ANG_MASK 1023

#define PIZZA_FX_FROM_INT(n) ((pizza_fx16_t)((int32_t)(n) << PIZZA_FX_SHIFT))
#define PIZZA_FX_TO_INT(x)   ((int32_t)((x) >> PIZZA_FX_SHIFT))

static inline pizza_fx16_t pizza_fx_abs(pizza_fx16_t x) {
    return (x < 0) ? -x : x;
}

static inline pizza_fx16_t pizza_fx_clamp(pizza_fx16_t v, pizza_fx16_t lo, pizza_fx16_t hi) {
    return (v < lo) ? lo : ((v > hi) ? hi : v);
}

static inline pizza_fx16_t pizza_fx_mul(pizza_fx16_t a, pizza_fx16_t b) {
    return (pizza_fx16_t)(((int64_t)a * (int64_t)b) >> PIZZA_FX_SHIFT);
}

/* División Q16.16 sin depender de `__divdi3` de libgcc (segura en RV32 `-nostdlib`). */
static inline pizza_fx16_t pizza_fx_div(pizza_fx16_t num, pizza_fx16_t den) {
    if (den == 0) {
        return (num >= 0) ? 0x7FFFFFFF : -0x7FFFFFFF;
    }
    int neg = ((num ^ den) < 0);
    uint32_t a = (num < 0) ? (uint32_t)(-(int64_t)num) : (uint32_t)num;
    uint32_t b = (den < 0) ? (uint32_t)(-(int64_t)den) : (uint32_t)den;

    /* Parte entera + 16 bits fraccionarios por división larga binaria sobre u32 */
    uint32_t q_int = a / b;
    uint32_t rem = a % b;
    if (q_int >= 0x7FFFu) {
        return neg ? -0x7FFFFFFF : 0x7FFFFFFF;
    }
    uint32_t q_frac = 0u;
    for (int i = 15; i >= 0; i--) {
        rem <<= 1;
        if (rem >= b) {
            rem -= b;
            q_frac |= (1u << i);
        }
    }
    uint32_t res = (q_int << 16) | q_frac;
    return neg ? -(pizza_fx16_t)res : (pizza_fx16_t)res;
}

/* Raíz cuadrada entera exacta sobre u32. */
static inline uint32_t pizza_isqrt_u32(uint32_t n) {
    uint32_t res = 0u;
    uint32_t bit = 1u << 30;
    while (bit > n) bit >>= 2;
    while (bit != 0u) {
        if (n >= res + bit) {
            n -= res + bit;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    return res;
}

/* Raíz cuadrada en punto fijo Q16.16 (`sqrt(x)`). */
static inline pizza_fx16_t pizza_fx_sqrt(pizza_fx16_t x) {
    if (x <= 0) return 0;
    /* sqrt(x * 2^16) = sqrt(x) * 2^8 -> desplazar << 8 con refinamiento de 8 bits */
    uint32_t root = pizza_isqrt_u32((uint32_t)x);
    return (pizza_fx16_t)(root << 8);
}

/* Cuarto de onda senoidal exacto: 65 entradas para 0..90 deg (paso 4 en 1024 + interp lineal). */
static inline pizza_fx16_t pizza_fx_sin(int32_t angle1024) {
    static const uint16_t k_sin_q[65] = {
            0,  1608,  3216,  4821,  6424,  8022,  9616, 11204,
        12785, 14359, 15924, 17479, 19024, 20557, 22078, 23586,
        25080, 26558, 28020, 29466, 30893, 32303, 33692, 35062,
        36410, 37736, 39040, 40320, 41576, 42806, 44011, 45190,
        46341, 47464, 48559, 49624, 50660, 51665, 52639, 53581,
        54491, 55368, 56212, 57022, 57798, 58538, 59244, 59914,
        60547, 61145, 61705, 62228, 62714, 63162, 63572, 63944,
        64277, 64571, 64827, 65043, 65220, 65358, 65457, 65516,
        65535
    };
    uint32_t a = (uint32_t)angle1024 & (uint32_t)PIZZA_ANG_MASK;
    int neg = 0;
    if (a >= 512u) {
        a -= 512u;
        neg = 1;
    }
    if (a > 256u) {
        a = 512u - a;
    }
    if (a == 256u) {
        return neg ? -PIZZA_FX_ONE : PIZZA_FX_ONE;
    }
    uint32_t idx = a >> 2;
    uint32_t frac = a & 3u;
    int32_t v0 = (int32_t)k_sin_q[idx];
    int32_t v1 = (int32_t)k_sin_q[idx + 1u];
    int32_t v = v0 + (((v1 - v0) * (int32_t)frac) >> 2);
    return neg ? -v : v;
}

static inline pizza_fx16_t pizza_fx_cos(int32_t angle1024) {
    return pizza_fx_sin(angle1024 + PIZZA_ANG_90);
}

/* PRNG xorshift32 determinista (0 heap, 0 libc). */
static inline uint32_t pizza_rng_next(uint32_t *state) {
    uint32_t x = *state;
    if (x == 0u) x = 0x9E3779B9u;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    return x;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_GAME_MATH_H */
