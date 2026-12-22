#include "../../pizza_api.h"

static void log_str(const PizzaApi *api, const char *s) {
    size_t n = 0;
    while (s[n] != '\0') n++;
    api->log_write(PIZZA_LOG_INFO, (const uint8_t *)"hello_c", 7, (const uint8_t *)s, n);
}

__attribute__((section(".text.pizza_main")))
int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv) {
    (void)argc;
    (void)argv;
    if (!api || api->magic != PIZZA_ABI_MAGIC) {
        return PIZZA_ERR_INVALID;
    }
    log_str(api, "Hola desde C99 en /bin!");
    api->led_set(PIZZA_LED_CYAN);
    api->sleep_ms(300);
    api->led_set(PIZZA_LED_OFF);
    return 0;
}
