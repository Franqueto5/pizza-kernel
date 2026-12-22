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

static inline const PizzaInputApi *pizza_get_input(const PizzaApi *api) {
    return (const PizzaInputApi *)api->query_interface(PIZZA_IFACE_INPUT, 1u);
}

static inline const PizzaFsApi *pizza_get_fs(const PizzaApi *api) {
    return (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 1u);
}

static inline const PizzaTelemetryApi *pizza_get_telemetry(const PizzaApi *api) {
    return (const PizzaTelemetryApi *)api->query_interface(PIZZA_IFACE_TELEMETRY, 1u);
}

static inline const PizzaAudioApi *pizza_get_audio(const PizzaApi *api) {
    return (const PizzaAudioApi *)api->query_interface(PIZZA_IFACE_AUDIO, 1u);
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

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_HELPERS_H */
