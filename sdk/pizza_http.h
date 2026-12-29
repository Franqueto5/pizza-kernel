/*
 * pizza_http.h — Servidor HTTP/1.0 no bloqueante y acotado (header-only)
 *                sobre IFACE_NET v3 + pizza_contracts.h (Fase 28).
 *
 * Cero heap, cero stack grande (los buffers rx/tx los aporta la app en .bss),
 * timeouts automáticos, chunking seguro (440 B), drain antes de close y
 * parser acotado de query string. Reemplaza ~270 líneas manuales por un único
 * callback handler(req, resp, user_ctx).
 */

#ifndef PIZZA_HTTP_H
#define PIZZA_HTTP_H

#include "pizza_contracts.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    const char *method;   /* ej. "GET" */
    const char *path;     /* ej. "/", "/json", "/set" (sin query) */
    const char *query;    /* ej. "mode=1&kwh=150" o "" si no hay '?' */
    const char *raw;      /* primera línea/request terminada en '\0' */
    size_t      raw_len;
} PizzaHttpReq;

typedef struct {
    PizzaStrBuf sb;
} PizzaHttpResp;

typedef void (*PizzaHttpHandlerFn)(const PizzaHttpReq *req,
                                   PizzaHttpResp *resp,
                                   void *user_ctx);

typedef struct {
    const PizzaNetApi *net;
    int32_t            srv_sock;
    int32_t            cli_sock;
    uint8_t            phase; /* 0=IDLE, 1=RECV, 2=SEND, 3=DRAIN_CLOSE */
    char              *rx_buf;
    size_t             rx_cap;
    size_t             rx_len;
    char              *tx_buf;
    size_t             tx_cap;
    size_t             tx_len;
    size_t             tx_off;
    uint64_t           cli_start_ms;
    uint64_t           tx_done_ms;
    uint32_t           chunk_bytes;       /* default: 1024 B (TCP_TX_CAP = 4 KiB) */
    uint32_t           client_timeout_ms; /* default: 3000 ms */
    uint32_t           rx_idle_ms;        /* default: 250 ms */
    uint32_t           drain_ms;          /* default: 0 ms (tcp_close drena hasta 150 ms) */
    uint32_t           req_count;
    PizzaHttpHandlerFn handler;
    void              *user_ctx;
} PizzaHttpServer;

/* ---- Helpers de comparación y query string ---- */

static inline int pizza_http_streq(const char *a, const char *b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (*a++ != *b++) return 0;
    }
    return (*a == '\0' && *b == '\0') ? 1 : 0;
}

static inline int pizza_http_path_is(const PizzaHttpReq *req, const char *path) {
    return (req && pizza_http_streq(req->path, path)) ? 1 : 0;
}

static inline int pizza_http_query_u32(const PizzaHttpReq *req,
                                       const char *key,
                                       uint32_t *out_val) {
    size_t klen;
    const char *p;
    if (!req || !req->query || !key || !out_val) return 0;
    klen = pizza_strlen(key);
    if (klen == 0u) return 0;
    p = req->query;
    while (*p != '\0') {
        size_t i;
        int match = 1;
        if (*p == '&' || *p == '?') { ++p; continue; }
        for (i = 0u; i < klen; ++i) {
            if (p[i] != key[i]) { match = 0; break; }
        }
        if (match && p[klen] == '=') {
            const char *vp = p + klen + 1u;
            uint32_t acc = 0u;
            if (*vp < '0' || *vp > '9') return 0;
            while (*vp >= '0' && *vp <= '9') {
                uint32_t dig = (uint32_t)(*vp - '0');
                if (acc <= 400000000u) acc = acc * 10u + dig;
                ++vp;
            }
            *out_val = acc;
            return 1;
        }
        while (*p != '\0' && *p != '&') ++p;
    }
    return 0;
}

/* ---- Helpers de respuesta HTTP/1.0 sobre PizzaStrBuf ---- */

static inline void pizza_http_begin_ok(PizzaHttpResp *resp, const char *content_type) {
    if (!resp) return;
    pizza_sb_str(&resp->sb, "HTTP/1.0 200 OK\r\nContent-Type: ");
    pizza_sb_str(&resp->sb, content_type ? content_type : "text/plain; charset=utf-8");
    pizza_sb_str(&resp->sb, "\r\nConnection: close\r\n\r\n");
}

static inline void pizza_http_redirect(PizzaHttpResp *resp, const char *location) {
    if (!resp) return;
    pizza_sb_str(&resp->sb, "HTTP/1.0 303 See Other\r\nLocation: ");
    pizza_sb_str(&resp->sb, location ? location : "/");
    pizza_sb_str(&resp->sb, "\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
}

static inline void pizza_http_not_found(PizzaHttpResp *resp) {
    if (!resp) return;
    pizza_sb_str(&resp->sb,
                 "HTTP/1.0 404 Not Found\r\nContent-Type: text/plain\r\n"
                 "Connection: close\r\n\r\nNot Found\n");
}

/* ---- Ciclo de vida del servidor ---- */

static inline void pizza_http_close_client(PizzaHttpServer *srv) {
    if (!srv) return;
    if (srv->net && srv->cli_sock >= 0) {
        pizza_tcp_close(srv->net, srv->cli_sock);
    }
    srv->cli_sock = -1;
    srv->phase = 0u;
    srv->rx_len = 0u;
    srv->tx_len = 0u;
    srv->tx_off = 0u;
}

static inline int32_t pizza_http_init(PizzaHttpServer *srv,
                                      const PizzaNetApi *net,
                                      uint16_t port,
                                      char *rx_buf, size_t rx_cap,
                                      char *tx_buf, size_t tx_cap,
                                      PizzaHttpHandlerFn handler,
                                      void *user_ctx) {
    if (!srv) return PIZZA_ERR_INVALID;
    srv->net = net;
    srv->srv_sock = -1;
    srv->cli_sock = -1;
    srv->phase = 0u;
    srv->rx_buf = rx_buf;
    srv->rx_cap = rx_cap;
    srv->rx_len = 0u;
    srv->tx_buf = tx_buf;
    srv->tx_cap = tx_cap;
    srv->tx_len = 0u;
    srv->tx_off = 0u;
    srv->cli_start_ms = 0u;
    srv->tx_done_ms = 0u;
    srv->chunk_bytes = 1024u; /* Fase 30: TCP_TX_CAP = 4 KiB */
    srv->client_timeout_ms = 3000u;
    srv->rx_idle_ms = 250u;
    srv->drain_ms = 0u; /* Fase 29: tcp_close del kernel ya drena TX hasta 150 ms */
    srv->req_count = 0u;
    srv->handler = handler;
    srv->user_ctx = user_ctx;

    if (!net || net->version < 3u || !net->tcp_listen ||
        !rx_buf || rx_cap < 32u || !tx_buf || tx_cap < 64u || !handler) {
        return PIZZA_ERR_INVALID;
    }
    srv->srv_sock = pizza_tcp_listen(net, port);
    return (srv->srv_sock >= 0) ? PIZZA_OK : srv->srv_sock;
}

static inline void pizza_http_close(PizzaHttpServer *srv) {
    if (!srv) return;
    pizza_http_close_client(srv);
    if (srv->net && srv->srv_sock >= 0) {
        pizza_tcp_close(srv->net, srv->srv_sock);
    }
    srv->srv_sock = -1;
}

static inline int pizza_http_ready(const PizzaHttpServer *srv) {
    return (srv && srv->srv_sock >= 0) ? 1 : 0;
}

static inline void pizza_http_dispatch(PizzaHttpServer *srv) {
    PizzaHttpReq req;
    PizzaHttpResp resp;
    char *p;
    char *sp1 = (char *)0;
    char *sp2 = (char *)0;
    char *qmark = (char *)0;

    srv->rx_buf[srv->rx_len] = '\0';
    srv->req_count++;

    req.method = "";
    req.path = "/";
    req.query = "";
    req.raw = srv->rx_buf;
    req.raw_len = srv->rx_len;

    /* Parsear "METHOD /path?query HTTP/1.x" in-place sobre rx_buf */
    p = srv->rx_buf;
    req.method = p;
    while (*p != '\0' && *p != ' ' && *p != '\r' && *p != '\n') ++p;
    if (*p == ' ') {
        sp1 = p;
        *sp1 = '\0';
        ++p;
        req.path = p;
        while (*p != '\0' && *p != ' ' && *p != '\r' && *p != '\n') {
            if (*p == '?' && !qmark) qmark = p;
            ++p;
        }
        if (*p != '\0') {
            sp2 = p;
            *sp2 = '\0';
        }
        if (qmark) {
            *qmark = '\0';
            req.query = qmark + 1;
        }
    }

    pizza_sb_init(&resp.sb, srv->tx_buf, srv->tx_cap);
    srv->handler(&req, &resp, srv->user_ctx);
    if (resp.sb.len == 0u) {
        pizza_http_not_found(&resp);
    }
    srv->tx_len = resp.sb.len;
    srv->tx_off = 0u;
    srv->phase = 2u;
}

static inline void pizza_http_poll(PizzaHttpServer *srv, uint64_t now_ms) {
    if (!srv || !srv->net || srv->srv_sock < 0) return;

    if (srv->phase == 0u) {
        uint8_t cip[4] = {0u, 0u, 0u, 0u};
        uint16_t cport = 0u;
        int32_t cs = pizza_tcp_accept(srv->net, srv->srv_sock, cip, &cport);
        if (cs >= 0) {
            srv->cli_sock = cs;
            srv->phase = 1u;
            srv->rx_len = 0u;
            srv->tx_len = 0u;
            srv->tx_off = 0u;
            srv->cli_start_ms = now_ms;
        }
        return;
    }

    if (now_ms - srv->cli_start_ms >= (uint64_t)srv->client_timeout_ms) {
        pizza_http_close_client(srv);
        return;
    }

    if (srv->phase == 1u) {
        size_t rem = (srv->rx_cap - 1u) - srv->rx_len;
        size_t i;
        int has_eol = 0;
        if (rem > 0u) {
            int32_t rn = pizza_tcp_recv(srv->net, srv->cli_sock,
                                        (uint8_t *)(srv->rx_buf + srv->rx_len), rem);
            if (rn > 0) {
                srv->rx_len += (size_t)rn;
            } else if (rn < 0) {
                pizza_http_close_client(srv);
                return;
            }
        }
        for (i = 0u; i < srv->rx_len; ++i) {
            if (srv->rx_buf[i] == '\n') { has_eol = 1; break; }
        }
        if (has_eol || srv->rx_len >= (srv->rx_cap - 1u) ||
            (srv->rx_len > 0u && (now_ms - srv->cli_start_ms >= (uint64_t)srv->rx_idle_ms))) {
            pizza_http_dispatch(srv);
        }
    }

    if (srv->phase == 2u) {
        int bursts;
        uint32_t max_chunk = (srv->chunk_bytes > 0u) ? srv->chunk_bytes : 440u;
        for (bursts = 0; bursts < 2 && srv->tx_off < srv->tx_len; ++bursts) {
            size_t left = srv->tx_len - srv->tx_off;
            size_t chunk = (left > (size_t)max_chunk) ? (size_t)max_chunk : left;
            int32_t sn = pizza_tcp_send(srv->net, srv->cli_sock,
                                        (const uint8_t *)(srv->tx_buf + srv->tx_off), chunk);
            if (sn > 0) {
                srv->tx_off += (size_t)sn;
            } else if (sn == 0) {
                break;
            } else {
                pizza_http_close_client(srv);
                return;
            }
        }
        if (srv->tx_off >= srv->tx_len) {
            srv->phase = 3u;
            srv->tx_done_ms = now_ms;
        }
    }

    if (srv->phase == 3u) {
        if (now_ms - srv->tx_done_ms >= (uint64_t)srv->drain_ms) {
            pizza_http_close_client(srv);
        }
    }
}

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* PIZZA_HTTP_H */
