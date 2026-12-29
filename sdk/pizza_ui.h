/*
 * pizza_ui.h — Header paraguas del SDK modular de UI, grillas, controles y teclado (Fase 36).
 *
 * Incluye todos los módulos independientes de `sdk/ui/` en orden acíclico:
 *   1. `ui/pizza_board.h`    — Constantes de panel (800x1280), fuente 8x8 y límites del kernel.
 *   2. `ui/pizza_theme.h`    — Macros RGB565, roles semánticos y 4 paletas integradas.
 *   3. `ui/pizza_layout.h`   — `PizzaRect`, `PizzaInsets` (padding), `PizzaGrid` acotada y `PizzaLayerStack`.
 *   4. `ui/pizza_signal.h`   — Cola reactiva `PizzaUiSignalQueue` (0 heap) + `PizzaUiTimer`.
 *   5. `ui/pizza_widgets.h`  — Panel, Header, Label, Badge, Progress, `PizzaUiButton` y `PizzaUiList`.
 *   6. `ui/pizza_controls.h` — `PizzaUiSlider` (H/V), `PizzaUiSwitch`, `PizzaUiStepper` y `PizzaUiSegmented`.
 *   7. `ui/pizza_keyboard.h` — `PizzaUiTextInput` + `PizzaUiKeyboard` (QWERTY / Símbolos / Numpad 4x4).
 *   8. `ui/pizza_extras.h`   — `PizzaUiChart` multi-canal, `PizzaUiToast` (TTL) y `PizzaUiDialog`.
 *   9. `ui/pizza_app.h`      — Runtime `PizzaUiApp` (y guardia RAII `PizzaUiScope` en C++17).
 *
 * También se puede incluir cualquier módulo de `sdk/ui/` individualmente.
 * Freestanding C99/C11/C++17, cero heap, cero libc, cero cambios de ABI v1.
 */

#ifndef PIZZA_UI_H
#define PIZZA_UI_H

#include "ui/pizza_board.h"
#include "ui/pizza_theme.h"
#include "ui/pizza_layout.h"
#include "ui/pizza_signal.h"
#include "ui/pizza_widgets.h"
#include "ui/pizza_controls.h"
#include "ui/pizza_keyboard.h"
#include "ui/pizza_extras.h"
#include "ui/pizza_app.h"

#endif /* PIZZA_UI_H */
