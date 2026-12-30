/*
 * pizza_libc_shim.h — Shim freestanding mínimo para portear motores C (`doomgeneric`, emuladores)
 *
 * Provee sobre ABI v1 sin depender de `libc`:
 * - `PizzaHeap`: asignador con `malloc` / `calloc` / `realloc` / `free` (free-list con coalescing,
 *   alineado a 8 B) montado sobre un bloque único reservado vía `api->alloc(...)` en `APP_HEAP`.
 * - `PizzaFile`: wrapper con semántica `fopen`/`fread`/`fwrite`/`fseek`/`ftell`/`fclose` sobre `IFACE_FS`.
 * - `pizza_qsort`: heapsort O(n log n) con O(1) stack (nunca desborda `APP_STACK` de 24 KiB).
 * - Utilidades de strings (`pizza_strcmp`, `pizza_strcasecmp`, `pizza_atoi`).
 */
#ifndef PIZZA_LIBC_SHIM_H
#define PIZZA_LIBC_SHIM_H

#include <stdint.h>
#include <stddef.h>
#include "pizza_api.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ---- 1. Free-list heap sobre `APP_HEAP` (malloc / calloc / realloc / free) ---- */

typedef struct PizzaHeapBlock {
    uint32_t size; /* bytes útiles (múltiplo de 8) */
    uint32_t is_free;
    struct PizzaHeapBlock *next;
    uint32_t _pad;
} PizzaHeapBlock;

typedef struct {
    PizzaHeapBlock *head;
    size_t          total_bytes;
    size_t          used_bytes;
} PizzaHeap;

static inline int pizza_heap_init(PizzaHeap *h, void *mem, size_t bytes) {
    if (!h || !mem || bytes <= sizeof(PizzaHeapBlock) + 16u) return -1;
    uintptr_t p = ((uintptr_t)mem + 7u) & ~(uintptr_t)7u;
    size_t lost = (size_t)(p - (uintptr_t)mem);
    if (bytes <= lost + sizeof(PizzaHeapBlock) + 8u) return -1;
    size_t usable = (bytes - lost - sizeof(PizzaHeapBlock)) & ~(size_t)7u;
    PizzaHeapBlock *b = (PizzaHeapBlock *)p;
    b->size = (uint32_t)usable;
    b->is_free = 1u;
    b->next = NULL;
    b->_pad = 0u;
    h->head = b;
    h->total_bytes = usable;
    h->used_bytes = 0u;
    return 0;
}

static inline void *pizza_heap_malloc(PizzaHeap *h, size_t size) {
    if (!h || !h->head || size == 0u) return NULL;
    size_t req = (size + 7u) & ~(size_t)7u;
    PizzaHeapBlock *cur = h->head;
    while (cur) {
        if (cur->is_free && cur->size >= req) {
            if (cur->size >= req + sizeof(PizzaHeapBlock) + 8u) {
                PizzaHeapBlock *split = (PizzaHeapBlock *)((uint8_t *)(cur + 1) + req);
                split->size = cur->size - (uint32_t)req - (uint32_t)sizeof(PizzaHeapBlock);
                split->is_free = 1u;
                split->next = cur->next;
                split->_pad = 0u;
                cur->size = (uint32_t)req;
                cur->next = split;
            }
            cur->is_free = 0u;
            h->used_bytes += cur->size;
            return (void *)(cur + 1);
        }
        cur = cur->next;
    }
    return NULL;
}

static inline void *pizza_heap_calloc(PizzaHeap *h, size_t count, size_t elem_size) {
    if (count == 0u || elem_size == 0u) return NULL;
    if (count > ((size_t)-1) / elem_size) return NULL;
    size_t total = count * elem_size;
    uint8_t *p = (uint8_t *)pizza_heap_malloc(h, total);
    if (p) {
        for (size_t i = 0; i < total; i++) p[i] = 0u;
    }
    return p;
}

static inline void pizza_heap_free(PizzaHeap *h, void *ptr) {
    if (!h || !ptr) return;
    PizzaHeapBlock *blk = ((PizzaHeapBlock *)ptr) - 1;
    if (blk->is_free) return;
    blk->is_free = 1u;
    if (h->used_bytes >= blk->size) h->used_bytes -= blk->size;
    else h->used_bytes = 0u;

    /* Coalescing completo de bloques libres adyacentes */
    PizzaHeapBlock *cur = h->head;
    while (cur && cur->next) {
        if (cur->is_free && cur->next->is_free) {
            cur->size += (uint32_t)sizeof(PizzaHeapBlock) + cur->next->size;
            cur->next = cur->next->next;
        } else {
            cur = cur->next;
        }
    }
}

static inline void *pizza_heap_realloc(PizzaHeap *h, void *ptr, size_t new_size) {
    if (!ptr) return pizza_heap_malloc(h, new_size);
    if (new_size == 0u) {
        pizza_heap_free(h, ptr);
        return NULL;
    }
    PizzaHeapBlock *blk = ((PizzaHeapBlock *)ptr) - 1;
    if (blk->size >= new_size) return ptr;
    void *np = pizza_heap_malloc(h, new_size);
    if (!np) return NULL;
    uint8_t *dst = (uint8_t *)np;
    const uint8_t *src = (const uint8_t *)ptr;
    for (uint32_t i = 0; i < blk->size; i++) dst[i] = src[i];
    pizza_heap_free(h, ptr);
    return np;
}

/* ---- 2. Wrapper FILE* ligero sobre `PizzaFsApi` ---- */

typedef struct {
    const PizzaFsApi *fs;
    int32_t           fd;
    int32_t           pos;
} PizzaFile;

static inline int pizza_file_open(PizzaFile *f, const PizzaFsApi *fs, const char *path, uint32_t mode) {
    if (!f || !fs || !path) return PIZZA_ERR_INVALID;
    size_t len = 0;
    while (path[len] != '\0') len++;
    int32_t fd = fs->open((const uint8_t *)path, len, mode);
    if (fd < 0) {
        f->fs = NULL;
        f->fd = -1;
        f->pos = 0;
        return fd;
    }
    f->fs = fs;
    f->fd = fd;
    f->pos = 0;
    return PIZZA_OK;
}

static inline size_t pizza_file_read(PizzaFile *f, void *out, size_t size, size_t count) {
    if (!f || !f->fs || f->fd < 0 || !out || size == 0u || count == 0u) return 0u;
    int32_t n = f->fs->read(f->fd, (uint8_t *)out, size * count);
    if (n <= 0) return 0u;
    f->pos += n;
    return (size_t)n / size;
}

static inline int32_t pizza_file_seek(PizzaFile *f, int32_t offset, uint32_t whence) {
    if (!f || !f->fs || f->fd < 0) return PIZZA_ERR_INVALID;
    int32_t np = f->fs->seek(f->fd, offset, whence);
    if (np >= 0) f->pos = np;
    return np;
}

static inline int32_t pizza_file_tell(const PizzaFile *f) {
    return (f && f->fd >= 0) ? f->pos : -1;
}

static inline void pizza_file_close(PizzaFile *f) {
    if (!f || !f->fs || f->fd < 0) return;
    (void)f->fs->close(f->fd);
    f->fd = -1;
    f->fs = NULL;
}

/* ---- 3. Heapsort O(n log n) con O(1) stack (seguro para APP_STACK de 24 KiB) ---- */

static inline void pizza_swap_bytes(uint8_t *a, uint8_t *b, size_t sz) {
    for (size_t i = 0; i < sz; i++) {
        uint8_t t = a[i];
        a[i] = b[i];
        b[i] = t;
    }
}

static inline void pizza_qsort(void *base, size_t nmemb, size_t size,
                               int (*cmp)(const void *, const void *)) {
    if (!base || nmemb < 2u || size == 0u || !cmp) return;
    uint8_t *arr = (uint8_t *)base;

    /* Construir max-heap */
    for (size_t start = nmemb / 2u; start > 0u; start--) {
        size_t root = start - 1u;
        while (root * 2u + 1u < nmemb) {
            size_t child = root * 2u + 1u;
            if (child + 1u < nmemb && cmp(arr + child * size, arr + (child + 1u) * size) < 0) {
                child++;
            }
            if (cmp(arr + root * size, arr + child * size) < 0) {
                pizza_swap_bytes(arr + root * size, arr + child * size, size);
                root = child;
            } else {
                break;
            }
        }
    }
    /* Extraer en orden ascendente */
    for (size_t end = nmemb - 1u; end > 0u; end--) {
        pizza_swap_bytes(arr, arr + end * size, size);
        size_t root = 0u;
        while (root * 2u + 1u < end) {
            size_t child = root * 2u + 1u;
            if (child + 1u < end && cmp(arr + child * size, arr + (child + 1u) * size) < 0) {
                child++;
            }
            if (cmp(arr + root * size, arr + child * size) < 0) {
                pizza_swap_bytes(arr + root * size, arr + child * size, size);
                root = child;
            } else {
                break;
            }
        }
    }
}

/* ---- 4. Helpers de strings ASCII ---- */

static inline int pizza_strcmp(const char *a, const char *b) {
    while (*a && (*a == *b)) { a++; b++; }
    return (int)(uint8_t)*a - (int)(uint8_t)*b;
}

static inline int pizza_strcasecmp(const char *a, const char *b) {
    while (*a && *b) {
        uint8_t ca = (uint8_t)*a++;
        uint8_t cb = (uint8_t)*b++;
        if (ca >= 'A' && ca <= 'Z') ca += 32u;
        if (cb >= 'A' && cb <= 'Z') cb += 32u;
        if (ca != cb) return (int)ca - (int)cb;
    }
    return (int)(uint8_t)*a - (int)(uint8_t)*b;
}

static inline int32_t pizza_atoi(const char *s) {
    if (!s) return 0;
    while (*s == ' ' || *s == '\t') s++;
    int neg = 0;
    if (*s == '-') { neg = 1; s++; }
    else if (*s == '+') { s++; }
    int32_t val = 0;
    while (*s >= '0' && *s <= '9') {
        val = val * 10 + (*s - '0');
        s++;
    }
    return neg ? -val : val;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_LIBC_SHIM_H */
