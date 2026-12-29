/*
 * pizza_signal.h — Cola reactiva de señales/eventos sin heap para apps `/bin` (Fase 35).
 *
 * Desacopla fuentes de eventos (botones, listas, timers, telemetría RTC/IMU/batería,
 * sockets TCP/UDP/HTTP, usb_serial, Core 1 SMP) de los elementos visuales que
 * reaccionan a ellas (listas dinámicas, badges, tarjetas, capas modales).
 */

#ifndef PIZZA_UI_SIGNAL_H
#define PIZZA_UI_SIGNAL_H

#include "pizza_board.h"

#ifdef __cplusplus
extern "C" {
#endif

#define PIZZA_UI_SIGNAL_CAP 32u

typedef enum {
    PIZZA_SIG_NONE           = 0,
    /* Botones */
    PIZZA_SIG_BUTTON_DOWN    = 1,
    PIZZA_SIG_BUTTON_CLICK   = 2,
    PIZZA_SIG_BUTTON_LONG    = 3,
    PIZZA_SIG_BUTTON_TOGGLE  = 4, /* i0 = nuevo estado toggled (0/1) */
    /* Listas táctiles */
    PIZZA_SIG_LIST_SELECT    = 10, /* i0 = índice, i1 = item.id */
    PIZZA_SIG_LIST_ACTIVATE  = 11, /* i0 = índice, i1 = item.id */
    PIZZA_SIG_LIST_SCROLL    = 12, /* i0 = delta_px o scroll_px */
    /* Capas y tema */
    PIZZA_SIG_LAYER_OPEN     = 20, /* i0 = layer_id */
    PIZZA_SIG_LAYER_CLOSE    = 21, /* i0 = layer_id */
    PIZZA_SIG_THEME_CHANGED  = 22, /* i0 = preset_idx */
    /* Señales externas / sistema */
    PIZZA_SIG_TIMER_TICK     = 30, /* i0 = contador o ms */
    PIZZA_SIG_TELEMETRY      = 31, /* i0 = valid_mask, ptr = const PizzaTelemetrySnapshot* */
    PIZZA_SIG_NET_EVENT      = 32, /* i0 = código/puerto, ptr = payload opcional */
    PIZZA_SIG_SERIAL_EVENT   = 33, /* i0 = len/cmd, ptr = payload opcional */
    PIZZA_SIG_ALERT          = 34, /* i0 = PizzaUiRole, ptr = const char* */
    /* Controles continuos y selectores */
    PIZZA_SIG_VALUE_CHANGED  = 35, /* i0 = valor actual (en vivo durante arrastre/stepper), i1 = aux */
    PIZZA_SIG_VALUE_COMMIT   = 36, /* i0 = valor definitivo al soltar slider/stepper */
    PIZZA_SIG_SWITCH_CHANGED = 37, /* i0 = nuevo estado (0/1) */
    PIZZA_SIG_TAB_CHANGED    = 38, /* i0 = índice activo de pestaña/segmento */
    /* Entrada de texto y teclado táctil */
    PIZZA_SIG_INPUT_FOCUS    = 40, /* source_id = input.id, ptr = PizzaUiTextInput* */
    PIZZA_SIG_KBD_KEY        = 41, /* i0 = codepoint/acción */
    PIZZA_SIG_KBD_SUBMIT     = 42, /* source_id = target_id, i0 = len, ptr = char* buffer */
    PIZZA_SIG_KBD_CANCEL     = 43, /* source_id = target_id */
    /* Diálogos y notificaciones */
    PIZZA_SIG_DIALOG_RESULT  = 45, /* source_id = dialog.id, i0 = 1 (confirm) / 0 (cancel) */
    /* Extensión libre de aplicación */
    PIZZA_SIG_USER_BASE      = 0x1000
} PizzaUiSignalType;

typedef struct {
    uint16_t type;
    uint16_t flags;
    int32_t  source_id;
    int32_t  i0;
    int32_t  i1;
    void    *ptr;
} PizzaUiSignal;

typedef struct {
    PizzaUiSignal slots[PIZZA_UI_SIGNAL_CAP];
    uint8_t       head;
    uint8_t       tail;
    uint8_t       count;
    uint32_t      dropped;
} PizzaUiSignalQueue;

static inline void pizza_sig_init(PizzaUiSignalQueue *q) {
    if (!q) return;
    q->head = 0u;
    q->tail = 0u;
    q->count = 0u;
    q->dropped = 0u;
}

static inline size_t pizza_sig_pending(const PizzaUiSignalQueue *q) {
    return q ? (size_t)q->count : 0u;
}

static inline int pizza_sig_emit_ex(PizzaUiSignalQueue *q,
                                    uint16_t type,
                                    uint16_t flags,
                                    int32_t source_id,
                                    int32_t i0,
                                    int32_t i1,
                                    void *ptr) {
    PizzaUiSignal *s;
    if (!q || type == (uint16_t)PIZZA_SIG_NONE) return 0;
    if (q->count >= (uint8_t)PIZZA_UI_SIGNAL_CAP) {
        q->dropped += 1u;
        return 0;
    }
    s = &q->slots[q->tail];
    s->type = type;
    s->flags = flags;
    s->source_id = source_id;
    s->i0 = i0;
    s->i1 = i1;
    s->ptr = ptr;
    q->tail = (uint8_t)((q->tail + 1u) % (uint8_t)PIZZA_UI_SIGNAL_CAP);
    q->count += 1u;
    return 1;
}

static inline int pizza_sig_emit(PizzaUiSignalQueue *q,
                                 uint16_t type,
                                 int32_t source_id,
                                 int32_t i0,
                                 int32_t i1,
                                 void *ptr) {
    return pizza_sig_emit_ex(q, type, 0u, source_id, i0, i1, ptr);
}

static inline int pizza_sig_pop(PizzaUiSignalQueue *q, PizzaUiSignal *out) {
    if (!q || !out || q->count == 0u) return 0;
    *out = q->slots[q->head];
    q->head = (uint8_t)((q->head + 1u) % (uint8_t)PIZZA_UI_SIGNAL_CAP);
    q->count -= 1u;
    return 1;
}

static inline void pizza_sig_clear(PizzaUiSignalQueue *q) {
    if (!q) return;
    q->head = 0u;
    q->tail = 0u;
    q->count = 0u;
}

/* ============================================================================
 * Temporizador periódico sin drift (`PizzaUiTimer`, 32-bit wrap-safe)
 * ============================================================================ */

typedef struct {
    uint32_t period_ms;
    uint32_t last_ms;
    uint8_t  enabled;
    uint8_t  started;
} PizzaUiTimer;

static inline void pizza_timer_init(PizzaUiTimer *t, uint32_t period_ms, int enabled) {
    if (!t) return;
    t->period_ms = (period_ms > 0u) ? period_ms : 1u;
    t->last_ms = 0u;
    t->enabled = enabled ? 1u : 0u;
    t->started = 0u;
}

static inline void pizza_timer_reset(PizzaUiTimer *t, uint32_t now_ms) {
    if (!t) return;
    t->last_ms = now_ms;
    t->started = 1u;
}

/* Retorna 1 cuando se cumple un período (sin acumulación ni fallos por wraparound de 32 bits). */
static inline int pizza_timer_tick(PizzaUiTimer *t, uint32_t now_ms) {
    if (!t || !t->enabled) return 0;
    if (!t->started) {
        t->last_ms = now_ms;
        t->started = 1u;
        return 0;
    }
    if ((uint32_t)(now_ms - t->last_ms) >= t->period_ms) {
        t->last_ms = now_ms;
        return 1;
    }
    return 0;
}

#ifdef __cplusplus
}
#endif

#endif /* PIZZA_UI_SIGNAL_H */
