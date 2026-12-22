// ============================================================================
// plotter.cpp — Graficadora en tiempo real por "usb_serial" para pizza-kernel
// Target: ESP32-P4 (riscv32imafc-unknown-none-elf, ILP32F, freestanding C++17)
// ABI:    pizza_api.h v1.0 + pizza_helpers.h + pizza_app.ld (Fase 16B)
//
// Compilación (PowerShell, desde sdk\examples\graficadora):
//   clang++ --target=riscv32-unknown-none-elf -march=rv32imafc -mabi=ilp32f
//     -Os -std=c++17 -ffreestanding -nostdlib -fno-builtin
//     -fno-exceptions -fno-rtti -fno-threadsafe-statics -fuse-ld=lld
//     -I ..\.. -T ..\..\pizza_app.ld plotter.cpp -o plotter
//
// Protocolo binario sobre "usb_serial" (ring RX 4 KiB + ISR 2 KiB):
//   [0xAA] [0x55] [HDR] [CH0_L CH0_H] ... [CH(N-1)_L CH(N-1)_H] [CHK]
//   - HDR: bits 0..2 = N canales (1..4), bits 3..7 = cmd (0=sample, 1=clear)
//   - Valores: int16_t little-endian en centésimas (raw / 100.0, ej. 1234 = 12.34)
//   - CHK: XOR de HDR y payload, XOR 0x5A
// ============================================================================

#include <stddef.h>
#include <stdint.h>
#include "pizza_api.h"
#include "pizza_helpers.h"

// ============================================================================
// 1. Geometría y paleta (Portrait 800x1280 sobre APP_SHADOW_FB estable)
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

static constexpr int32_t MAX_CHANNELS = 4;
static constexpr int32_t HISTORY_LEN  = PLOT_W; // 720 muestras visibles
static constexpr uint32_t FRAME_MS    = 33;     // ~30 FPS máx

static constexpr uint8_t CH_RGB[MAX_CHANNELS][3] = {
    {0, 230, 255},   // CH1: Cian
    {255, 214, 64},  // CH2: Amarillo
    {255, 92, 184},  // CH3: Magenta
    {80, 240, 120},  // CH4: Verde
};

} // namespace cfg

// ============================================================================
// 2. Utilidades freestanding mínimas (sin libc)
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
// 3. Estado global POD en .bss (sin .init_array)
// ============================================================================
struct PlotState {
    int16_t history[cfg::MAX_CHANNELS][cfg::HISTORY_LEN];
    int32_t head;
    int32_t count;
    int32_t active_ch;
    int32_t y_min;
    int32_t y_max;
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
        int32_t pad = span / 10;
        lo -= pad;
        hi += pad;
    }
    g_state.y_min = lo;
    g_state.y_max = hi;
}

// ============================================================================
// 4. Parser FSM binario sobre "usb_serial"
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
    uint8_t n_ch;
    uint8_t cmd;
    uint8_t payload[cfg::MAX_CHANNELS * 2];
    uint8_t payload_len;
    uint8_t payload_pos;
    uint8_t xor_acc;

    void reset() {
        step = WAIT_SYNC1;
        n_ch = 1;
        cmd = 0;
        payload_len = 0;
        payload_pos = 0;
        xor_acc = 0;
    }

    bool feed(uint8_t b) {
        switch (step) {
        case WAIT_SYNC1:
            if (b == 0xAAu) { step = WAIT_SYNC2; return true; }
            return false;

        case WAIT_SYNC2:
            if (b == 0x55u) { step = WAIT_HDR; return true; }
            step = (b == 0xAAu) ? WAIT_SYNC2 : WAIT_SYNC1;
            return (b == 0xAAu);

        case WAIT_HDR:
            n_ch = b & 0x07u;
            cmd  = (b >> 3) & 0x1Fu;
            xor_acc = b;
            if (cmd == 1u) {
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

        case WAIT_PAYLOAD:
            payload[payload_pos++] = b;
            xor_acc ^= b;
            if (payload_pos >= payload_len) step = WAIT_CHK;
            return true;

        case WAIT_CHK:
            if (b == static_cast<uint8_t>(xor_acc ^ 0x5Au)) {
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
        step = WAIT_SYNC1;
        return false;
    }
};

static RxParser g_rx;

// ============================================================================
// 5. Render directo RGB565 en APP_SHADOW_FB (surf.fb_ptr estable)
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
        for (int32_t x = x0; x <= x1; x += step) row[x] = col;
    }

    void draw_vline(int32_t x, int32_t y0, int32_t y1, uint16_t col, int32_t step = 1) const {
        if (x < 0 || x >= cfg::SCREEN_W) return;
        y0 = util::clamp_i32(y0, 0, cfg::SCREEN_H - 1);
        y1 = util::clamp_i32(y1, 0, cfg::SCREEN_H - 1);
        for (int32_t y = y0; y <= y1; y += step) ptr[y * stride + x] = col;
    }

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
    int32_t num = (val - y_min) * (cfg::PLOT_H - 16);
    int32_t py = (cfg::PLOT_Y + cfg::PLOT_H - 8) - (num / span);
    return util::clamp_i32(py, cfg::PLOT_Y + 4, cfg::PLOT_Y + cfg::PLOT_H - 5);
}

static void render_header_and_plot(const PizzaDisplayApi* disp, const Framebuffer& fb) {
    state_update_autoscale();

    const uint16_t col_header = pizza_rgb565(18, 26, 40);
    const uint16_t col_plot   = pizza_rgb565(14, 20, 32);
    const uint16_t col_border = pizza_rgb565(58, 74, 102);
    const uint16_t col_grid   = pizza_rgb565(26, 36, 54);
    const uint16_t col_zero   = pizza_rgb565(74, 94, 128);

    // 1. Header
    fb.fill_rect(0, cfg::HEADER_Y, cfg::SCREEN_W, cfg::HEADER_H, col_header);
    fb.draw_hline(0, cfg::SCREEN_W - 1, cfg::HEADER_H - 1, col_border);

    char line1[64];
    char* p = util::append_str(line1, "USB_SERIAL PLOTTER | PKT:");
    p = util::append_u32(p, g_state.rx_packets);
    if (g_state.rx_errors > 0) {
        p = util::append_str(p, " ERR:");
        p = util::append_u32(p, g_state.rx_errors);
    }
    p = util::append_str(p, g_state.paused ? " [PAUSA]" : " [VIVO]");
    pizza_draw_text(disp, 20, 14, line1, 2, 230, 240, 255);

    int32_t last_idx = (g_state.head + cfg::HISTORY_LEN - 1) % cfg::HISTORY_LEN;
    for (int32_t c = 0; c < g_state.active_ch; ++c) {
        char ch_txt[24];
        char* q = util::append_str(ch_txt, "C");
        q = util::append_u32(q, static_cast<uint32_t>(c + 1));
        q = util::append_str(q, ":");
        if (g_state.count > 0) util::append_fixed2(q, g_state.history[c][last_idx]);
        else util::append_str(q, "---");
        pizza_draw_text(disp, 20 + c * 192, 52, ch_txt, 2,
                        cfg::CH_RGB[c][0], cfg::CH_RGB[c][1], cfg::CH_RGB[c][2]);
    }

    // 2. Fondo, grilla y marco del gráfico
    fb.fill_rect(cfg::PLOT_X, cfg::PLOT_Y, cfg::PLOT_W, cfg::PLOT_H, col_plot);
    for (int32_t i = 1; i < 8; ++i) {
        int32_t gy = cfg::PLOT_Y + (cfg::PLOT_H * i) / 8;
        fb.draw_hline(cfg::PLOT_X + 1, cfg::PLOT_X + cfg::PLOT_W - 2, gy, col_grid, 3);
        int32_t gx = cfg::PLOT_X + (cfg::PLOT_W * i) / 8;
        fb.draw_vline(gx, cfg::PLOT_Y + 1, cfg::PLOT_Y + cfg::PLOT_H - 2, col_grid, 3);
    }
    if (g_state.y_min <= 0 && g_state.y_max >= 0) {
        int32_t zy = map_value_to_y(0, g_state.y_min, g_state.y_max);
        fb.draw_hline(cfg::PLOT_X + 1, cfg::PLOT_X + cfg::PLOT_W - 2, zy, col_zero, 1);
    }
    fb.draw_hline(cfg::PLOT_X, cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y, col_border);
    fb.draw_hline(cfg::PLOT_X, cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y + cfg::PLOT_H - 1, col_border);
    fb.draw_vline(cfg::PLOT_X, cfg::PLOT_Y, cfg::PLOT_Y + cfg::PLOT_H - 1, col_border);
    fb.draw_vline(cfg::PLOT_X + cfg::PLOT_W - 1, cfg::PLOT_Y, cfg::PLOT_Y + cfg::PLOT_H - 1, col_border);

    // 3. Curvas
    if (g_state.count >= 2) {
        int32_t start = (g_state.count < cfg::HISTORY_LEN) ? 0 : g_state.head;
        int32_t x_offset = cfg::PLOT_X + (cfg::PLOT_W - g_state.count);
        for (int32_t c = 0; c < g_state.active_ch; ++c) {
            uint16_t col = pizza_rgb565(cfg::CH_RGB[c][0], cfg::CH_RGB[c][1], cfg::CH_RGB[c][2]);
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
        pizza_draw_text(disp, cfg::PLOT_X + 120, cfg::PLOT_Y + cfg::PLOT_H / 2 - 12,
                        "Esperando datos por usb_serial...", 2, 140, 160, 190);
    }

    // 4. Etiquetas Y
    char lbl[24];
    util::append_fixed2(util::append_str(lbl, "MAX "), g_state.y_max);
    pizza_draw_text(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + 10, lbl, 2, 160, 180, 210);

    util::append_fixed2(util::append_str(lbl, "MID "), (g_state.y_min + g_state.y_max) / 2);
    pizza_draw_text(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + cfg::PLOT_H / 2 - 8, lbl, 2, 120, 140, 170);

    util::append_fixed2(util::append_str(lbl, "MIN "), g_state.y_min);
    pizza_draw_text(disp, cfg::PLOT_X + 10, cfg::PLOT_Y + cfg::PLOT_H - 28, lbl, 2, 160, 180, 210);
}

static void render_toolbar(const PizzaDisplayApi* disp, const Framebuffer& fb) {
    fb.fill_rect(0, cfg::TOOLBAR_Y, cfg::SCREEN_W, cfg::SCREEN_H - cfg::TOOLBAR_Y, pizza_rgb565(10, 14, 22));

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
                     pizza_rgb565(btns[i].r, btns[i].g, btns[i].b));
        pizza_draw_text(disp, btns[i].x + 22, cfg::TOOLBAR_Y + 64,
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

// ============================================================================
// 6. Drenado de bloques RX desde "usb_serial" + eventos táctiles/POWER
// ============================================================================
static void drain_usb_serial(const PizzaDeviceApi* dev, int32_t usb_h) {
    uint8_t rx_buf[256];
    for (int rounds = 0; rounds < 8; ++rounds) {
        int32_t n = dev->dev_read(usb_h, rx_buf, sizeof(rx_buf));
        if (n <= 0) break;
        for (int32_t i = 0; i < n; ++i) {
            uint8_t b = rx_buf[i];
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
        }
    }
}

static void drain_input(const PizzaInputApi* inp) {
    PizzaInputEvent ev;
    while (inp->poll(&ev) > 0) {
        if (ev.kind == PIZZA_INPUT_TOUCH_DOWN) {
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

    const PizzaDisplayApi* disp = pizza_get_display(api);
    const PizzaInputApi*   inp  = pizza_get_input(api);
    const PizzaDeviceApi*  dev  = pizza_get_device(api);
    if (!disp || !inp || !dev) {
        pizza_log(api, PIZZA_LOG_WARN, "plotter", "Interfaz display/input/device no disponible");
        return PIZZA_ERR_UNSUPPORTED;
    }

    PizzaAppSurface surf{};
    if (disp->acquire(&surf) != PIZZA_OK || !surf.fb_ptr || !surf.ready) {
        pizza_log(api, PIZZA_LOG_WARN, "plotter", "Pantalla no inicializada (ejecuta 'disp init')");
        return PIZZA_ERR_NOT_READY;
    }

    int32_t usb_h = pizza_usb_serial_open(dev);
    if (usb_h < 0) {
        pizza_log(api, PIZZA_LOG_WARN, "plotter", "No se pudo abrir dispositivo 'usb_serial'");
        disp->release();
        return usb_h;
    }
    pizza_usb_serial_flush(dev, usb_h);

    disp->set_orientation(static_cast<uint8_t>(PIZZA_ORIENT_0));
    inp->clear();

    state_init();
    g_rx.reset();

    const uint32_t stride_bytes = static_cast<uint32_t>(surf.stride_px) * 2u;
    const uint32_t full_bytes   = static_cast<uint32_t>(cfg::SCREEN_H) * stride_bytes;

    Framebuffer fb{ surf.fb_ptr, static_cast<int32_t>(surf.stride_px) };
    fb.fill_rect(0, 0, cfg::SCREEN_W, cfg::SCREEN_H, pizza_rgb565(10, 14, 22));
    render_header_and_plot(disp, fb);
    render_toolbar(disp, fb);
    disp->present(0u, full_bytes);
    g_state.plot_dirty = false;
    g_state.toolbar_dirty = false;

    pizza_log(api, PIZZA_LOG_INFO, "plotter", "Graficadora usb_serial activa (SALIR o 'q' para terminar)");

    uint64_t last_frame_ms = api->uptime_ms();

    while (!g_state.exit_requested) {
        drain_usb_serial(dev, usb_h);
        drain_input(inp);

        uint64_t now = api->uptime_ms();
        if (now - last_frame_ms >= cfg::FRAME_MS) {
            if (g_state.plot_dirty) {
                render_header_and_plot(disp, fb);
                disp->present(0u, static_cast<uint32_t>(cfg::TOOLBAR_Y) * stride_bytes);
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
            api->sleep_ms(5u);
        }
    }

    dev->dev_close(usb_h);
    disp->release();
    pizza_log(api, PIZZA_LOG_INFO, "plotter", "Graficadora usb_serial cerrada limpiamente");
    return PIZZA_OK;
}