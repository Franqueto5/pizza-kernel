/*
 * pizza_helpers.h — Helpers opcionales header-only (C99/C11/C++17 freestanding)
 *                   sobre pizza_api.h v1.0 para binarios /bin de pizza-kernel.
 *
 * No modifica el ABI: solo encapsula boilerplate repetitivo (logs, texto,
 * doble buffer ping-pong, I2C, GPIO y dispositivo de streaming "usb_serial").
 */

#ifndef PIZZA_HELPERS_H
#define PIZZA_HELPERS_H

#include "pizza_api.h"

/* IOCTLs del dispositivo "usb_serial" (ring RX 4 KiB + TX crudo sin pasar por EventBus) */
#define PIZZA_IOCTL_USB_SERIAL_AVAILABLE  0x01u /* arg = uint32_t LE (bytes pendientes en RX) */
#define PIZZA_IOCTL_USB_SERIAL_FLUSH      0x02u /* arg = NULL (descarta buffer RX pendiente) */

/* IOCTLs del dispositivo "uart1" / RS-485 (EXPERIMENTAL, desconectado por defecto en kernel) */
#define PIZZA_IOCTL_UART_AVAILABLE        0x01u /* arg = uint32_t LE (1 si hay RX, 0 si no) */
#define PIZZA_IOCTL_UART_FLUSH            0x02u /* arg = NULL (descarta FIFO RX HW) */
#define PIZZA_IOCTL_UART_CONFIG           0x03u /* arg = [baud_le:4, data_bits(5..8), parity(0..2), stop(1..3)] */
#define PIZZA_IOCTL_UART_SET_DE_RE        0x04u /* arg = [gpio_pin | 0xFF=deshabilitar DE/RE RS-485] */
#define PIZZA_UART_PARITY_NONE            0u
#define PIZZA_UART_PARITY_EVEN            1u
#define PIZZA_UART_PARITY_ODD             2u
#define PIZZA_UART_STOP_1                 1u
#define PIZZA_UART_STOP_2                 2u
#define PIZZA_UART_STOP_1P5               3u

#ifdef __cplusplus
extern "C" {
#endif

static inline size_t pizza_strlen(const char *s) {
    size_t n = 0u;
    while (s && s[n] != '\0') {
        ++n;
    }
    return n;
}

static inline uint16_t pizza_rgb565(uint8_t r, uint8_t g, uint8_t b) {
    return (uint16_t)((((uint16_t)r & 0xF8u) << 8) |
                      (((uint16_t)g & 0xFCu) << 3) |
                      ((uint16_t)b >> 3));
}

/* ---- Consultas tipadas de sub-interfaces ---- */

static inline const PizzaDisplayApi *pizza_get_display(const PizzaApi *api) {
    return (const PizzaDisplayApi *)api->query_interface(PIZZA_IFACE_DISPLAY, 1u);
}

static inline const PizzaDisplayApi *pizza_display_v2(const PizzaApi *api) {
    return (const PizzaDisplayApi *)api->query_interface(PIZZA_IFACE_DISPLAY, 2u);
}

static inline int32_t pizza_present_rect(const PizzaDisplayApi *disp,
                                         int32_t x, int32_t y, int32_t w, int32_t h) {
    if (!disp || disp->version < 2u || !disp->present_rect) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return disp->present_rect(x, y, w, h);
}

static inline int32_t pizza_draw_text_bg(const PizzaDisplayApi *disp,
                                         int32_t x, int32_t y, const char *text,
                                         int32_t scale, uint16_t fg_rgb565, uint16_t bg_rgb565) {
    if (!disp || disp->version < 2u || !disp->draw_text_bg) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    if (!text) return PIZZA_ERR_INVALID;
    return disp->draw_text_bg(x, y, (const uint8_t *)text, pizza_strlen(text),
                              scale, fg_rgb565, bg_rgb565);
}

static inline int32_t pizza_measure_text(const PizzaDisplayApi *disp,
                                         const char *text, int32_t scale,
                                         int32_t *out_w, int32_t *out_h) {
    if (!disp || disp->version < 2u || !disp->measure_text) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    if (!text) return PIZZA_ERR_INVALID;
    return disp->measure_text((const uint8_t *)text, pizza_strlen(text), scale, out_w, out_h);
}

static inline int32_t pizza_blit_rgb565(const PizzaDisplayApi *disp,
                                        int32_t dst_x, int32_t dst_y, int32_t w, int32_t h,
                                        const uint16_t *src, uint32_t src_stride_px) {
    if (!disp || disp->version < 2u || !disp->blit_rgb565) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return disp->blit_rgb565(dst_x, dst_y, w, h, src, src_stride_px);
}

static inline const PizzaDisplayApi *pizza_display_v3(const PizzaApi *api) {
    return (const PizzaDisplayApi *)api->query_interface(PIZZA_IFACE_DISPLAY, 3u);
}

static inline int32_t pizza_blit_rgb565_scaled(const PizzaDisplayApi *disp,
                                               int32_t dst_x, int32_t dst_y,
                                               int32_t dst_w, int32_t dst_h,
                                               const uint16_t *src,
                                               uint16_t src_w, uint16_t src_h,
                                               uint16_t src_stride_px) {
    if (!disp || disp->version < 3u || !disp->blit_rgb565_scaled) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return disp->blit_rgb565_scaled(dst_x, dst_y, dst_w, dst_h, src, src_w, src_h, src_stride_px);
}

static inline int32_t pizza_present_scaled_rgb565(const PizzaDisplayApi *disp,
                                                  const uint16_t *src,
                                                  uint16_t src_w, uint16_t src_h,
                                                  uint16_t src_stride_px,
                                                  uint32_t flags) {
    if (!disp || disp->version < 3u || !disp->present_scaled_rgb565) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return disp->present_scaled_rgb565(src, src_w, src_h, src_stride_px, flags);
}

static inline const PizzaInputApi *pizza_get_input(const PizzaApi *api) {
    return (const PizzaInputApi *)api->query_interface(PIZZA_IFACE_INPUT, 1u);
}

static inline const PizzaFsApi *pizza_get_fs(const PizzaApi *api) {
    return (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 1u);
}

static inline const PizzaFsApi *pizza_fs_v2(const PizzaApi *api) {
    return (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 2u);
}

static inline int32_t pizza_fs_rename(const PizzaFsApi *fs, const char *src, const char *dst) {
    if (!fs || fs->version < 2u || !fs->rename || !src || !dst) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return fs->rename((const uint8_t *)src, pizza_strlen(src), (const uint8_t *)dst, pizza_strlen(dst));
}

static inline const PizzaFsApi *pizza_fs_v3(const PizzaApi *api) {
    return (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 3u);
}

static inline int32_t pizza_fs_mkdir(const PizzaFsApi *fs, const char *path) {
    if (!fs || fs->version < 3u || !fs->mkdir || !path) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return fs->mkdir((const uint8_t *)path, pizza_strlen(path));
}

static inline const PizzaTelemetryApi *pizza_get_telemetry(const PizzaApi *api) {
    return (const PizzaTelemetryApi *)api->query_interface(PIZZA_IFACE_TELEMETRY, 1u);
}

static inline const PizzaTelemetryApi *pizza_get_telemetry_v2(const PizzaApi *api) {
    return (const PizzaTelemetryApi *)api->query_interface(PIZZA_IFACE_TELEMETRY, 2u);
}

static inline int32_t pizza_rtc_set(
    const PizzaApi *api,
    uint16_t year,
    uint8_t month,
    uint8_t day,
    uint8_t hour,
    uint8_t min,
    uint8_t sec
) {
    const PizzaTelemetryApi *t = pizza_get_telemetry_v2(api);
    if (!t || !t->rtc_set) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return t->rtc_set(year, month, day, hour, min, sec);
}

static inline const PizzaAudioApi *pizza_get_audio(const PizzaApi *api) {
    return (const PizzaAudioApi *)api->query_interface(PIZZA_IFACE_AUDIO, 1u);
}

static inline const PizzaAudioApi *pizza_audio_v2(const PizzaApi *api) {
    return (const PizzaAudioApi *)api->query_interface(PIZZA_IFACE_AUDIO, 2u);
}

static inline int32_t pizza_audio_pcm_open(const PizzaAudioApi *aud,
                                           uint32_t sample_rate_hz,
                                           uint8_t channels,
                                           uint8_t bits) {
    if (!aud || aud->version < 2u || !aud->pcm_open) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return aud->pcm_open(sample_rate_hz, channels, bits);
}

static inline int32_t pizza_audio_pcm_write(const PizzaAudioApi *aud,
                                            const void *data,
                                            size_t data_len) {
    if (!aud || aud->version < 2u || !aud->pcm_write) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return aud->pcm_write((const uint8_t *)data, data_len);
}

static inline int32_t pizza_audio_pcm_queued(const PizzaAudioApi *aud) {
    if (!aud || aud->version < 2u || !aud->pcm_queued) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return aud->pcm_queued();
}

static inline int32_t pizza_audio_pcm_close(const PizzaAudioApi *aud) {
    if (!aud || aud->version < 2u || !aud->pcm_close) {
        return PIZZA_ERR_UNSUPPORTED;
    }
    return aud->pcm_close();
}

static inline const PizzaSmpApi *pizza_get_smp(const PizzaApi *api) {
    return (const PizzaSmpApi *)api->query_interface(PIZZA_IFACE_SMP, 1u);
}

static inline const PizzaDeviceApi *pizza_get_device(const PizzaApi *api) {
    return (const PizzaDeviceApi *)api->query_interface(PIZZA_IFACE_DEVICE, 1u);
}

static inline const PizzaNetApi *pizza_get_net(const PizzaApi *api) {
    return (const PizzaNetApi *)api->query_interface(PIZZA_IFACE_NET, 1u);
}

/* ---- Logging y Display (con swap seguro de doble buffer) ---- */

static inline int32_t pizza_log(const PizzaApi *api, uint32_t level,
                                const char *tag, const char *msg) {
    if (!api || !api->log_write || !tag || !msg) return PIZZA_ERR_INVALID;
    api->log_write(level,
                   (const uint8_t *)tag, pizza_strlen(tag),
                   (const uint8_t *)msg, pizza_strlen(msg));
    return PIZZA_OK;
}

static inline int32_t pizza_draw_text(const PizzaDisplayApi *disp,
                                      int32_t x, int32_t y, const char *text,
                                      int32_t scale, uint8_t r, uint8_t g, uint8_t b) {
    if (!disp || !disp->draw_text || !text) return PIZZA_ERR_INVALID;
    return disp->draw_text(x, y, (const uint8_t *)text, pizza_strlen(text),
                           scale, r, g, b);
}

/*
 * Presenta el backbuffer actual y actualiza `surf->fb_ptr` al nuevo backbuffer
 * tras el ping-pong hardware (FB0 <-> FB1). Evita escribir en el frontbuffer por error.
 */
static inline int32_t pizza_present_and_swap(const PizzaDisplayApi *disp,
                                             PizzaAppSurface *surf,
                                             uint32_t dirty_offset,
                                             uint32_t dirty_len) {
    int32_t rc;
    if (!disp || !disp->present || !disp->surface || !surf) return PIZZA_ERR_INVALID;
    rc = disp->present(dirty_offset, dirty_len);
    if (rc != PIZZA_OK) return rc;
    return disp->surface(surf);
}

/* ---- Dispositivos: I2C ("i2c0", "i2c1") ---- */

static inline int32_t pizza_dev_open_cstr(const PizzaDeviceApi *dev, const char *name) {
    if (!dev || !dev->dev_open || !name) return PIZZA_ERR_INVALID;
    return dev->dev_open((const uint8_t *)name, pizza_strlen(name));
}

static inline int32_t pizza_i2c_write(const PizzaDeviceApi *dev, int32_t handle,
                                      uint8_t addr_7bit, const uint8_t *tx, size_t tx_len) {
    uint8_t buf[32];
    size_t i;
    if (!dev || !dev->dev_ioctl || tx_len > 31u) return PIZZA_ERR_INVALID;
    buf[0] = addr_7bit;
    for (i = 0u; i < tx_len; ++i) buf[1u + i] = tx[i];
    return dev->dev_ioctl(handle, PIZZA_IOCTL_I2C_WRITE, buf, 1u + tx_len);
}

static inline int32_t pizza_i2c_write_read(const PizzaDeviceApi *dev, int32_t handle,
                                           uint8_t addr_7bit,
                                           const uint8_t *tx, size_t tx_len,
                                           uint8_t *rx, size_t rx_len) {
    uint8_t buf[35];
    size_t i, payload_len;
    int32_t rc;
    if (!dev || !dev->dev_ioctl || tx_len == 0u || tx_len > 30u ||
        rx_len == 0u || rx_len > 32u || !tx || !rx) {
        return PIZZA_ERR_INVALID;
    }
    payload_len = (tx_len > rx_len) ? tx_len : rx_len;
    buf[0] = addr_7bit;
    buf[1] = (uint8_t)tx_len;
    buf[2] = (uint8_t)rx_len;
    for (i = 0u; i < tx_len; ++i) buf[3u + i] = tx[i];
    rc = dev->dev_ioctl(handle, PIZZA_IOCTL_I2C_WRITE_READ, buf, 3u + payload_len);
    if (rc == PIZZA_OK) {
        for (i = 0u; i < rx_len; ++i) rx[i] = buf[3u + i];
    }
    return rc;
}

static inline int32_t pizza_i2c_scan(const PizzaDeviceApi *dev, int32_t handle,
                                     uint8_t *out_addrs, size_t max_addrs) {
    if (!dev || !dev->dev_ioctl || !out_addrs) return PIZZA_ERR_INVALID;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_I2C_SCAN, out_addrs, max_addrs);
}

/* ---- Dispositivos: GPIO ("gpio") ---- */

static inline int32_t pizza_gpio_config(const PizzaDeviceApi *dev, int32_t handle,
                                        uint8_t pin, uint8_t is_output, uint8_t pull) {
    uint8_t arg[3];
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    arg[0] = pin;
    arg[1] = is_output ? 1u : 0u;
    arg[2] = pull;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_GPIO_CONFIG, arg, sizeof(arg));
}

static inline int32_t pizza_gpio_write(const PizzaDeviceApi *dev, int32_t handle,
                                       uint8_t pin, uint8_t high) {
    uint8_t arg[2];
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    arg[0] = pin;
    arg[1] = high ? 1u : 0u;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_GPIO_WRITE, arg, sizeof(arg));
}

static inline int32_t pizza_gpio_read(const PizzaDeviceApi *dev, int32_t handle, uint8_t pin) {
    uint8_t arg[2];
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    arg[0] = pin;
    arg[1] = 0u;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_GPIO_READ, arg, sizeof(arg));
}

/* ---- Dispositivos: Streaming USB Serial ("usb_serial") ---- */

static inline int32_t pizza_usb_serial_open(const PizzaDeviceApi *dev) {
    return pizza_dev_open_cstr(dev, "usb_serial");
}

static inline int32_t pizza_usb_serial_available(const PizzaDeviceApi *dev, int32_t handle,
                                                 uint32_t *out_bytes) {
    uint8_t arg[4];
    int32_t rc;
    if (!dev || !dev->dev_ioctl || !out_bytes) return PIZZA_ERR_INVALID;
    rc = dev->dev_ioctl(handle, PIZZA_IOCTL_USB_SERIAL_AVAILABLE, arg, 4u);
    if (rc == PIZZA_OK) {
        *out_bytes = (uint32_t)arg[0] |
                     ((uint32_t)arg[1] << 8) |
                     ((uint32_t)arg[2] << 16) |
                     ((uint32_t)arg[3] << 24);
    }
    return rc;
}

static inline int32_t pizza_usb_serial_flush(const PizzaDeviceApi *dev, int32_t handle) {
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_USB_SERIAL_FLUSH, (uint8_t *)0, 0u);
}

/* ---- Dispositivos: UART1 / RS-485 ("uart1", EXPERIMENTAL / desconectado por defecto) ---- */

static inline int32_t pizza_uart1_open(const PizzaDeviceApi *dev) {
    return pizza_dev_open_cstr(dev, "uart1");
}

static inline int32_t pizza_uart1_config(const PizzaDeviceApi *dev, int32_t handle,
                                         uint32_t baud, uint8_t data_bits,
                                         uint8_t parity, uint8_t stop_bits) {
    uint8_t arg[7];
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    arg[0] = (uint8_t)(baud & 0xFFu);
    arg[1] = (uint8_t)((baud >> 8) & 0xFFu);
    arg[2] = (uint8_t)((baud >> 16) & 0xFFu);
    arg[3] = (uint8_t)((baud >> 24) & 0xFFu);
    arg[4] = data_bits;
    arg[5] = parity;
    arg[6] = stop_bits;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_UART_CONFIG, arg, 7u);
}

static inline int32_t pizza_uart1_set_de_re(const PizzaDeviceApi *dev, int32_t handle,
                                            uint8_t de_re_pin) {
    uint8_t arg[1];
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    arg[0] = de_re_pin;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_UART_SET_DE_RE, arg, 1u);
}

static inline int32_t pizza_uart1_available(const PizzaDeviceApi *dev, int32_t handle,
                                            uint32_t *out_ready) {
    uint8_t arg[4];
    int32_t rc;
    if (!dev || !dev->dev_ioctl || !out_ready) return PIZZA_ERR_INVALID;
    rc = dev->dev_ioctl(handle, PIZZA_IOCTL_UART_AVAILABLE, arg, 4u);
    if (rc >= 0) {
        *out_ready = (uint32_t)arg[0] |
                     ((uint32_t)arg[1] << 8) |
                     ((uint32_t)arg[2] << 16) |
                     ((uint32_t)arg[3] << 24);
    }
    return rc;
}

static inline int32_t pizza_uart1_flush(const PizzaDeviceApi *dev, int32_t handle) {
    if (!dev || !dev->dev_ioctl) return PIZZA_ERR_INVALID;
    return dev->dev_ioctl(handle, PIZZA_IOCTL_UART_FLUSH, (uint8_t *)0, 0u);
}

/* ---- Red: Sockets TCP/UDP (IFACE_NET v2) ---- */

static inline const PizzaNetApi *pizza_net_v2(const PizzaApi *api) {
    if (!api || !api->query_interface) return (const PizzaNetApi *)0;
    return (const PizzaNetApi *)api->query_interface(PIZZA_IFACE_NET, 2u);
}

static inline int32_t pizza_tcp_connect(const PizzaNetApi *net, const uint8_t ip[4],
                                        uint16_t port, uint32_t timeout_ms) {
    if (!net || net->version < 2u || !net->tcp_connect || !ip) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_connect(ip, port, timeout_ms);
}

static inline int32_t pizza_tcp_send(const PizzaNetApi *net, int32_t sock,
                                     const uint8_t *data, size_t len) {
    if (!net || net->version < 2u || !net->tcp_send) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_send(sock, data, len);
}

static inline int32_t pizza_tcp_recv(const PizzaNetApi *net, int32_t sock,
                                     uint8_t *out, size_t len) {
    if (!net || net->version < 2u || !net->tcp_recv) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_recv(sock, out, len);
}

static inline int32_t pizza_tcp_close(const PizzaNetApi *net, int32_t sock) {
    if (!net || net->version < 2u || !net->tcp_close) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_close(sock);
}

static inline int32_t pizza_tcp_state(const PizzaNetApi *net, int32_t sock) {
    if (!net || net->version < 2u || !net->tcp_state) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_state(sock);
}

static inline int32_t pizza_udp_open(const PizzaNetApi *net, uint16_t local_port) {
    if (!net || net->version < 2u || !net->udp_open) return PIZZA_ERR_UNSUPPORTED;
    return net->udp_open(local_port);
}

static inline int32_t pizza_udp_send_to(const PizzaNetApi *net, int32_t sock,
                                        const uint8_t ip[4], uint16_t port,
                                        const uint8_t *data, size_t len) {
    if (!net || net->version < 2u || !net->udp_send_to || !ip) return PIZZA_ERR_UNSUPPORTED;
    return net->udp_send_to(sock, ip, port, data, len);
}

static inline int32_t pizza_udp_recv_from(const PizzaNetApi *net, int32_t sock,
                                          uint8_t *out, size_t len,
                                          uint8_t out_ip[4], uint16_t *out_port) {
    if (!net || net->version < 2u || !net->udp_recv_from) return PIZZA_ERR_UNSUPPORTED;
    return net->udp_recv_from(sock, out, len, out_ip, out_port);
}

static inline int32_t pizza_udp_close(const PizzaNetApi *net, int32_t sock) {
    if (!net || net->version < 2u || !net->udp_close) return PIZZA_ERR_UNSUPPORTED;
    return net->udp_close(sock);
}

/* ---- Red: Servidor TCP (IFACE_NET v3) ---- */

static inline const PizzaNetApi *pizza_net_v3(const PizzaApi *api) {
    if (!api || !api->query_interface) return (const PizzaNetApi *)0;
    return (const PizzaNetApi *)api->query_interface(PIZZA_IFACE_NET, 3u);
}

static inline int32_t pizza_tcp_listen(const PizzaNetApi *net, uint16_t local_port) {
    if (!net || net->version < 3u || !net->tcp_listen) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_listen(local_port);
}

static inline int32_t pizza_tcp_accept(const PizzaNetApi *net, int32_t listener,
                                       uint8_t out_ip[4], uint16_t *out_port) {
    if (!net || net->version < 3u || !net->tcp_accept) return PIZZA_ERR_UNSUPPORTED;
    return net->tcp_accept(listener, out_ip, out_port);
}

/* ---- Kit Freestanding (#4): Formateo sin libc (32-bit, sin __divdi3) ---- */

static inline size_t pizza_fmt_u32(char *out, size_t cap, uint32_t v) {
    char tmp[10];
    size_t n = 0u, i = 0u;
    if (!out || cap == 0u) return 0u;
    do {
        tmp[n++] = (char)('0' + (v % 10u));
        v /= 10u;
    } while (v != 0u);
    while (n > 0u && i + 1u < cap) {
        out[i++] = tmp[--n];
    }
    out[i] = '\0';
    return i;
}

static inline size_t pizza_fmt_i32(char *out, size_t cap, int32_t v) {
    size_t pos = 0u;
    uint32_t mag;
    if (!out || cap == 0u) return 0u;
    if (v < 0) {
        if (pos + 1u < cap) out[pos++] = '-';
        mag = (uint32_t)(-(v + 1)) + 1u;
    } else {
        mag = (uint32_t)v;
    }
    pos += pizza_fmt_u32(out + pos, cap - pos, mag);
    return pos;
}

/* Formatea valor entero escalado: ej. val=-42, scale=100, decimals=2 -> "-0.42" */
static inline size_t pizza_fmt_fixed(char *out, size_t cap, int32_t val,
                                     uint32_t scale, uint8_t decimals) {
    size_t pos = 0u;
    uint32_t mag, whole, frac;
    char fbuf[10];
    uint8_t d;
    if (!out || cap == 0u || scale == 0u) return 0u;
    if (val < 0) {
        if (pos + 1u < cap) out[pos++] = '-';
        mag = (uint32_t)(-(val + 1)) + 1u;
    } else {
        mag = (uint32_t)val;
    }
    whole = mag / scale;
    frac = mag % scale;
    pos += pizza_fmt_u32(out + pos, cap - pos, whole);
    if (decimals > 0u && pos + 1u < cap) {
        if (decimals > 9u) decimals = 9u;
        out[pos++] = '.';
        for (d = decimals; d > 0u; --d) {
            fbuf[d - 1u] = (char)('0' + (frac % 10u));
            frac /= 10u;
        }
        for (d = 0u; d < decimals && pos + 1u < cap; ++d) {
            out[pos++] = fbuf[d];
        }
    }
    out[pos] = '\0';
    return pos;
}

static inline size_t pizza_fmt_ipv4(char *out, size_t cap, const uint8_t ip[4]) {
    size_t pos = 0u;
    int i;
    if (!out || cap == 0u || !ip) return 0u;
    for (i = 0; i < 4; ++i) {
        if (i > 0 && pos + 1u < cap) out[pos++] = '.';
        pos += pizza_fmt_u32(out + pos, cap - pos, (uint32_t)ip[i]);
    }
    out[pos] = '\0';
    return pos;
}

/* ---- Kit Freestanding (#4): Primitivas 2D RGB565 sobre PizzaAppSurface ---- */

static inline int32_t pizza_fb_width(const PizzaAppSurface *s) {
    if (!s) return 0;
    return (s->orientation == 1u || s->orientation == 3u) ? (int32_t)s->height : (int32_t)s->width;
}

static inline int32_t pizza_fb_height(const PizzaAppSurface *s) {
    if (!s) return 0;
    return (s->orientation == 1u || s->orientation == 3u) ? (int32_t)s->width : (int32_t)s->height;
}

static inline void pizza_fb_put_pixel(const PizzaAppSurface *s, int32_t x, int32_t y, uint16_t color) {
    int32_t lw, lh, px, py;
    if (!s || !s->fb_ptr || x < 0 || y < 0) return;
    lw = pizza_fb_width(s);
    lh = pizza_fb_height(s);
    if (x >= lw || y >= lh) return;
    switch (s->orientation) {
        case 1u: px = (int32_t)s->width - 1 - y;  py = x; break;
        case 2u: px = (int32_t)s->width - 1 - x;  py = (int32_t)s->height - 1 - y; break;
        case 3u: px = y;                          py = (int32_t)s->height - 1 - x; break;
        default: px = x;                          py = y; break;
    }
    s->fb_ptr[(size_t)py * (size_t)s->stride_px + (size_t)px] = color;
}

static inline void pizza_fb_fill_rect(const PizzaAppSurface *s, int32_t x, int32_t y,
                                      int32_t w, int32_t h, uint16_t color) {
    int32_t lw, lh, x0, y0, x1, y1, cx, cy;
    if (!s || !s->fb_ptr || w <= 0 || h <= 0) return;
    lw = pizza_fb_width(s);
    lh = pizza_fb_height(s);
    x0 = x < 0 ? 0 : x;
    y0 = y < 0 ? 0 : y;
    x1 = (x + w) > lw ? lw : (x + w);
    y1 = (y + h) > lh ? lh : (y + h);
    for (cy = y0; cy < y1; ++cy) {
        for (cx = x0; cx < x1; ++cx) {
            pizza_fb_put_pixel(s, cx, cy, color);
        }
    }
}

static inline void pizza_fb_draw_rect(const PizzaAppSurface *s, int32_t x, int32_t y,
                                      int32_t w, int32_t h, uint16_t color) {
    if (w <= 0 || h <= 0) return;
    pizza_fb_fill_rect(s, x, y, w, 1, color);
    pizza_fb_fill_rect(s, x, y + h - 1, w, 1, color);
    pizza_fb_fill_rect(s, x, y, 1, h, color);
    pizza_fb_fill_rect(s, x + w - 1, y, 1, h, color);
}

static inline void pizza_fb_draw_line(const PizzaAppSurface *s, int32_t x0, int32_t y0,
                                      int32_t x1, int32_t y1, uint16_t color) {
    int32_t dx = x1 >= x0 ? (x1 - x0) : (x0 - x1);
    int32_t dy = y1 >= y0 ? (y1 - y0) : (y0 - y1);
    int32_t sx = x0 < x1 ? 1 : -1;
    int32_t sy = y0 < y1 ? 1 : -1;
    int32_t err = dx - dy;
    for (;;) {
        pizza_fb_put_pixel(s, x0, y0, color);
        if (x0 == x1 && y0 == y1) break;
        {
            int32_t e2 = err * 2;
            if (e2 > -dy) { err -= dy; x0 += sx; }
            if (e2 <  dx) { err += dx; y0 += sy; }
        }
    }
}

static inline void pizza_fb_draw_hline_dashed(const PizzaAppSurface *s,
                                              int32_t x, int32_t y, int32_t w,
                                              int32_t dash_on, int32_t dash_off,
                                              uint16_t color) {
    int32_t i, period;
    if (!s || !s->fb_ptr || w <= 0 || dash_on <= 0) return;
    if (dash_off <= 0) {
        pizza_fb_fill_rect(s, x, y, w, 1, color);
        return;
    }
    period = dash_on + dash_off;
    for (i = 0; i < w; ++i) {
        if ((i % period) < dash_on) {
            pizza_fb_put_pixel(s, x + i, y, color);
        }
    }
}

static inline void pizza_fb_fill_circle(const PizzaAppSurface *s,
                                        int32_t cx, int32_t cy, int32_t r,
                                        uint16_t color) {
    int32_t x, y, err;
    if (!s || !s->fb_ptr || r < 0) return;
    if (r == 0) {
        pizza_fb_put_pixel(s, cx, cy, color);
        return;
    }
    x = r;
    y = 0;
    err = 1 - r;
    while (x >= y) {
        pizza_fb_fill_rect(s, cx - x, cy + y, 2 * x + 1, 1, color);
        pizza_fb_fill_rect(s, cx - x, cy - y, 2 * x + 1, 1, color);
        pizza_fb_fill_rect(s, cx - y, cy + x, 2 * y + 1, 1, color);
        pizza_fb_fill_rect(s, cx - y, cy - x, 2 * y + 1, 1, color);
        ++y;
        if (err < 0) {
            err += 2 * y + 1;
        } else {
            --x;
            err += 2 * (y - x) + 1;
        }
    }
}

static inline void pizza_fb_draw_line_thick(const PizzaAppSurface *s,
                                            int32_t x0, int32_t y0,
                                            int32_t x1, int32_t y1,
                                            int32_t thickness, uint16_t color) {
    int32_t dx, dy, sx, sy, err, rad;
    if (!s || !s->fb_ptr || thickness <= 0) return;
    if (thickness == 1) {
        pizza_fb_draw_line(s, x0, y0, x1, y1, color);
        return;
    }
    dx = x1 >= x0 ? (x1 - x0) : (x0 - x1);
    dy = y1 >= y0 ? (y1 - y0) : (y0 - y1);
    sx = x0 < x1 ? 1 : -1;
    sy = y0 < y1 ? 1 : -1;
    err = dx - dy;
    rad = thickness / 2;
    for (;;) {
        if (thickness <= 3) {
            pizza_fb_fill_rect(s, x0 - rad, y0 - rad, thickness, thickness, color);
        } else {
            pizza_fb_fill_circle(s, x0, y0, rad, color);
        }
        if (x0 == x1 && y0 == y1) break;
        {
            int32_t e2 = err * 2;
            if (e2 > -dy) { err -= dy; x0 += sx; }
            if (e2 <  dx) { err += dx; y0 += sy; }
        }
    }
}

static inline void pizza_fb_fill_round_rect(const PizzaAppSurface *s,
                                            int32_t x, int32_t y,
                                            int32_t w, int32_t h,
                                            int32_t r, uint16_t color) {
    int32_t max_r, cx0, cx1, cy0, cy1, ox, oy, err;
    if (!s || !s->fb_ptr || w <= 0 || h <= 0) return;
    if (r <= 0) {
        pizza_fb_fill_rect(s, x, y, w, h, color);
        return;
    }
    max_r = (w < h ? w : h) / 2;
    if (r > max_r) r = max_r;
    /* Banda central completa */
    if (h > 2 * r) {
        pizza_fb_fill_rect(s, x, y + r, w, h - 2 * r, color);
    }
    /* Tapas superior e inferior con esquinas redondeadas por algoritmo midpoint */
    cx0 = x + r;
    cx1 = x + w - 1 - r;
    cy0 = y + r;
    cy1 = y + h - 1 - r;
    ox = r;
    oy = 0;
    err = 1 - r;
    while (ox >= oy) {
        int32_t span_a = (cx1 - cx0) + 2 * ox + 1;
        int32_t span_b = (cx1 - cx0) + 2 * oy + 1;
        pizza_fb_fill_rect(s, cx0 - ox, cy0 - oy, span_a, 1, color);
        pizza_fb_fill_rect(s, cx0 - ox, cy1 + oy, span_a, 1, color);
        pizza_fb_fill_rect(s, cx0 - oy, cy0 - ox, span_b, 1, color);
        pizza_fb_fill_rect(s, cx0 - oy, cy1 + ox, span_b, 1, color);
        ++oy;
        if (err < 0) {
            err += 2 * oy + 1;
        } else {
            --ox;
            err += 2 * (oy - ox) + 1;
        }
    }
}

static inline void pizza_fb_draw_circle(const PizzaAppSurface *s,
                                        int32_t cx, int32_t cy, int32_t r,
                                        uint16_t color) {
    int32_t x, y, err;
    if (!s || !s->fb_ptr || r < 0) return;
    if (r == 0) {
        pizza_fb_put_pixel(s, cx, cy, color);
        return;
    }
    x = r;
    y = 0;
    err = 1 - r;
    while (x >= y) {
        pizza_fb_put_pixel(s, cx + x, cy + y, color);
        pizza_fb_put_pixel(s, cx - x, cy + y, color);
        pizza_fb_put_pixel(s, cx + x, cy - y, color);
        pizza_fb_put_pixel(s, cx - x, cy - y, color);
        pizza_fb_put_pixel(s, cx + y, cy + x, color);
        pizza_fb_put_pixel(s, cx - y, cy + x, color);
        pizza_fb_put_pixel(s, cx + y, cy - x, color);
        pizza_fb_put_pixel(s, cx - y, cy - x, color);
        ++y;
        if (err < 0) {
            err += 2 * y + 1;
        } else {
            --x;
            err += 2 * (y - x) + 1;
        }
    }
}

static inline void pizza_fb_draw_round_rect(const PizzaAppSurface *s,
                                            int32_t x, int32_t y,
                                            int32_t w, int32_t h,
                                            int32_t r, uint16_t color) {
    int32_t max_r, cx0, cx1, cy0, cy1, ox, oy, err;
    if (!s || !s->fb_ptr || w <= 0 || h <= 0) return;
    if (r <= 0) {
        pizza_fb_draw_rect(s, x, y, w, h, color);
        return;
    }
    max_r = (w < h ? w : h) / 2;
    if (r > max_r) r = max_r;
    if (w > 2 * r) {
        pizza_fb_fill_rect(s, x + r, y, w - 2 * r, 1, color);
        pizza_fb_fill_rect(s, x + r, y + h - 1, w - 2 * r, 1, color);
    }
    if (h > 2 * r) {
        pizza_fb_fill_rect(s, x, y + r, 1, h - 2 * r, color);
        pizza_fb_fill_rect(s, x + w - 1, y + r, 1, h - 2 * r, color);
    }
    cx0 = x + r;
    cx1 = x + w - 1 - r;
    cy0 = y + r;
    cy1 = y + h - 1 - r;
    ox = r;
    oy = 0;
    err = 1 - r;
    while (ox >= oy) {
        pizza_fb_put_pixel(s, cx0 - ox, cy0 - oy, color);
        pizza_fb_put_pixel(s, cx1 + ox, cy0 - oy, color);
        pizza_fb_put_pixel(s, cx0 - ox, cy1 + oy, color);
        pizza_fb_put_pixel(s, cx1 + ox, cy1 + oy, color);
        pizza_fb_put_pixel(s, cx0 - oy, cy0 - ox, color);
        pizza_fb_put_pixel(s, cx1 + oy, cy0 - ox, color);
        pizza_fb_put_pixel(s, cx0 - oy, cy1 + ox, color);
        pizza_fb_put_pixel(s, cx1 + oy, cy1 + ox, color);
        ++oy;
        if (err < 0) {
            err += 2 * oy + 1;
        } else {
            --ox;
            err += 2 * (oy - ox) + 1;
        }
    }
}

/* ---- Clipping 2D opcional sin modificar PizzaAppSurface (Fase 30) ---- */

typedef struct {
    int32_t x0;
    int32_t y0;
    int32_t x1; /* exclusivo */
    int32_t y1; /* exclusivo */
} PizzaClipRect;

static inline PizzaClipRect pizza_clip_make(int32_t x, int32_t y, int32_t w, int32_t h) {
    PizzaClipRect c;
    c.x0 = x;
    c.y0 = y;
    c.x1 = (w > 0) ? (x + w) : x;
    c.y1 = (h > 0) ? (y + h) : y;
    return c;
}

static inline void pizza_fb_put_pixel_clipped(const PizzaAppSurface *s,
                                              const PizzaClipRect *clip,
                                              int32_t x, int32_t y, uint16_t color) {
    if (clip && (x < clip->x0 || x >= clip->x1 || y < clip->y0 || y >= clip->y1)) {
        return;
    }
    pizza_fb_put_pixel(s, x, y, color);
}

static inline void pizza_fb_fill_rect_clipped(const PizzaAppSurface *s,
                                              const PizzaClipRect *clip,
                                              int32_t x, int32_t y,
                                              int32_t w, int32_t h, uint16_t color) {
    int32_t x0, y0, x1, y1;
    if (!s || w <= 0 || h <= 0) return;
    x0 = x; y0 = y; x1 = x + w; y1 = y + h;
    if (clip) {
        if (x0 < clip->x0) x0 = clip->x0;
        if (y0 < clip->y0) y0 = clip->y0;
        if (x1 > clip->x1) x1 = clip->x1;
        if (y1 > clip->y1) y1 = clip->y1;
    }
    if (x1 <= x0 || y1 <= y0) return;
    pizza_fb_fill_rect(s, x0, y0, x1 - x0, y1 - y0, color);
}

static inline void pizza_fb_draw_line_clipped(const PizzaAppSurface *s,
                                              const PizzaClipRect *clip,
                                              int32_t x0, int32_t y0,
                                              int32_t x1, int32_t y1, uint16_t color) {
    int32_t dx = x1 >= x0 ? (x1 - x0) : (x0 - x1);
    int32_t dy = y1 >= y0 ? (y1 - y0) : (y0 - y1);
    int32_t sx = x0 < x1 ? 1 : -1;
    int32_t sy = y0 < y1 ? 1 : -1;
    int32_t err = dx - dy;
    for (;;) {
        pizza_fb_put_pixel_clipped(s, clip, x0, y0, color);
        if (x0 == x1 && y0 == y1) break;
        {
            int32_t e2 = err * 2;
            if (e2 > -dy) { err -= dy; x0 += sx; }
            if (e2 <  dx) { err += dx; y0 += sy; }
        }
    }
}

static inline void pizza_fb_draw_line_thick_clipped(const PizzaAppSurface *s,
                                                    const PizzaClipRect *clip,
                                                    int32_t x0, int32_t y0,
                                                    int32_t x1, int32_t y1,
                                                    int32_t thickness, uint16_t color) {
    int32_t dx, dy, sx, sy, err, rad;
    if (!s || !s->fb_ptr || thickness <= 0) return;
    if (thickness == 1) {
        pizza_fb_draw_line_clipped(s, clip, x0, y0, x1, y1, color);
        return;
    }
    dx = x1 >= x0 ? (x1 - x0) : (x0 - x1);
    dy = y1 >= y0 ? (y1 - y0) : (y0 - y1);
    sx = x0 < x1 ? 1 : -1;
    sy = y0 < y1 ? 1 : -1;
    err = dx - dy;
    rad = thickness / 2;
    for (;;) {
        pizza_fb_fill_rect_clipped(s, clip, x0 - rad, y0 - rad, thickness, thickness, color);
        if (x0 == x1 && y0 == y1) break;
        {
            int32_t e2 = err * 2;
            if (e2 > -dy) { err -= dy; x0 += sx; }
            if (e2 <  dx) { err += dx; y0 += sy; }
        }
    }
}

/* ---- Kit Freestanding (#4): Opt-in memset/memcpy/memmove anti-recursión (-Os) ---- */
#ifdef PIZZA_PROVIDE_MEMOPS
void *memset(void *dst, int c, size_t n) {
    volatile uint8_t *d = (volatile uint8_t *)dst;
    uint8_t v = (uint8_t)c;
    while (n--) { *d++ = v; }
    return dst;
}

void *memcpy(void *dst, const void *src, size_t n) {
    volatile uint8_t *d = (volatile uint8_t *)dst;
    const volatile uint8_t *s = (const volatile uint8_t *)src;
    while (n--) { *d++ = *s++; }
    return dst;
}

void *memmove(void *dst, const void *src, size_t n) {
    volatile uint8_t *d = (volatile uint8_t *)dst;
    const volatile uint8_t *s = (const volatile uint8_t *)src;
    if (d < s) {
        while (n--) { *d++ = *s++; }
    } else if (d > s) {
        d += n;
        s += n;
        while (n--) { *--d = *--s; }
    }
    return dst;
}
#endif /* PIZZA_PROVIDE_MEMOPS */

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_HELPERS_H */
