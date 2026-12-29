/*
 * pizza_contracts.h — Contratos seguros header-only (C99/C11/C++17 freestanding)
 *                     sobre pizza_api.h v1.0 + pizza_helpers.h (Fase 28).
 *
 * Cero heap, cero libc, cero divisiones de 64 bits (__divdi3/__udivdi3),
 * cero cambios de ABI. Reduce boilerplate repetitivo y elimina clases enteras
 * de errores en binarios /bin:
 *   1. PizzaStrBuf         — Builder de strings acotado (imposible desbordar).
 *   2. PizzaFrameWriter/R  — Tramas binarias 0xAA 0x55 acotadas con XOR^0x5A.
 *   3. PizzaBlobStore      — Persistencia atómica (.tmp -> rename) con CRC32 + schema_ver.
 *   4. PizzaAppCtx         — Init declarativo (v2/v3 -> v1 auto) + cleanup único / RAII.
 *   5. PizzaDirtyRect      — Acumulador 2D de regiones sucias + present_rect/present auto.
 *   6. PizzaButton         — Geometría única para render + hit-test táctil (sin desincronía).
 */

#ifndef PIZZA_CONTRACTS_H
#define PIZZA_CONTRACTS_H

#include "pizza_helpers.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * 1. PizzaStrBuf — Builder de strings con chequeo estricto de capacidad
 *    Invariante: si cap > 0, buf[len] == '\0' y len < cap SIEMPRE.
 * ============================================================================ */

typedef struct {
    char   *buf;
    size_t  cap;
    size_t  len;
    uint8_t truncated;
} PizzaStrBuf;

static inline void pizza_sb_init(PizzaStrBuf *sb, char *buf, size_t cap) {
    if (!sb) return;
    sb->buf = buf;
    sb->cap = (buf && cap > 0u) ? cap : 0u;
    sb->len = 0u;
    sb->truncated = 0u;
    if (sb->cap > 0u) {
        sb->buf[0] = '\0';
    }
}

static inline size_t pizza_sb_remaining(const PizzaStrBuf *sb) {
    if (!sb || sb->cap == 0u || sb->len + 1u >= sb->cap) return 0u;
    return (sb->cap - 1u) - sb->len;
}

static inline int pizza_sb_ok(const PizzaStrBuf *sb) {
    return (sb && sb->cap > 0u && sb->truncated == 0u) ? 1 : 0;
}

static inline void pizza_sb_char(PizzaStrBuf *sb, char c) {
    if (!sb || sb->cap == 0u) return;
    if (sb->len + 1u < sb->cap) {
        sb->buf[sb->len++] = c;
        sb->buf[sb->len] = '\0';
    } else {
        sb->truncated = 1u;
    }
}

static inline void pizza_sb_mem(PizzaStrBuf *sb, const char *data, size_t n) {
    size_t i;
    if (!sb || sb->cap == 0u || !data) return;
    for (i = 0u; i < n; ++i) {
        if (sb->len + 1u < sb->cap) {
            sb->buf[sb->len++] = data[i];
        } else {
            sb->truncated = 1u;
            break;
        }
    }
    sb->buf[sb->len] = '\0';
}

static inline void pizza_sb_str(PizzaStrBuf *sb, const char *s) {
    if (!sb || sb->cap == 0u || !s) return;
    while (*s != '\0') {
        if (sb->len + 1u < sb->cap) {
            sb->buf[sb->len++] = *s++;
        } else {
            sb->truncated = 1u;
            break;
        }
    }
    sb->buf[sb->len] = '\0';
}

static inline void pizza_sb_u32(PizzaStrBuf *sb, uint32_t v) {
    char tmp[10];
    size_t n = 0u;
    if (!sb || sb->cap == 0u) return;
    do {
        tmp[n++] = (char)('0' + (v % 10u));
        v /= 10u;
    } while (v != 0u);
    while (n > 0u) {
        pizza_sb_char(sb, tmp[--n]);
    }
}

static inline void pizza_sb_i32(PizzaStrBuf *sb, int32_t v) {
    uint32_t mag;
    if (!sb || sb->cap == 0u) return;
    if (v < 0) {
        pizza_sb_char(sb, '-');
        mag = (uint32_t)(-(v + 1)) + 1u;
    } else {
        mag = (uint32_t)v;
    }
    pizza_sb_u32(sb, mag);
}

static inline void pizza_sb_u2(PizzaStrBuf *sb, uint32_t v) {
    pizza_sb_char(sb, (char)('0' + ((v / 10u) % 10u)));
    pizza_sb_char(sb, (char)('0' + (v % 10u)));
}

static inline void pizza_sb_fixed(PizzaStrBuf *sb, int32_t val,
                                  uint32_t scale, uint8_t decimals) {
    uint32_t mag, whole, frac;
    char fbuf[10];
    uint8_t d;
    if (!sb || sb->cap == 0u || scale == 0u) return;
    if (val < 0) {
        pizza_sb_char(sb, '-');
        mag = (uint32_t)(-(val + 1)) + 1u;
    } else {
        mag = (uint32_t)val;
    }
    whole = mag / scale;
    frac = mag % scale;
    pizza_sb_u32(sb, whole);
    if (decimals > 0u) {
        if (decimals > 9u) decimals = 9u;
        pizza_sb_char(sb, '.');
        for (d = decimals; d > 0u; --d) {
            fbuf[d - 1u] = (char)('0' + (frac % 10u));
            frac /= 10u;
        }
        for (d = 0u; d < decimals; ++d) {
            pizza_sb_char(sb, fbuf[d]);
        }
    }
}

static inline void pizza_sb_ipv4(PizzaStrBuf *sb, const uint8_t ip[4]) {
    int i;
    if (!sb || !ip) return;
    for (i = 0; i < 4; ++i) {
        if (i > 0) pizza_sb_char(sb, '.');
        pizza_sb_u32(sb, (uint32_t)ip[i]);
    }
}

/* ============================================================================
 * 2. PizzaFrameWriter / PizzaFrameReader — Tramas binarias acotadas (0xAA 0x55)
 *    Elimina índices mágicos (pkt[15], i < 43) y desbordes silenciosos.
 * ============================================================================ */

typedef struct {
    uint8_t *buf;
    size_t   cap;
    size_t   len;
    uint8_t  overflow;
} PizzaFrameWriter;

static inline void pizza_fw_init(PizzaFrameWriter *fw, uint8_t *buf, size_t cap) {
    if (!fw) return;
    fw->buf = buf;
    fw->cap = (buf != (uint8_t *)0) ? cap : 0u;
    fw->len = 0u;
    fw->overflow = 0u;
}

static inline void pizza_fw_u8(PizzaFrameWriter *fw, uint8_t v) {
    if (!fw) return;
    if (fw->len < fw->cap) {
        fw->buf[fw->len++] = v;
    } else {
        fw->overflow = 1u;
    }
}

static inline void pizza_fw_begin_aa55(PizzaFrameWriter *fw, uint8_t cmd) {
    pizza_fw_u8(fw, 0xAAu);
    pizza_fw_u8(fw, 0x55u);
    pizza_fw_u8(fw, cmd);
}

static inline void pizza_fw_u16_le(PizzaFrameWriter *fw, uint16_t v) {
    pizza_fw_u8(fw, (uint8_t)(v & 0xFFu));
    pizza_fw_u8(fw, (uint8_t)((v >> 8) & 0xFFu));
}

static inline void pizza_fw_i16_le(PizzaFrameWriter *fw, int16_t v) {
    pizza_fw_u16_le(fw, (uint16_t)v);
}

static inline void pizza_fw_u32_le(PizzaFrameWriter *fw, uint32_t v) {
    pizza_fw_u8(fw, (uint8_t)(v & 0xFFu));
    pizza_fw_u8(fw, (uint8_t)((v >> 8) & 0xFFu));
    pizza_fw_u8(fw, (uint8_t)((v >> 16) & 0xFFu));
    pizza_fw_u8(fw, (uint8_t)((v >> 24) & 0xFFu));
}

static inline void pizza_fw_bytes(PizzaFrameWriter *fw, const uint8_t *src, size_t n) {
    size_t i;
    if (!fw || (!src && n > 0u)) {
        if (fw) fw->overflow = 1u;
        return;
    }
    if (fw->len + n > fw->cap) {
        fw->overflow = 1u;
        return;
    }
    for (i = 0u; i < n; ++i) {
        fw->buf[fw->len++] = src[i];
    }
}

/* Cierra una trama iniciada con pizza_fw_begin_aa55: añade XOR(buf[2..len]) ^ 0x5A.
 * Devuelve la longitud total de la trama o 0 si hubo overflow o faltan bytes de cabecera. */
static inline size_t pizza_fw_finish_xor5a(PizzaFrameWriter *fw) {
    uint8_t x = 0u;
    size_t i;
    if (!fw || fw->overflow || fw->len < 3u) return 0u;
    for (i = 2u; i < fw->len; ++i) {
        x ^= fw->buf[i];
    }
    pizza_fw_u8(fw, (uint8_t)(x ^ 0x5Au));
    return fw->overflow ? 0u : fw->len;
}

typedef struct {
    const uint8_t *buf;
    size_t         len;
    size_t         pos;
    uint8_t        underflow;
} PizzaFrameReader;

static inline void pizza_fr_init(PizzaFrameReader *fr, const uint8_t *buf, size_t len) {
    if (!fr) return;
    fr->buf = buf;
    fr->len = (buf != (const uint8_t *)0) ? len : 0u;
    fr->pos = 0u;
    fr->underflow = 0u;
}

static inline size_t pizza_fr_remaining(const PizzaFrameReader *fr) {
    if (!fr || fr->pos >= fr->len) return 0u;
    return fr->len - fr->pos;
}

/* Verifica cabecera 0xAA 0x55 y checksum XOR(pkt[2..len-1]) ^ 0x5A.
 * Si es válida, retorna 1, entrega *out_cmd y deja out_payload apuntando a [3..len-1]. */
static inline int pizza_fr_verify_aa55_xor5a(const uint8_t *pkt, size_t len,
                                             uint8_t *out_cmd,
                                             PizzaFrameReader *out_payload) {
    uint8_t x = 0u;
    size_t i;
    if (!pkt || len < 4u || pkt[0] != 0xAAu || pkt[1] != 0x55u) return 0;
    for (i = 2u; i + 1u < len; ++i) {
        x ^= pkt[i];
    }
    if (pkt[len - 1u] != (uint8_t)(x ^ 0x5Au)) return 0;
    if (out_cmd) *out_cmd = pkt[2];
    if (out_payload) pizza_fr_init(out_payload, pkt + 3u, len - 4u);
    return 1;
}

static inline int pizza_fr_u8(PizzaFrameReader *fr, uint8_t *out) {
    if (!fr || !out || fr->pos + 1u > fr->len) {
        if (fr) fr->underflow = 1u;
        return 0;
    }
    *out = fr->buf[fr->pos++];
    return 1;
}

static inline int pizza_fr_u16_le(PizzaFrameReader *fr, uint16_t *out) {
    uint8_t lo, hi;
    if (!out || !pizza_fr_u8(fr, &lo) || !pizza_fr_u8(fr, &hi)) return 0;
    *out = (uint16_t)((uint16_t)lo | ((uint16_t)hi << 8));
    return 1;
}

static inline int pizza_fr_i16_le(PizzaFrameReader *fr, int16_t *out) {
    uint16_t raw = 0u;
    if (!out || !pizza_fr_u16_le(fr, &raw)) return 0;
    *out = (int16_t)raw;
    return 1;
}

static inline int pizza_fr_u32_le(PizzaFrameReader *fr, uint32_t *out) {
    uint8_t b0, b1, b2, b3;
    if (!out || !pizza_fr_u8(fr, &b0) || !pizza_fr_u8(fr, &b1) ||
        !pizza_fr_u8(fr, &b2) || !pizza_fr_u8(fr, &b3)) {
        return 0;
    }
    *out = (uint32_t)b0 | ((uint32_t)b1 << 8) | ((uint32_t)b2 << 16) | ((uint32_t)b3 << 24);
    return 1;
}

static inline int pizza_fr_bytes(PizzaFrameReader *fr, uint8_t *dst, size_t n) {
    size_t i;
    if (!fr || (!dst && n > 0u) || fr->pos + n > fr->len) {
        if (fr) fr->underflow = 1u;
        return 0;
    }
    for (i = 0u; i < n; ++i) {
        dst[i] = fr->buf[fr->pos++];
    }
    return 1;
}

/* ============================================================================
 * 3. Persistencia atómica con CRC32 + schema_ver (sobre IFACE_FS v2 -> v1)
 * ============================================================================ */

typedef struct {
    uint32_t magic;
    uint32_t schema_ver;
    uint32_t payload_len;
    uint32_t crc32;
} PizzaBlobHeader;

/* IEEE 802.3 CRC32 (polinomio 0xEDB88320), sin tabla para cero costo en .rodata */
static inline uint32_t pizza_crc32(const uint8_t *data, size_t len) {
    uint32_t crc = 0xFFFFFFFFu;
    size_t i;
    int bit;
    if (!data && len > 0u) return 0u;
    for (i = 0u; i < len; ++i) {
        crc ^= (uint32_t)data[i];
        for (bit = 0; bit < 8; ++bit) {
            uint32_t mask = (uint32_t)(-(int32_t)(crc & 1u));
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return ~crc;
}

static inline int32_t pizza_fs_write_all(const PizzaFsApi *fs, int32_t fd,
                                         const uint8_t *buf, size_t len) {
    size_t off = 0u;
    while (off < len) {
        int32_t w = fs->write(fd, buf + off, len - off);
        if (w <= 0) return (w < 0) ? w : PIZZA_ERR_IO;
        off += (size_t)w;
    }
    return PIZZA_OK;
}

static inline int32_t pizza_fs_read_exact(const PizzaFsApi *fs, int32_t fd,
                                          uint8_t *buf, size_t len) {
    size_t off = 0u;
    while (off < len) {
        int32_t r = fs->read(fd, buf + off, len - off);
        if (r <= 0) return (r < 0) ? r : PIZZA_ERR_IO;
        off += (size_t)r;
    }
    return PIZZA_OK;
}

/* Guarda {PizzaBlobHeader, payload} de forma atómica (tmp_path -> rename -> path)
 * cuando IFACE_FS v2 está disponible; cae a escritura directa en IFACE_FS v1. */
static inline int32_t pizza_blob_save_atomic(const PizzaFsApi *fs,
                                             const char *path,
                                             const char *tmp_path,
                                             uint32_t magic,
                                             uint32_t schema_ver,
                                             const void *payload,
                                             size_t payload_len) {
    PizzaBlobHeader hdr;
    int use_atomic;
    const char *target;
    int32_t fd, rc;
    if (!fs || !fs->open || !fs->write || !fs->close || !path) return PIZZA_ERR_INVALID;
    if (!payload && payload_len > 0u) return PIZZA_ERR_INVALID;

    hdr.magic = magic;
    hdr.schema_ver = schema_ver;
    hdr.payload_len = (uint32_t)payload_len;
    hdr.crc32 = pizza_crc32((const uint8_t *)payload, payload_len);

    /* Si IFACE_FS v3 está disponible, asegurar el directorio padre (ej. "/cfg") */
    if (fs->version >= 3u && fs->mkdir != 0) {
        size_t plen = pizza_strlen(path);
        size_t last_slash = 0u;
        size_t i;
        for (i = 0u; i < plen; ++i) {
            if (path[i] == '/') last_slash = i;
        }
        if (last_slash > 0u) {
            (void)fs->mkdir((const uint8_t *)path, last_slash);
        }
    }

    use_atomic = (fs->version >= 2u && fs->rename != 0 && tmp_path != (const char *)0);
    target = use_atomic ? tmp_path : path;

    fd = fs->open((const uint8_t *)target, pizza_strlen(target), PIZZA_FS_WRITE_TRUNC);
    if (fd < 0) return fd;

    rc = pizza_fs_write_all(fs, fd, (const uint8_t *)&hdr, sizeof(hdr));
    if (rc == PIZZA_OK && payload_len > 0u) {
        rc = pizza_fs_write_all(fs, fd, (const uint8_t *)payload, payload_len);
    }
    fs->close(fd);
    if (rc != PIZZA_OK) return rc;

    if (use_atomic) {
        return fs->rename((const uint8_t *)tmp_path, pizza_strlen(tmp_path),
                          (const uint8_t *)path, pizza_strlen(path));
    }
    return PIZZA_OK;
}

/* Carga y valida magic, schema_ver, payload_len exacto y CRC32 antes de aceptar el blob. */
static inline int32_t pizza_blob_load(const PizzaFsApi *fs,
                                      const char *path,
                                      uint32_t expected_magic,
                                      uint32_t expected_schema_ver,
                                      void *out_payload,
                                      size_t expected_len) {
    PizzaBlobHeader hdr;
    int32_t fd, rc;
    uint32_t calc_crc;
    if (!fs || !fs->open || !fs->read || !fs->close || !path) return PIZZA_ERR_INVALID;
    if (!out_payload && expected_len > 0u) return PIZZA_ERR_INVALID;

    fd = fs->open((const uint8_t *)path, pizza_strlen(path), PIZZA_FS_READ);
    if (fd < 0) return fd;

    rc = pizza_fs_read_exact(fs, fd, (uint8_t *)&hdr, sizeof(hdr));
    if (rc != PIZZA_OK) {
        fs->close(fd);
        return rc;
    }
    if (hdr.magic != expected_magic ||
        hdr.schema_ver != expected_schema_ver ||
        hdr.payload_len != (uint32_t)expected_len) {
        fs->close(fd);
        return PIZZA_ERR_INVALID;
    }
    if (expected_len > 0u) {
        rc = pizza_fs_read_exact(fs, fd, (uint8_t *)out_payload, expected_len);
        if (rc != PIZZA_OK) {
            fs->close(fd);
            return rc;
        }
    }
    fs->close(fd);

    calc_crc = pizza_crc32((const uint8_t *)out_payload, expected_len);
    if (calc_crc != hdr.crc32) {
        return PIZZA_ERR_IO;
    }
    return PIZZA_OK;
}

/* ============================================================================
 * 4. PizzaAppCtx — Init declarativo, fallback v2/v3 -> v1 y cierre sin leaks
 * ============================================================================ */

#define PIZZA_NEED_DISPLAY     (1u << 0)
#define PIZZA_NEED_INPUT       (1u << 1)
#define PIZZA_NEED_FS          (1u << 2)
#define PIZZA_NEED_NET         (1u << 3)
#define PIZZA_NEED_NET_BOUND   (1u << 4) /* implica PIZZA_NEED_NET + requiere DHCP */
#define PIZZA_NEED_DEVICE      (1u << 5)
#define PIZZA_NEED_TELEMETRY   (1u << 6)
#define PIZZA_NEED_USB_SERIAL  (1u << 7) /* implica DEVICE; abre y vacía "usb_serial" si existe */

typedef struct {
    const PizzaApi          *api;
    const PizzaDisplayApi   *disp;   /* v2 si existe, si no v1 */
    const PizzaInputApi     *inp;
    const PizzaFsApi        *fs;     /* v2 si existe, si no v1 */
    const PizzaNetApi       *net;    /* v3 si existe, si no v2, si no v1 */
    const PizzaDeviceApi    *dev;
    const PizzaTelemetryApi *telem;
    PizzaAppSurface          surf;
    PizzaNetInfo             net_info;
    int32_t                  usb_handle;
    uint8_t                  disp_acquired;
    uint8_t                  net_bound;
} PizzaAppCtx;

static inline void pizza_app_shutdown(PizzaAppCtx *ctx) {
    if (!ctx) return;
    if (ctx->dev && ctx->dev->dev_close && ctx->usb_handle >= 0) {
        ctx->dev->dev_close(ctx->usb_handle);
    }
    ctx->usb_handle = -1;
    if (ctx->disp && ctx->disp->release && ctx->disp_acquired) {
        ctx->disp->release();
    }
    ctx->disp_acquired = 0u;
}

static inline int32_t pizza_app_init(PizzaAppCtx *ctx, const PizzaApi *api, uint32_t need_flags) {
    const PizzaDisplayApi *d;
    const PizzaFsApi *f;
    const PizzaNetApi *n;
    if (!ctx || !api || api->magic != PIZZA_ABI_MAGIC || api->abi_version < PIZZA_ABI_VERSION) {
        return PIZZA_ERR_INVALID;
    }
    ctx->api = api;
    ctx->disp = (const PizzaDisplayApi *)0;
    ctx->inp = (const PizzaInputApi *)0;
    ctx->fs = (const PizzaFsApi *)0;
    ctx->net = (const PizzaNetApi *)0;
    ctx->dev = (const PizzaDeviceApi *)0;
    ctx->telem = (const PizzaTelemetryApi *)0;
    ctx->surf.fb_ptr = (uint16_t *)0;
    ctx->surf.width = 0u;
    ctx->surf.height = 0u;
    ctx->surf.stride_px = 0u;
    ctx->surf.orientation = 0u;
    ctx->surf.ready = 0u;
    ctx->net_info.bound = 0u;
    ctx->net_info.ip[0] = 0u; ctx->net_info.ip[1] = 0u;
    ctx->net_info.ip[2] = 0u; ctx->net_info.ip[3] = 0u;
    ctx->usb_handle = -1;
    ctx->disp_acquired = 0u;
    ctx->net_bound = 0u;

    /* Consultar siempre la versión más alta disponible (append-only) */
    d = pizza_display_v2(api);
    ctx->disp = d ? d : pizza_get_display(api);
    ctx->inp = pizza_get_input(api);
    f = pizza_fs_v3(api);
    if (!f) f = pizza_fs_v2(api);
    if (!f) f = pizza_get_fs(api);
    ctx->fs = f;
    n = pizza_net_v3(api);
    if (!n) n = pizza_net_v2(api);
    if (!n) n = pizza_get_net(api);
    ctx->net = n;
    ctx->dev = pizza_get_device(api);
    {
        const PizzaTelemetryApi *t = pizza_get_telemetry_v2(api);
        ctx->telem = t ? t : pizza_get_telemetry(api);
    }

    if ((need_flags & PIZZA_NEED_DISPLAY) && !ctx->disp) return PIZZA_ERR_UNSUPPORTED;
    if ((need_flags & PIZZA_NEED_INPUT) && !ctx->inp) return PIZZA_ERR_UNSUPPORTED;
    if ((need_flags & PIZZA_NEED_FS) && !ctx->fs) return PIZZA_ERR_UNSUPPORTED;
    if ((need_flags & (PIZZA_NEED_NET | PIZZA_NEED_NET_BOUND)) && !ctx->net) return PIZZA_ERR_UNSUPPORTED;
    if ((need_flags & PIZZA_NEED_DEVICE) && !ctx->dev) return PIZZA_ERR_UNSUPPORTED;
    if ((need_flags & PIZZA_NEED_TELEMETRY) && !ctx->telem) return PIZZA_ERR_UNSUPPORTED;

    if (need_flags & PIZZA_NEED_DISPLAY) {
        int32_t rc = ctx->disp->acquire(&ctx->surf);
        if (rc != PIZZA_OK || !ctx->surf.fb_ptr || !ctx->surf.ready) {
            return (rc != PIZZA_OK) ? rc : PIZZA_ERR_NOT_READY;
        }
        ctx->disp_acquired = 1u;
    }

    if (ctx->net && ctx->net->status) {
        if (ctx->net->status(&ctx->net_info) == PIZZA_OK && ctx->net_info.bound) {
            ctx->net_bound = 1u;
        }
    }
    if ((need_flags & PIZZA_NEED_NET_BOUND) && !ctx->net_bound) {
        pizza_app_shutdown(ctx);
        return PIZZA_ERR_NOT_READY;
    }

    if ((need_flags & PIZZA_NEED_USB_SERIAL) && ctx->dev) {
        ctx->usb_handle = pizza_usb_serial_open(ctx->dev);
        if (ctx->usb_handle >= 0) {
            pizza_usb_serial_flush(ctx->dev, ctx->usb_handle);
        }
    }

    if ((need_flags & PIZZA_NEED_INPUT) && ctx->inp && ctx->inp->clear) {
        ctx->inp->clear();
    }
    return PIZZA_OK;
}

static inline int32_t pizza_ctx_set_orientation(PizzaAppCtx *ctx, uint8_t orient) {
    int32_t rc;
    if (!ctx || !ctx->disp || !ctx->disp->set_orientation) return PIZZA_ERR_INVALID;
    rc = ctx->disp->set_orientation(orient);
    if (rc == PIZZA_OK) {
        ctx->surf.orientation = orient;
    }
    return rc;
}

static inline int32_t pizza_ctx_text_width(const PizzaAppCtx *ctx, const char *txt, int32_t scale) {
    size_t len, glyphs = 0u, i;
    int32_t w = 0, h = 0;
    if (!txt || scale <= 0) return 0;
    len = pizza_strlen(txt);
    if (ctx && ctx->disp && ctx->disp->version >= 2u && ctx->disp->measure_text) {
        if (ctx->disp->measure_text((const uint8_t *)txt, len, scale, &w, &h) >= 0) {
            return w;
        }
    }
    for (i = 0u; i < len; ++i) {
        if ((((uint8_t)txt[i]) & 0xC0u) != 0x80u) ++glyphs;
    }
    return (int32_t)glyphs * 8 * scale;
}

static inline int32_t pizza_ctx_draw_text_bg(const PizzaAppCtx *ctx,
                                             int32_t x, int32_t y, const char *txt,
                                             int32_t scale,
                                             uint16_t fg565, uint16_t bg565) {
    uint8_t r, g, b;
    int32_t tw, th;
    if (!ctx || !ctx->disp || !txt) return PIZZA_ERR_INVALID;
    if (ctx->disp->version >= 2u && ctx->disp->draw_text_bg) {
        return ctx->disp->draw_text_bg(x, y, (const uint8_t *)txt, pizza_strlen(txt),
                                       scale, fg565, bg565);
    }
    tw = pizza_ctx_text_width(ctx, txt, scale);
    th = 8 * (scale > 0 ? scale : 1);
    pizza_fb_fill_rect(&ctx->surf, x, y, tw, th, bg565);
    r = (uint8_t)(((fg565 >> 11) & 0x1Fu) << 3);
    g = (uint8_t)(((fg565 >> 5)  & 0x3Fu) << 2);
    b = (uint8_t)((fg565 & 0x1Fu) << 3);
    return pizza_draw_text(ctx->disp, x, y, txt, scale, r, g, b);
}

static inline int32_t pizza_ctx_present_rect(const PizzaAppCtx *ctx,
                                             int32_t x, int32_t y, int32_t w, int32_t h) {
    uint32_t stride_bytes;
    if (!ctx || !ctx->disp) return PIZZA_ERR_INVALID;
    if (ctx->disp->version >= 2u && ctx->disp->present_rect) {
        return ctx->disp->present_rect(x, y, w, h);
    }
    if (w <= 0 || h <= 0 || ctx->surf.orientation == 1u || ctx->surf.orientation == 3u) {
        return ctx->disp->present(0u, 0u);
    }
    stride_bytes = (uint32_t)ctx->surf.stride_px * 2u;
    if (stride_bytes == 0u) return ctx->disp->present(0u, 0u);
    if (y < 0) { h += y; y = 0; }
    if (h <= 0) return PIZZA_OK;
    return ctx->disp->present((uint32_t)y * stride_bytes, (uint32_t)h * stride_bytes);
}

static inline int pizza_ctx_is_exit_event(const PizzaInputEvent *ev) {
    uint8_t k;
    if (!ev) return 0;
    if (ev->kind == PIZZA_INPUT_POWER_BTN) return 1;
    if (ev->kind == PIZZA_INPUT_KEY_BYTE) {
        k = (uint8_t)(ev->key & 0xFFu);
        if (k == 'q' || k == 'Q' || k == 27u || k == 3u) return 1;
    }
    return 0;
}

/* Lee bytes pendientes en "usb_serial" (si está abierto) y retorna 1 si llegó q/Q/ESC/Ctrl+C. */
static inline int pizza_ctx_poll_usb_exit(const PizzaAppCtx *ctx) {
    uint8_t rx[16];
    int32_t rn, i;
    if (!ctx || !ctx->dev || !ctx->dev->dev_read || ctx->usb_handle < 0) return 0;
    rn = ctx->dev->dev_read(ctx->usb_handle, rx, sizeof(rx));
    for (i = 0; i < rn; ++i) {
        if (rx[i] == 'q' || rx[i] == 'Q' || rx[i] == 27u || rx[i] == 3u) return 1;
    }
    return 0;
}

/* ============================================================================
 * 5. PizzaDirtyRect — Acumulador de región sucia 2D
 * ============================================================================ */

typedef struct {
    int32_t x0;
    int32_t y0;
    int32_t x1;
    int32_t y1;
    uint8_t dirty;
} PizzaDirtyRect;

static inline void pizza_dirty_reset(PizzaDirtyRect *d) {
    if (!d) return;
    d->x0 = 0; d->y0 = 0; d->x1 = 0; d->y1 = 0;
    d->dirty = 0u;
}

static inline void pizza_dirty_add(PizzaDirtyRect *d, int32_t x, int32_t y, int32_t w, int32_t h) {
    int32_t nx1, ny1;
    if (!d || w <= 0 || h <= 0) return;
    if (x < 0) { w += x; x = 0; }
    if (y < 0) { h += y; y = 0; }
    if (w <= 0 || h <= 0) return;
    nx1 = x + w;
    ny1 = y + h;
    if (!d->dirty) {
        d->x0 = x; d->y0 = y; d->x1 = nx1; d->y1 = ny1;
        d->dirty = 1u;
    } else {
        if (x < d->x0) d->x0 = x;
        if (y < d->y0) d->y0 = y;
        if (nx1 > d->x1) d->x1 = nx1;
        if (ny1 > d->y1) d->y1 = ny1;
    }
}

static inline int32_t pizza_dirty_flush(const PizzaAppCtx *ctx, PizzaDirtyRect *d) {
    int32_t rc;
    if (!ctx || !d) return PIZZA_ERR_INVALID;
    if (!d->dirty) return PIZZA_OK;
    rc = pizza_ctx_present_rect(ctx, d->x0, d->y0, d->x1 - d->x0, d->y1 - d->y0);
    pizza_dirty_reset(d);
    return rc;
}

/* ============================================================================
 * 6. PizzaButton — UI táctil declarativa (una sola tabla para render y touch)
 * ============================================================================ */

typedef struct {
    int32_t     id;
    int32_t     x;
    int32_t     y;
    int32_t     w;
    int32_t     h;
    int32_t     radius;
    uint16_t    bg565;
    uint16_t    fg565;
    const char *label;
    int32_t     text_scale;
} PizzaButton;

static inline void pizza_ui_draw_buttons(const PizzaAppCtx *ctx,
                                         const PizzaButton *btns,
                                         size_t count) {
    size_t i;
    if (!ctx || !btns) return;
    for (i = 0u; i < count; ++i) {
        const PizzaButton *b = &btns[i];
        int32_t sc = (b->text_scale > 0) ? b->text_scale : 1;
        pizza_fb_fill_round_rect(&ctx->surf, b->x, b->y, b->w, b->h, b->radius, b->bg565);
        if (b->label && b->label[0] != '\0') {
            int32_t tw = pizza_ctx_text_width(ctx, b->label, sc);
            int32_t th = 8 * sc;
            int32_t tx = b->x + (b->w - tw) / 2;
            int32_t ty = b->y + (b->h - th) / 2;
            pizza_ctx_draw_text_bg(ctx, tx, ty, b->label, sc, b->fg565, b->bg565);
        }
    }
}

/* Retorna btns[i].id si (tx, ty) cae dentro del botón, o -1 si no coincide ninguno. */
static inline int32_t pizza_ui_hit_test(const PizzaButton *btns, size_t count,
                                        int32_t tx, int32_t ty) {
    size_t i;
    if (!btns) return -1;
    for (i = 0u; i < count; ++i) {
        const PizzaButton *b = &btns[i];
        if (tx >= b->x && tx < (b->x + b->w) &&
            ty >= b->y && ty < (b->y + b->h)) {
            return b->id;
        }
    }
    return -1;
}

#ifdef __cplusplus
} /* extern "C" */

/* Guardia RAII opcional para C++17: libera pantalla y cierra usb_serial en cualquier return. */
struct PizzaAppScope {
    PizzaAppCtx ctx;
    int32_t     rc;

    PizzaAppScope(const PizzaApi *api, uint32_t need_flags) : ctx{}, rc(PIZZA_ERR_INVALID) {
        rc = pizza_app_init(&ctx, api, need_flags);
    }
    ~PizzaAppScope() {
        pizza_app_shutdown(&ctx);
    }
    PizzaAppScope(const PizzaAppScope &) = delete;
    PizzaAppScope &operator=(const PizzaAppScope &) = delete;
    bool ok() const { return rc == PIZZA_OK; }
};
#endif

#endif /* PIZZA_CONTRACTS_H */
