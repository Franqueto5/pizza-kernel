// ============================================================================
// plotter.cpp — Graficadora en tiempo real por USB_rx para pizza-kernel (/bin)
// Target: ESP32-P4 (riscv32imafc-unknown-none-elf, ILP32F, freestanding C++17)
// ABI:    pizza_api.h v1.0 (CONGELADA) + pizza_app.ld
//
// Compilación (desde la raíz de pizza-kernel):
//   clang++ --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f
//     -Os -std=c++17 -ffreestanding -nostdlib -fno-builtin
//     -fno-exceptions -fno-rtti -fno-threadsafe-statics
//     -I sdk -T sdk/pizza_app.ld
//     plotter.cpp -o plotter.elf
//
// Protocolo binario USB_rx (vía PIZZA_INPUT_KEY_BYTE, seguro para cola de 32 B):
//   [0xAA] [0x55] [HDR] [CH0_L CH0_H] ... [CH(N-1)_L CH(N-1)_H] [CHK]
//   - HDR: bits 0..2 = N canales (1..4), bits 3..7 = cmd (0=sample, 1=clear)
//   - Valores: int16_t little-endian en centésimas (raw / 100.0, ej. 1234 = 12.34)
//   - CHK: XOR de HDR y todos los bytes de payload, XOR 0x5A
//   Tamaño total: 6 B (1 ch) a 12 B (4 ch) -> cabe cómodo en el ring de 32 eventos.
// ============================================================================

#include <stddef.h>
#include <stdint.h>
#include "pizza_api.h"

// ============================================================================
// 1. Helpers del ABI C v1 (pizza_api.h)
// ============================================================================
namespace bridge {

static inline size_t cstr_len(const char* s) {
    size_t n = 0;
    while (s && s[n] != '\0') ++n;
    return n;
}

static inline const PizzaDisplayApi* get_display(const PizzaApi* api) {
    return reinterpret_cast<const PizzaDisplayApi*>(
        api->query_interface(PIZZA_IFACE_DISPLAY, 1u)
    );
}

static inline const PizzaInputApi* get_input(const PizzaApi* api) {
    return reinterpret_cast<const PizzaInputApi*>(
        api->query_interface(PIZZA_IFACE_INPUT, 1u)
    );
}

static inline void log_msg(const PizzaApi* api, uint32_t level, const char* msg) {
    if (!api || !api->log_write || !msg) return;
    static constexpr char TAG[] = "plotter";
    api->log_write(
        level,
        reinterpret_cast<const uint8_t*>(TAG),
        sizeof(TAG) - 1u,
        reinterpret_cast<const uint8_t*>(msg),
        cstr_len(msg)
    );
}

static inline void draw_text_cstr(const PizzaDisplayApi* disp,
                                  int32_t x, int32_t y,
                                  const char* text, int32_t scale,
                                  uint8_t r, uint8_t g, uint8_t b) {
    if (!disp || !disp->draw_text || !text) return;
    disp->draw_text(
        x, y,
        reinterpret_cast<const uint8_t*>(text),
        cstr_len(text),
        scale, r, g, b
    );
}

} // namespace bridge

// ============================================================================
// 2. Constantes de pantalla, geometría y colores RGB565 (Portrait 800x1280)
// ============================================================================
namespace cfg {

static constexpr int32_t SCREEN_W = 800;
static constexpr int32_t SCREEN_H = 1280;

static constexpr int32_t HEADER_Y = 0;
static constexpr int32_t HEADER_H = 92;

static constexpr int32_t PLOT_X = 40;
static constexpr int32_t PLOT_Y = 104;
static constexpr int32_t PLOT_W = 720;
static constexpr int32_t PLOT_H = 980;

static constexpr int32_t TOOLBAR_Y = 1104;
static constexpr int32_t TOOLBAR_H = 156;

static constexpr int32_t MAX_CHANNELS = 4;
static constexpr int32_t HISTORY_LEN  = PLOT_W; // 1 muestra por columna X (720)
static constexpr uint32_t FRAME_MS    = 33;     // ~30 FPS máx

static constexpr uint16_t rgb565(uint8_t r, uint8_t g, uint8_t b) {
    return static_cast<uint16_t>(
        ((static_cast<uint16_t>(r) & 0xF8u) << 8) |
        ((static_cast<uint16_t>(g) & 0xFCu) << 3) |
        (static_cast<uint16_t>(b) >> 3)
    );
}

static constexpr uint16_t COL_BG        = rgb565(10, 14, 22);
static constexpr uint16_t COL_PLOT_BG   = rgb565(14, 20, 32);
static constexpr uint16_t COL_BORDER    = rgb565(58, 74, 102);
static constexpr uint16_t COL_GRID      = rgb565(26, 36, 54);
static constexpr uint16_t COL_ZERO_AXIS = rgb565(74, 94, 128);
static constexpr uint16_t COL_HEADER_BG = rgb565(18, 26, 40);

static constexpr uint16_t CH_COLORS[MAX_CHANNELS] = {
    rgb565(0, 230, 255),   // CH1: Cian
    rgb565(255, 214, 64),  // CH2: Amarillo
    rgb565(255, 92, 184),  // CH3: Magenta
    rgb565(80, 240, 120),  // CH4: Verde
};

static constexpr uint8_t CH_RGB[MAX_CHANNELS][3] = {
    {0, 230, 255},
    {255, 214, 64},
    {255, 92, 184},
    {80, 240, 120},
};

} // namespace cfg

// ============================================================================
// 3. Utilidades freestanding (sin libc)
// ============================================================================
namespace util {

static inline int32_t clamp_i32(int32_t v, int32_t lo, int32_t hi) {
    return (v < lo) ? lo : ((v > hi) ? hi : v);
}

static inline int32_t abs_i32(int32_t v) {
    return (v < 0) ? -v : v;
}

static char* append_str(char* dst, const char* src) {
    while (*src) *dst++ = *src++;
    *dst = '\0';
    return dst;
}

static char* append_u32(char* dst, uint32_t v) {
    char tmp[12];
    int n = 0;
    if (v == 0) {
        *dst++ = '0';
        *dst = '\0';
        return dst;
    }
    while (v > 0 && n < 12) {
        tmp[n++] = static_cast<char>('0' + (v % 10u));
        v /= 10u;
    }
    while (n > 0) *dst++ = tmp[--n];
    *dst = '\0';
    return dst;
}

// Formatea un int16_t en centésimas (ej. -1234 -> "-12.34")
static char* append_fixed2(char* dst, int32_t raw) {
    if (raw < 0) {
        *dst++ = '-';
        raw = -raw;
    }
    uint32_t whole = static_cast<uint32_t>(raw) / 100u;
    uint32_t frac  = static_cast<uint32_t>(raw) % 100u;
    dst = append_u32(dst, whole);
    *dst++ = '.';
    *dst++ = static_cast<char>('0' + (frac / 10u));
    *dst++ = static_cast<char>('0' + (frac % 10u));
    *dst = '\0';
    return dst;
}

} // namespace util

// ============================================================================
// 4. Estado global POD en .bss (sin constructores dinámicos / sin .init_array)
// ============================================================================
struct PlotState {
    int16_t history[cfg::MAX_CHANNELS][cfg::HISTORY_LEN];
    int32_t head;           // Próxima posición de escritura en el ring
    int32_t count;          // Cantidad de muestras válidas (0..HISTORY_LEN)
    int32_t active_ch;      // Canales activos (1..MAX_CHANNELS)
    int32_t y_min;          // En centésimas (ej. -10000 = -100.00)
    int32_t y_max;          // En centésimas (ej. +10000 = +100.00)
    uint32_t rx_packets;
    uint32_t rx_errors;
    bool paused;
    bool auto_scale;
    bool plot_dirty;
    bool toolbar_dirty;
    bool exit_requested;
};

static PlotState g_state;

static void state_reset_samples() {
    for (int c = 0; c < cfg::MAX_CHANNELS; ++c) {
        for (int i = 0; i < cfg::HISTORY_LEN; ++i) {
            g_state.history[c][i] = 0;
        }
    }
    g_state.head = 0;
    g_state.count = 0;
    g_state.plot_dirty = true;
}

static void state_init() {
    g_state.active_ch = 1;
    g_state.y_min = -10000;
    g_state.y_max =  10000;
    g_state.rx_packets = 0;
    g_state.rx_errors = 0;
    g_state.paused = false;
    g_state.auto_scale = true;
    g_state.plot_dirty = true;
    g_state.toolbar_dirty = true;
    g_state.exit_requested = false;
    state_reset_samples();
}

static void state_push_sample(int32_t n_ch, const int16_t* vals) {
    if (n_ch < 1) n_ch = 1;
    if (n_ch > cfg::MAX_CHANNELS) n_ch = cfg::MAX_CHANNELS;
    g_state.active_ch = n_ch;
    g_state.rx_packets++;

    if (g_state.paused) return;

    int32_t idx = g_state.head;
    for (int32_t c = 0; c < n_ch; ++c) {
        g_state.history[c][idx] = vals[c];
    }
    g_state.head = (idx + 1) % cfg::HISTORY_LEN;
    if (g_state.count < cfg::HISTORY_LEN) {
        g_state.count++;
    }
    g_state.plot_dirty = true;
}

static void state_update_autoscale() {
    if (!g_state.auto_scale) {
        g_state.y_min = -10000;
        g_state.y_max =  10000;
        return;
    }
    if (g_state.count == 0) {
        g_state.y_min = -1000;
        g_state.y_max =  1000;
        return;
    }

    int32_t lo =  32767;
    int32_t hi = -32768;
    int32_t start = (g_state.count < cfg::HISTORY_LEN) ? 0 : g_state.head;
    for (int32_t c = 0; c < g_state.active_ch; ++c) {
        for (int32_t i = 0; i < g_state.count; ++i) {
            int32_t idx = (start + i) % cfg::HISTORY_LEN;
            int32_t v = g_state.history[c][idx];
            if (v < lo) lo = v;
            if (v > hi) hi = v;
        }
    }

    int32_t span = hi - lo;
    if (span < 200) {
        int32_t mid = (hi + lo) / 2;
        lo = mid - 100;
        hi = mid + 100;
    } else {
        int32_t pad = span / 10; // 10% de margen arriba y abajo
        lo -= pad;
        hi += pad;
    }
    g_state.y_min = lo;
    g_state.y_max = hi;
}

// ============================================================================
// 5. Parser FSM para tramas binarias en USB_rx (PIZZA_INPUT_KEY_BYTE)
// ============================================================================
struct RxParser {
    enum Step : uint8_t {
        WAIT_SYNC1 = 0,
        WAIT_SYNC2,
        WAIT_HDR,
        WAIT_PAYLOAD,
        WAIT_CHK
    };

    Step step;
    uint8_t hdr;
    uint8_t n_ch;
    uint8_t cmd;
    uint8_t payload[cfg::MAX_CHANNELS * 2];
    uint8_t payload_len;
    uint8_t payload_pos;
    uint8_t xor_acc;

    void reset() {
        step = WAIT_SYNC1;
        hdr = 0;
        n_ch = 1;
        cmd = 0;
        payload_len = 0;
        payload_pos = 0;
        xor_acc = 0;
    }

    // Devuelve true si el byte fue consumido por el protocolo binario
    bool feed(uint8_t b) {
        switch (step) {
        case WAIT_SYNC1:
            if (b == 0xAAu) {
                step = WAIT_SYNC2;
                return true;
            }
            return false;

        case WAIT_SYNC2:
            if (b == 0x55u) {
                step = WAIT_HDR;
                return true;
            }
            step = (b == 0xAAu) ? WAIT_SYNC2 : WAIT_SYNC1;
            return (b == 0xAAu);

        case WAIT_HDR: {
            hdr = b;
            n_ch = b & 0x07u;
            cmd  = (b >> 3) & 0x1Fu;
            xor_acc = b;
            if (cmd == 1u) {
                // Comando CLEAR (sin payload, sigue directo el checksum)
                payload_len = 0;
                payload_pos = 0;
                step = WAIT_CHK;
                return true;
            }
            if (n_ch >= 1u && n_ch <= static_cast<uint8_t>(cfg::MAX_CHANNELS) && cmd == 0u) {
                payload_len = static_cast<uint8_t>(n_ch * 2u);
                payload_pos = 0;
                step = WAIT_PAYLOAD;
                return true;
            }
            g_state.rx_errors++;
            step = WAIT_SYNC1;
            return true;
        }

        case WAIT_PAYLOAD:
            payload[payload_pos++] = b;
            xor_acc ^= b;
            if (payload_pos >= payload_len) {
                step = WAIT_CHK;
            }
            return true;

        case WAIT_CHK: {
            uint8_t expected = static_cast<uint8_t>(xor_acc ^ 0x5Au);
            if (b == expected) {
                if (cmd == 1u) {
                    state_reset_samples();
                } else {
                    int16_t vals[cfg::MAX_CHANNELS] = {0, 0, 0, 0};
                    for (uint8_t c = 0; c < n_ch; ++c) {
                        uint16_t lo = payload[c * 2u];
                        uint16_t hi = payload[c * 2u + 1u];
                        vals[c] = static_cast<int16_t>(lo | (hi << 8));
                    }
                    state_push_sample(n_ch, vals);
                }
            } else {
                g_state.rx_errors++;
            }
            step = WAIT_SYNC1;
            return true;
        }
        }
        step = WAIT_SYNC1;
        return false;
    }
};

static RxParser g_rx;

// ============================================================================
// 6. Render directo RGB565 en fb_ptr (sin overhead de syscalls por píxel)
// ============================================================================
struct Framebuffer {
    uint16_t* ptr;
    int32_t stride;

    inline void put_px(int32_t x, int32_t y, uint16_t col) const {
        if (x >= 0 && x < cfg::SCREEN_W && y >= 0 && y < cfg::SCREEN_H) {
            ptr[y * stride + x] = col;
        }
    }

    void fill_rect(int32_t x, int32_t y, int32_t w, int32_t h, uint16_t col) const {
        int32_t x0 = util::clamp_i32(x, 0, cfg::SCREEN_W);
        int32_t y0 = util::clamp_i32(y, 0, cfg::SCREEN_H);
        int32_t x1 = util::clamp_i32(x + w, 0, cfg::SCREEN_W);
        int32_t y1 = util::clamp_i32(y + h, 0, cfg::SCREEN_H);
        for (int32_t py = y0; py < y1; ++py) {
            uint16_t* row = ptr + py * stride;
            for (int32_t px = x0; px < x1; ++px) {
                row[px] = col;
            }
        }
    }

    void draw_hline(int32_t x0, int32_t x1, int32_t y, uint16_t col, int32_t step = 1) const {
        if (y < 0 || y >= cfg::SCREEN_H) return;
        x0 = util::clamp_i32(x0, 0, cfg::SCREEN_W - 1);
        x1 = util::clamp_i32(x1, 0, cfg::SCREEN_W - 1);
        uint16_t* row = ptr + y * stride;
        for (int32_t x = x0; x <= x1; x += step) {
            row[x] = col;
        }
    }

    void draw_vline(int32_t x, int32_t y0, int32_t y1, uint16_t col, int32_t step = 1) const {
        if (x < 0 || x >= cfg::SCREEN_W) return;
        y0 = util::clamp_i32(y0, 0, cfg::SCREEN_H - 1);
        y1 = util::clamp_i32(y1, 0, cfg::SCREEN_H - 1);
        for (int32_t y = y0; y <= y1; y += step) {
            ptr[y * stride + x] = col;
        }
    }

    // Bresenham con grosor de 2 px vertical para trazos nítidos en 800x1280
    void draw_line_thick(int32_t x0, int32_t y0, int32_t x1, int32_t y1, uint16_t col) const {
        int32_t dx = util::abs_i32(x1 - x0);
        int32_t sx = (x0 < x1) ? 1 : -1;
        int32_t dy = -util::abs_i32(y1 - y0);
        int32_t sy = (y0 < y1) ? 1 : -1;
        int32_t err = dx + dy;

        for (;;) {
            put_px(x0, y0, col);
            put_px(x0, y0 + 1, col);
            if (x0 == x1 && y0 == y1) break;
            int32_t e2 = 2 * err;
            if (e2 >= dy) { err += dy; x0 += sx; }
            if (e2 <= dx) { err += dx; y0 += sy; }
        }
    }
};

static inline int32_t map_value_to_y(int32_t val, int32_t y_min, int32_t y_max) {
    int32_t span = y_max - y_min;
    if (span <= 0) span = 1;
    // Máx: ~79000 * 964 = ~76M, entra sobrado en int32_t (evita __divdi3/__udivdi3 con -nostdlib)
    int32_t num = (val - y_min) * (cfg::PLOT_H - 16);
    int32_t offset = num / span;
    int32_t py = (cfg::PLOT_Y + cfg::PLOT_H - 8) - offset;
    return util::clamp_i32(py, cfg::PLOT_Y + 4, cfg::PLOT_Y + cfg::PLOT_H - 5);
}

static void render_header_and_plot(const PizzaDisplayApi* disp, const Framebuffer& fb) {
    state_update_autoscale();

    // 1. Header
    fb.fill_rect(0, cfg::HEADER_Y, cfg::SCREEN_W, cfg::HEADER_H, cfg::COL_HEADER_BG);
    fb.draw_hline(0, cfg::SCREEN_W - 1, cfg::HEADER_H - 1, cfg::COL_BORDER);

    char line1[64];
    char* p = util::append_str(line1, "USB_RX PLOTTER | PKT:");
    p = util::append_u32(p, g_state.rx_packets);
    if (g_state.rx_errors > 0) {
        p = util::append_str(p, " ERR:");
        p = util::append_u32(p, g_state.rx_errors);
    }
    p = util::append_str(p, g_state.paused ? " [PAUSA]" : " [VIVO]");
    bridge::draw_text_cstr(disp, 20, 14, line1, 2, 230, 240, 255);

    // Valores actuales por canal en la segunda línea del header
    int32_t last_idx = (g_state.head + cfg::HISTORY_LEN - 1) % cfg::HISTORY_LEN;
    for (int32_t c = 0; c < g_state.active_ch; ++c) {
        char ch_txt[24];
        char* q = util::append_str(ch_txt, "C");
        q = util::append_u32(q, static_cast<uint32_t>(c + 1));
        q = util::append_str(q, ":");
        if (g_state.count > 0) {
            util::append_fixed2(q, g_state.history[c][last_idx]);
        } else {
            util::append_str(q, "---");
        }
        bridge::draw_text_cstr(disp, 20 + c * 192, 52, ch_txt, 2,
                               cfg::CH_RGB[c][0], cfg::CH_RGB[c][1], cfg::CH_RGB[c][2]);
    }

    // 2. Fondo y marco del gráfico
    fb.fill_rect(cfg::PLOT_X, cfg::PLOT_Y, cfg::PLOT_W, cfg::PLOT_H, cfg::COL_PLOT_BG);

    // Grilla horizontal (8 divisiones) y vertical (8 divisiones)
    for (int32_t i = 1; i < 8; ++i) {
        int32_t gy = cfg::PLOT_Y + (cfg::PLOT_H * i) / 8;
        fb.draw_hline(cfg::PLOT_X + 1, cfg::PLOT_X + cfg::PLOT_W - 2, gy, cfg::COL_GRID, 3);
        int32_t gx = cfg::PLOT_X + (cfg::PLOT_W * i) / 8;
        fb.draw_vline(gx, cfg::PLOT_Y + 1, cfg::PLOT_Y + cfg::PLOT_H - 2, cfg::COL_GRID, 3);
    }

    // Línea de cero si está dentro del rango visible
    if (g_state.y_min <= 0 && g_state.y_max >= 0) {
        int32_t zy = map_value_to_y(0, g_state.y_min, g_state.y_max);
        fb.draw_hline(cfg::PLOT_X + 1, cfg::PLOT_X + cfg::PLOT_W - 2, zy, cfg::COL_ZERO_AXIS, 1);
    }

    // Marco
    fb.draw_hline(cfg::PLOT_X, cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y, cfg::COL_BORDER);
    fb.draw_hline(cfg::PLOT_X, cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y + cfg::PLOT_H - 1, cfg::COL_BORDER);
    fb.draw_vline(cfg::PLOT_X, cfg::PLOT_Y, cfg::PLOT_Y + cfg::PLOT_H - 1, cfg::COL_BORDER);
    fb.draw_vline(cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y, cfg::PLOT_Y + cfg::PLOT_H - 1, cfg::COL_BORDER);

    // 3. Curvas de cada canal
    if (g_state.count >= 2) {
        int32_t start = (g_state.count < cfg::HISTORY_LEN) ? 0 : g_state.head;
        int32_t x_offset = cfg::PLOT_X + (cfg::PLOT_W - g_state.count);
        for (int32_t c = 0; c < g_state.active_ch; ++c) {
            uint16_t col = cfg::CH_COLORS[c];
            int32_t prev_x = x_offset;
            int32_t prev_y = map_value_to_y(g_state.history[c][start], g_state.y_min, g_state.y_max);
            for (int32_t i = 1; i < g_state.count; ++i) {
                int32_t idx = (start + i) % cfg::HISTORY_LEN;
                int32_t cur_x = x_offset + i;
                int32_t cur_y = map_value_to_y(g_state.history[c][idx], g_state.y_min, g_state.y_max);
                fb.draw_line_thick(prev_x, prev_y, cur_x, cur_y, col);
                prev_x = cur_x;
                prev_y = cur_y;
            }
        }
    } else {
        bridge::draw_text_cstr(disp, cfg::PLOT_X + 130, cfg::PLOT_Y + cfg::PLOT_H / 2 - 12,
                               "Esperando datos por USB_rx...", 2, 140, 160, 190);
    }

    // 4. Etiquetas de escala Y (Max / Mid / Min)
    char lbl[24];
    util::append_fixed2(util::append_str(lbl, "MAX "), g_state.y_max);
    bridge::draw_text_cstr(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + 10, lbl, 2, 160, 180, 210);

    util::append_fixed2(util::append_str(lbl, "MID "), (g_state.y_min + g_state.y_max) / 2);
    bridge::draw_text_cstr(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + cfg::PLOT_H / 2 - 8, lbl, 2, 120, 140, 170);

    util::append_fixed2(util::append_str(lbl, "MIN "), g_state.y_min);
    bridge::draw_text_cstr(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + cfg::PLOT_H - 28, lbl, 2, 160, 180, 210);
}

static void render_toolbar(const PizzaDisplayApi* disp, const Framebuffer& fb) {
    fb.fill_rect(0, cfg::TOOLBAR_Y, cfg::SCREEN_W, cfg::SCREEN_H - cfg::TOOLBAR_Y, cfg::COL_BG);

    struct Btn {
        int32_t x;
        const char* label;
        uint8_t r, g, b;
    };

    const Btn btns[4] = {
        { 24,  g_state.paused ? "REANUDAR" : "PAUSA",
          static_cast<uint8_t>(g_state.paused ? 210 : 36),
          static_cast<uint8_t>(g_state.paused ? 130 : 84),
          static_cast<uint8_t>(g_state.paused ? 30  : 140) },
        { 214, g_state.auto_scale ? "AUTO:ON" : "FIJO",
          static_cast<uint8_t>(g_state.auto_scale ? 32  : 70),
          static_cast<uint8_t>(g_state.auto_scale ? 136 : 78),
          static_cast<uint8_t>(g_state.auto_scale ? 92  : 102) },
        { 404, "LIMPIAR", 52, 68, 96 },
        { 594, "SALIR",   175, 42, 54 },
    };

    for (int i = 0; i < 4; ++i) {
        fb.fill_rect(btns[i].x, cfg::TOOLBAR_Y + 20, 182, 110,
                     cfg::rgb565(btns[i].r, btns[i].g, btns[i].b));
        bridge::draw_text_cstr(disp, btns[i].x + 22, cfg::TOOLBAR_Y + 64,
                               btns[i].label, 2, 245, 248, 255);
    }
}

static void handle_touch(int32_t tx, int32_t ty) {
    if (ty < cfg::TOOLBAR_Y) return;
    if (tx >= 24 && tx < 206) {
        g_state.paused = !g_state.paused;
        g_state.plot_dirty = true;
        g_state.toolbar_dirty = true;
    } else if (tx >= 214 && tx < 396) {
        g_state.auto_scale = !g_state.auto_scale;
        g_state.plot_dirty = true;
        g_state.toolbar_dirty = true;
    } else if (tx >= 404 && tx < 586) {
        state_reset_samples();
    } else if (tx >= 594 && tx < 776) {
        g_state.exit_requested = true;
    }
}

static void drain_input(const PizzaInputApi* inp) {
    if (!inp || !inp->poll) return;
    PizzaInputEvent ev;
    while (inp->poll(&ev) > 0) {
        if (ev.kind == PIZZA_INPUT_KEY_BYTE) {
            uint8_t b = static_cast<uint8_t>(ev.key & 0xFFu);
            if (!g_rx.feed(b)) {
                if (b == 'q' || b == 'Q' || b == 27u) {
                    g_state.exit_requested = true;
                } else if (b == 'p' || b == 'P') {
                    g_state.paused = !g_state.paused;
                    g_state.plot_dirty = true;
                    g_state.toolbar_dirty = true;
                } else if (b == 'c' || b == 'C') {
                    state_reset_samples();
                }
            }
        } else if (ev.kind == PIZZA_INPUT_TOUCH_DOWN) {
            handle_touch(ev.x, ev.y);
        } else if (ev.kind == PIZZA_INPUT_POWER_BTN) {
            g_state.exit_requested = true;
        }
    }
}

// ============================================================================
// 7. Punto de entrada ELF32 (.text.pizza_main, ENTRY(pizza_main))
// ============================================================================
extern "C" __attribute__((section(".text.pizza_main"), used))
int32_t pizza_main(const PizzaApi* api, int32_t argc, const char* const* argv) {
    (void)argc;
    (void)argv;
    if (!api || api->magic != PIZZA_ABI_MAGIC || api->abi_version < PIZZA_ABI_VERSION) {
        return PIZZA_ERR_INVALID;
    }

    const PizzaDisplayApi* disp = bridge::get_display(api);
    const PizzaInputApi*   inp  = bridge::get_input(api);
    if (!disp || !inp) {
        bridge::log_msg(api, PIZZA_LOG_WARN, "Interfaz display o input no disponible");
        return PIZZA_ERR_UNSUPPORTED;
    }

    PizzaAppSurface surf{};
    if (disp->acquire(&surf) != PIZZA_OK || !surf.fb_ptr || !surf.ready) {
        bridge::log_msg(api, PIZZA_LOG_WARN, "Pantalla no inicializada (ejecuta 'disp init' primero)");
        return PIZZA_ERR_NOT_READY;
    }

    disp->set_orientation(static_cast<uint8_t>(PIZZA_ORIENT_0));
    inp->clear();

    state_init();
    g_rx.reset();

    const uint32_t stride_bytes = static_cast<uint32_t>(surf.stride_px) * 2u;
    const uint32_t full_bytes   = static_cast<uint32_t>(cfg::SCREEN_H) * stride_bytes;

    Framebuffer fb{ surf.fb_ptr, static_cast<int32_t>(surf.stride_px) };
    fb.fill_rect(0, 0, cfg::SCREEN_W, cfg::SCREEN_H, cfg::COL_BG);
    render_header_and_plot(disp, fb);
    render_toolbar(disp, fb);
    disp->present(0u, full_bytes);
    g_state.plot_dirty = false;
    g_state.toolbar_dirty = false;

    bridge::log_msg(api, PIZZA_LOG_INFO, "Graficadora USB_rx activa (toca SALIR o envia 'q' para terminar)");

    uint64_t last_frame_ms = api->uptime_ms();

    while (!g_state.exit_requested) {
        // Drenado frecuente para no desbordar la cola de 32 eventos de PIZZA_INPUT_KEY_BYTE
        drain_input(inp);

        uint64_t now = api->uptime_ms();
        if (now - last_frame_ms >= cfg::FRAME_MS) {
            if (g_state.plot_dirty) {
                render_header_and_plot(disp, fb);
                uint32_t dirty_len = static_cast<uint32_t>(cfg::TOOLBAR_Y) * stride_bytes;
                disp->present(0u, dirty_len);
                g_state.plot_dirty = false;
            }
            if (g_state.toolbar_dirty) {
                render_toolbar(disp, fb);
                uint32_t off = static_cast<uint32_t>(cfg::TOOLBAR_Y) * stride_bytes;
                uint32_t len = static_cast<uint32_t>(cfg::SCREEN_H - cfg::TOOLBAR_Y) * stride_bytes;
                disp->present(off, len);
                g_state.toolbar_dirty = false;
            }
            last_frame_ms = now;
        } else {
            api->sleep_ms(2u);
        }
    }

    disp->release();
    bridge::log_msg(api, PIZZA_LOG_INFO, "Graficadora USB_rx cerrada limpiamente");
    return PIZZA_OK;
}