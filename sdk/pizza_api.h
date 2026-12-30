/*
 * pizza_api.h — ABI C v1 (CONGELADA — pizza-kernel v0.3) para binarios nativos RISC-V
 *               (riscv32imafc-unknown-none-elf) en /bin de pizza-kernel.
 *
 * Compatible con C99/C11, C++, Zig (@cImport) y Rust (bindgen / FFI manual).
 * Especificación normativa completa: docs/ABI_V1.md
 *
 * Punto de entrada requerido del binario:
 *     int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv);
 */

#ifndef PIZZA_API_H
#define PIZZA_API_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_ABI_MAGIC       0x505A4131u /* "PZA1" */
#define PIZZA_ABI_VERSION     1u
#define PIZZA_ABI_FROZEN_REV  "v1.0 (pizza-kernel v0.3)"

/* Códigos de retorno estándar */
#define PIZZA_OK                0
#define PIZZA_ERR_INVALID      -1
#define PIZZA_ERR_NOT_FOUND    -2
#define PIZZA_ERR_NO_PERM      -3
#define PIZZA_ERR_BUSY         -4
#define PIZZA_ERR_NO_MEM       -5
#define PIZZA_ERR_IO           -6
#define PIZZA_ERR_NOT_READY    -7
#define PIZZA_ERR_UNSUPPORTED  -8
#define PIZZA_ERR_TOO_MANY     -9
#define PIZZA_ERR_TIMEOUT     -10

/* IDs de sub-interfaces consultables con api->query_interface(id, min_version) */
#define PIZZA_IFACE_DISPLAY     0x0001u
#define PIZZA_IFACE_INPUT       0x0002u
#define PIZZA_IFACE_FS          0x0003u
#define PIZZA_IFACE_TELEMETRY   0x0004u
#define PIZZA_IFACE_AUDIO       0x0005u
#define PIZZA_IFACE_SMP         0x0006u
#define PIZZA_IFACE_DEVICE      0x0007u
#define PIZZA_IFACE_NET         0x0008u /* Reservado para fachada síncrona de red */
#define PIZZA_IFACE_VENDOR_BASE 0x8000u /* 0x8000..=0xFFFF: extensiones privadas/vendor */

/* Niveles de log */
#define PIZZA_LOG_INFO          0u
#define PIZZA_LOG_WARN          1u
#define PIZZA_LOG_ERROR         2u

/* Colores RGB LED */
#define PIZZA_LED_OFF           0u
#define PIZZA_LED_RED           1u
#define PIZZA_LED_GREEN         2u
#define PIZZA_LED_BLUE          3u
#define PIZZA_LED_YELLOW        4u
#define PIZZA_LED_CYAN          5u
#define PIZZA_LED_MAGENTA       6u
#define PIZZA_LED_WHITE         7u

/* Orientaciones lógicas */
#define PIZZA_ORIENT_0          0u
#define PIZZA_ORIENT_90         1u
#define PIZZA_ORIENT_180        2u
#define PIZZA_ORIENT_270        3u

/* Eventos de entrada */
#define PIZZA_INPUT_NONE        0u
#define PIZZA_INPUT_TOUCH_DOWN  1u
#define PIZZA_INPUT_TOUCH_MOVE  2u
#define PIZZA_INPUT_TOUCH_UP    3u
#define PIZZA_INPUT_KEY_BYTE    4u
#define PIZZA_INPUT_POWER_BTN   5u

/* Modos y seek de VFS */
#define PIZZA_FS_READ           0u
#define PIZZA_FS_WRITE_TRUNC    1u
#define PIZZA_FS_APPEND         2u
#define PIZZA_SEEK_START        0u
#define PIZZA_SEEK_CURRENT      1u
#define PIZZA_SEEK_END          2u

/* Bits de validez en TelemetrySnapshot.valid_mask */
#define PIZZA_TELEM_RTC         (1u << 0)
#define PIZZA_TELEM_POWER       (1u << 1)
#define PIZZA_TELEM_IMU         (1u << 2)

/* Estados de propiedad de pines GPIO (0..54 en ESP32-P4) */
#define PIZZA_PIN_FREE          0
#define PIZZA_PIN_KERNEL        1
#define PIZZA_PIN_APP           2

/* IOCTLs estándar para dispositivos registrados ("i2c0", "i2c1", "gpio") */
#define PIZZA_IOCTL_I2C_WRITE       0x01u /* arg = [addr_7bit, tx...] */
#define PIZZA_IOCTL_I2C_WRITE_READ  0x02u /* arg = [addr_7bit, tx_len, rx_len, buf...] */
#define PIZZA_IOCTL_I2C_SCAN        0x03u /* arg = out_addrs[] -> retorna cantidad */

#define PIZZA_IOCTL_GPIO_CONFIG     0x01u /* arg = [pin, mode(0=in,1=out), pull(0=none,1=up,2=down)] */
#define PIZZA_IOCTL_GPIO_WRITE      0x02u /* arg = [pin, level(0/1)] */
#define PIZZA_IOCTL_GPIO_READ       0x03u /* arg = [pin] o [pin, out_level] -> retorna 0/1 */

typedef struct {
    uint32_t kind;
    int32_t  x;
    int32_t  y;
    uint32_t key;
    uint32_t flags;
} PizzaInputEvent;

typedef struct {
    uint16_t *fb_ptr;
    uint16_t  width;
    uint16_t  height;
    uint16_t  stride_px;
    uint8_t   orientation;
    uint8_t   ready;
} PizzaAppSurface;

typedef struct {
    uint32_t size;
    uint8_t  is_dir;
    uint8_t  _pad[3];
} PizzaFileStat;

typedef struct {
    uint8_t  name[80];
    uint8_t  name_len;
    uint8_t  is_dir;
    uint8_t  _pad[2];
    uint32_t size;
} PizzaDirEntry;

typedef struct {
    uint32_t valid_mask;
    uint16_t rtc_year;
    uint8_t  rtc_month;
    uint8_t  rtc_day;
    uint8_t  rtc_hour;
    uint8_t  rtc_min;
    uint8_t  rtc_sec;
    uint8_t  rtc_ok;
    uint8_t  _pad0;
    uint32_t vbus_mv;
    uint32_t vbat_mv;
    uint8_t  bat_pct;
    uint8_t  usb_ok;
    uint8_t  charging;
    uint8_t  _pad1;
    int16_t  accel_mg[3];
    int16_t  temp_dc;
    int32_t  gyro_mdps[3];
    uint32_t updated_ms;
} PizzaTelemetrySnapshot;

typedef uint32_t (*PizzaCore1Fn)(size_t a0, size_t a1, size_t a2);

typedef struct {
    uint32_t magic;
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t _reserved;

    const void *(*query_interface)(uint32_t iface_id, uint32_t min_version);

    void     (*log_write)(uint32_t level, const uint8_t *tag, size_t tag_len, const uint8_t *msg, size_t msg_len);
    uint64_t (*uptime_ms)(void);
    uint64_t (*uptime_us)(void);
    void     (*sleep_ms)(uint32_t ms);
    void     (*yield_kernel)(void);

    uint8_t *(*alloc)(size_t size, size_t align);
    size_t   (*arena_used)(void);
    size_t   (*arena_free)(void);

    int32_t  (*led_set)(uint32_t color_code);
    int32_t  (*backlight_set)(uint8_t on);
} PizzaApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*acquire)(PizzaAppSurface *out_surface);
    int32_t (*release)(void);
    int32_t (*surface)(PizzaAppSurface *out_surface);
    int32_t (*present)(uint32_t dirty_offset, uint32_t dirty_len);
    int32_t (*set_orientation)(uint8_t orient);
    int32_t (*clear)(uint8_t r, uint8_t g, uint8_t b);
    int32_t (*fill_rect)(int32_t x, int32_t y, int32_t w, int32_t h, uint8_t r, uint8_t g, uint8_t b);
    int32_t (*draw_text)(int32_t x, int32_t y, const uint8_t *text, size_t len, int32_t scale, uint8_t r, uint8_t g, uint8_t b);
    /* Extensión append-only v2 (Fase 25): dirty-rect 2D, texto con fondo, medición y blit RGB565 */
    int32_t (*present_rect)(int32_t x, int32_t y, int32_t w, int32_t h);
    int32_t (*draw_text_bg)(int32_t x, int32_t y, const uint8_t *text, size_t len, int32_t scale, uint16_t fg_rgb565, uint16_t bg_rgb565);
    int32_t (*measure_text)(const uint8_t *text, size_t len, int32_t scale, int32_t *out_w, int32_t *out_h);
    int32_t (*blit_rgb565)(int32_t dst_x, int32_t dst_y, int32_t w, int32_t h, const uint16_t *src, uint32_t src_stride_px);
    /* Extensión append-only v3 (Fase 38): escalado hardware PPA SRM + presentación directa para juegos */
    int32_t (*blit_rgb565_scaled)(int32_t dst_x, int32_t dst_y, int32_t dst_w, int32_t dst_h, const uint16_t *src, uint16_t src_w, uint16_t src_h, uint16_t src_stride_px);
    int32_t (*present_scaled_rgb565)(const uint16_t *src, uint16_t src_w, uint16_t src_h, uint16_t src_stride_px, uint32_t flags);
} PizzaDisplayApi;

/* Flags para PizzaDisplayApi::present_scaled_rgb565 (IFACE_DISPLAY v3) */
#define PIZZA_PRESENT_SCALE_FIT     0u
#define PIZZA_PRESENT_SCALE_STRETCH 1u

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t  (*poll)(PizzaInputEvent *out_ev);
    void     (*clear)(void);
    uint32_t (*pending)(void);
} PizzaInputApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*open)(const uint8_t *path, size_t path_len, uint32_t mode);
    int32_t (*open_dir)(const uint8_t *path, size_t path_len);
    int32_t (*read)(int32_t fd, uint8_t *out, size_t out_len);
    int32_t (*write)(int32_t fd, const uint8_t *data, size_t data_len);
    int32_t (*seek)(int32_t fd, int32_t offset, uint32_t whence);
    int32_t (*readdir)(int32_t fd, PizzaDirEntry *out_entry);
    int32_t (*stat)(const uint8_t *path, size_t path_len, PizzaFileStat *out_stat);
    int32_t (*remove)(const uint8_t *path, size_t path_len);
    int32_t (*close)(int32_t fd);
    /* Extensión append-only v2 (Fase 23): renombrado atómico en FAT32 */
    int32_t (*rename)(const uint8_t *src, size_t src_len, const uint8_t *dst, size_t dst_len);
    /* Extensión append-only v3 (Fase 29): creación idempotente de subdirectorios 8.3 */
    int32_t (*mkdir)(const uint8_t *path, size_t path_len);
} PizzaFsApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*snapshot)(PizzaTelemetrySnapshot *out_snap);
    /* Extensión append-only v2 (Fase 31): fija fecha/hora en el RTC PCF8563 */
    int32_t (*rtc_set)(uint16_t year, uint8_t month, uint8_t day, uint8_t hour, uint8_t min, uint8_t sec);
} PizzaTelemetryApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*init)(void);
    int32_t (*set_volume)(uint8_t pct);
    int32_t (*set_mute)(uint8_t muted);
    int32_t (*beep)(uint16_t freq_hz, uint16_t duration_ms);
    int32_t (*stop)(void);
    /* Extensión append-only v2 (Fase 38): streaming PCM no bloqueante (8000..48000 Hz, 1|2 ch, 8|16 b) */
    int32_t (*pcm_open)(uint32_t sample_rate_hz, uint8_t channels, uint8_t bits);
    int32_t (*pcm_write)(const uint8_t *data, size_t data_len);
    int32_t (*pcm_queued)(void);
    int32_t (*pcm_close)(void);
} PizzaAudioApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    uint32_t (*hart_id)(void);
    int32_t  (*submit)(PizzaCore1Fn func, size_t a0, size_t a1, size_t a2);
    int32_t  (*wait)(uint32_t seq, uint32_t timeout_ms, uint32_t *out_val);
} PizzaSmpApi;

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*dev_open)(const uint8_t *name, size_t name_len);
    int32_t (*dev_close)(int32_t handle);
    int32_t (*dev_ioctl)(int32_t handle, uint32_t cmd, uint8_t *arg, size_t arg_len);
    int32_t (*dev_read)(int32_t handle, uint8_t *out, size_t out_len);
    int32_t (*dev_write)(int32_t handle, const uint8_t *data, size_t data_len);
    int32_t (*pin_status)(uint32_t gpio);
    int32_t (*pin_claim)(uint32_t gpio);
    int32_t (*pin_release)(uint32_t gpio);
} PizzaDeviceApi;

typedef struct {
    uint8_t bound;
    uint8_t _pad[3];
    uint8_t ip[4];
    uint8_t subnet[4];
    uint8_t gateway[4];
    uint8_t dns[4];
} PizzaNetInfo;

/* Estados de socket TCP (IFACE_NET v2) */
#define PIZZA_TCP_CLOSED      0
#define PIZZA_TCP_CONNECTING  1
#define PIZZA_TCP_ESTABLISHED 2
#define PIZZA_TCP_CLOSE_WAIT  3
#define PIZZA_TCP_CLOSING     4
#define PIZZA_TCP_LISTEN      5

typedef struct {
    uint32_t version;
    uint32_t struct_size;
    int32_t (*status)(PizzaNetInfo *out_info);
    int32_t (*dns_resolve)(const uint8_t *host, size_t host_len, uint32_t timeout_ms, uint8_t *out_ip);
    int32_t (*ping)(const uint8_t *ip, uint32_t timeout_ms);
    int32_t (*http_get_to_file)(const uint8_t *url, size_t url_len, const uint8_t *dst, size_t dst_len, uint32_t timeout_ms);
    /* Extensión append-only IFACE_NET v2 (sockets TCP/UDP no bloqueantes) */
    int32_t (*tcp_connect)(const uint8_t *ip, uint16_t port, uint32_t timeout_ms);
    int32_t (*tcp_send)(int32_t sock, const uint8_t *data, size_t data_len);
    int32_t (*tcp_recv)(int32_t sock, uint8_t *out, size_t out_len);
    int32_t (*tcp_close)(int32_t sock);
    int32_t (*tcp_state)(int32_t sock);
    int32_t (*udp_open)(uint16_t local_port);
    int32_t (*udp_send_to)(int32_t sock, const uint8_t *ip, uint16_t port, const uint8_t *data, size_t data_len);
    int32_t (*udp_recv_from)(int32_t sock, uint8_t *out, size_t out_len, uint8_t *out_ip, uint16_t *out_port);
    int32_t (*udp_close)(int32_t sock);
    /* Extensión append-only IFACE_NET v3 (servidor TCP no bloqueante) */
    int32_t (*tcp_listen)(uint16_t local_port);
    int32_t (*tcp_accept)(int32_t listener, uint8_t *out_ip, uint16_t *out_port);
} PizzaNetApi;

typedef int32_t (*PizzaEntryFn)(const PizzaApi *api, int32_t argc, const char *const *argv);

/* Verificación estática de layout congelado en C11/C++11 para targets RV32 (ILP32) */
#if defined(__SIZEOF_POINTER__) && (__SIZEOF_POINTER__ == 4)
#  if defined(__cplusplus) && (__cplusplus >= 201103L)
#    define PIZZA_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#  elif defined(__STDC_VERSION__) && (__STDC_VERSION__ >= 201112L)
#    define PIZZA_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#  endif
#endif

#ifdef PIZZA_STATIC_ASSERT
PIZZA_STATIC_ASSERT(sizeof(PizzaInputEvent)        == 20, "ABI v1: PizzaInputEvent != 20 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaAppSurface)        == 12, "ABI v1: PizzaAppSurface != 12 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaFileStat)          ==  8, "ABI v1: PizzaFileStat != 8 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaDirEntry)          == 88, "ABI v1: PizzaDirEntry != 88 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaTelemetrySnapshot) == 52, "ABI v1: PizzaTelemetrySnapshot != 52 B");

PIZZA_STATIC_ASSERT(sizeof(PizzaApi)               == 60, "ABI v1: PizzaApi != 60 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaDisplayApi)        == 64, "ABI v1/display-v3: PizzaDisplayApi != 64 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaInputApi)          == 20, "ABI v1: PizzaInputApi != 20 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaFsApi)             == 52, "ABI v1: PizzaFsApi v3 != 52 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaTelemetryApi)      == 16, "ABI v1: PizzaTelemetryApi != 16 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaAudioApi)          == 44, "ABI v1/audio-v2: PizzaAudioApi != 44 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaSmpApi)            == 20, "ABI v1: PizzaSmpApi != 20 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaDeviceApi)         == 40, "ABI v1: PizzaDeviceApi != 40 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaNetInfo)           == 20, "ABI v1: PizzaNetInfo != 20 B");
PIZZA_STATIC_ASSERT(sizeof(PizzaNetApi)            == 68, "ABI v1/net-v3: PizzaNetApi != 68 B");
#undef PIZZA_STATIC_ASSERT
#endif

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_API_H */
