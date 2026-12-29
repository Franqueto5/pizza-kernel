/*
 * pmp_test — Suite de validación en hardware para Fases 32–33 (RISC-V U-mode + PMP + vDSO ecall)
 *
 * Uso en consola de pizza-kernel:
 *   bin pmp_test              -> Suite segura (sin faults): verifica U-mode, vDSO, políticas FS/I2C/ABI/SMP
 *   bin pmp_test kram_r       -> Leer RAM del kernel (0x4FF40000)         -> LoadAccessFault(PMP)
 *   bin pmp_test kram_w       -> Escribir RAM del kernel (0x4FF40000)     -> StoreAccessFault(PMP)
 *   bin pmp_test mmio         -> Leer periférico HP MMIO (0x50000000)     -> LoadAccessFault(PMP)
 *   bin pmp_test flash        -> Leer Flash del kernel fuera de vDSO      -> LoadAccessFault(PMP)
 *   bin pmp_test fb0          -> Escribir FB0 hardware (0x48000000)       -> StoreAccessFault(PMP)
 *   bin pmp_test shadow       -> Escribir APP_SHADOW_FB sin acquire()     -> StoreAccessFault(PMP)
 *   bin pmp_test shadow_ok    -> acquire() -> escribe OK -> release() -> escribe -> StoreAccessFault(PMP)
 *   bin pmp_test csr          -> Ejecutar `csrci mstatus, 8` en U-mode    -> IllegalInstruction
 *   bin pmp_test wx           -> Sobrescribir .text propio (W^X)          -> StoreAccessFault(PMP)
 *   bin pmp_test nx           -> Ejecutar código en .bss (NX)             -> InstructionAccessFault(PMP)
 *   bin pmp_test stack        -> Desbordar APP_STACK (zona roja 256 B)    -> FAULT STACK OVERFLOW
 *   bin pmp_test null         -> Leer dirección 0x00000000                -> LoadAccessFault(PMP)
 *   bin pmp_test loop         -> Bucle infinito puro sin llamadas ABI     -> Preempción HW PMP-NX (4.5 s / POWER / 3x Ctrl+C)
 *   bin pmp_test smp_fault    -> Instrucción ilegal `unimp` en Core 1 U-mode -> Core 1 recupera y retorna 0
 *   bin pmp_test smp_all      -> Suite completa Core 1 U-mode + PMP (kram, mmio, csr, wx, nx, stack, fault, fpu)
 *   bin pmp_test smp_loop     -> while(1){} en Core 1 U-mode -> Preempción HW PMP-NX vía SWI al salir
 *   bin pmp_test dma          -> Suite frontera DMA/ABI (PPA blit_rgb565, SDHOST FS, C6 Net y Device)
 */

#include "../../pizza_api.h"

#define TAG "pmp_test"

/* Buffer en .bss para probar ejecución NX (pmp05..06 es -RW-, sin X) */
static uint32_t g_nx_code[4];
static volatile uint32_t g_sink;

static size_t c_strlen(const char *s) {
    size_t n = 0;
    while (s[n] != '\0') n++;
    return n;
}

static int c_streq(const char *a, const char *b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (*a != *b) return 0;
        a++;
        b++;
    }
    return *a == *b;
}

static void log_line(const PizzaApi *api, uint32_t level, const char *msg) {
    api->log_write(level, (const uint8_t *)TAG, 8, (const uint8_t *)msg, c_strlen(msg));
}

static void log_check(const PizzaApi *api, const char *name, int pass, int32_t got) {
    char buf[128];
    size_t pos = 0;
    const char *prefix = pass ? "[PASS] " : "[FAIL] ";
    while (*prefix && pos + 1 < sizeof(buf)) buf[pos++] = *prefix++;
    while (*name && pos + 1 < sizeof(buf)) buf[pos++] = *name++;

    const char *sep = " (rc=";
    while (*sep && pos + 1 < sizeof(buf)) buf[pos++] = *sep++;

    int32_t v = got;
    if (v < 0) {
        if (pos + 1 < sizeof(buf)) buf[pos++] = '-';
        v = -v;
    }
    char digs[12];
    size_t d = 0;
    do {
        digs[d++] = (char)('0' + (v % 10));
        v /= 10;
    } while (v != 0 && d < sizeof(digs));
    while (d > 0 && pos + 1 < sizeof(buf)) buf[pos++] = digs[--d];
    if (pos + 1 < sizeof(buf)) buf[pos++] = ')';
    buf[pos] = '\0';

    api->log_write(
        pass ? PIZZA_LOG_INFO : PIZZA_LOG_ERROR,
        (const uint8_t *)TAG,
        8,
        (const uint8_t *)buf,
        pos
    );
}

/* Trabajo en Core 1 para probar vDSO ecall seguro + rechazo de llamadas no permitidas */
static uint32_t core1_safe_job(size_t a0, size_t a1, size_t a2) {
    const PizzaApi *api = (const PizzaApi *)a0;
    const PizzaSmpApi *smp = (const PizzaSmpApi *)a1;
    (void)a2;
    uint32_t hart = smp->hart_id();
    uint64_t t = api->uptime_ms();
    int32_t denied = api->led_set(PIZZA_LED_RED); /* debe devolver PIZZA_ERR_NO_PERM (-3) en Core 1 */
    if (hart == 1 && t > 0 && denied == PIZZA_ERR_NO_PERM) {
        return 0xC1000001u;
    }
    return 0xDEAD0000u | (hart & 0xFFu);
}

/* Trabajo en Core 1 que dispara una instrucción ilegal (recuperado en U-mode por pizza_core1_trap_entry) */
static uint32_t core1_fault_job(size_t a0, size_t a1, size_t a2) {
    (void)a0;
    (void)a1;
    (void)a2;
    __asm__ volatile("unimp");
    return 0x12345678u;
}

static uint32_t core1_kram_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    return *(volatile uint32_t *)0x4FF40000u;
}

static uint32_t core1_mmio_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    return *(volatile uint32_t *)0x50000000u;
}

static uint32_t core1_csr_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    __asm__ volatile("csrci mstatus, 8");
    return 0x11111111u;
}

static uint32_t core1_wx_job(size_t a0, size_t a1, size_t a2) {
    (void)a1; (void)a2;
    volatile uint32_t *code_ptr = (volatile uint32_t *)a0;
    *code_ptr = 0x00000013u;
    return 0x22222222u;
}

static uint32_t core1_nx_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    g_nx_code[0] = 0x00008067u; /* ret */
    void (*fn)(void) = (void (*)(void))(uintptr_t)&g_nx_code[0];
    fn();
    return 0x33333333u;
}

__attribute__((noinline))
static uint32_t core1_stack_recurse(uint32_t depth) {
    volatile uint32_t slot[4];
    slot[0] = depth;
    slot[3] = depth ^ 0x5A5A5A5Au;
    g_sink = slot[0] + slot[3];
    return core1_stack_recurse(depth + 1) + slot[0];
}

static uint32_t core1_stack_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    return core1_stack_recurse(1);
}

static uint32_t core1_fpu_job(size_t a0, size_t a1, size_t a2) {
    const PizzaSmpApi *smp = (const PizzaSmpApi *)a0;
    (void)a1; (void)a2;
    volatile float x = 1.5f;
    volatile float y = 2.5f;
    volatile float z = (x + y) * 10.0f; /* 40.0f */
    uint32_t hart = smp->hart_id();
    return ((uint32_t)z) * 100u + hart; /* 4001 */
}

static uint32_t core1_loop_job(size_t a0, size_t a1, size_t a2) {
    (void)a0; (void)a1; (void)a2;
    for (;;) {
        __asm__ volatile("");
    }
}

static int run_core1_expect_fault(
    const PizzaApi *api,
    const PizzaSmpApi *smp,
    const char *label,
    PizzaCore1Fn fn,
    size_t a0
) {
    int32_t seq = smp->submit(fn, a0, 0, 0);
    uint32_t val = 0xFFFFFFFFu;
    int32_t w = (seq > 0) ? smp->wait((uint32_t)seq, 500, &val) : seq;
    int ok = (w == PIZZA_OK && val == 0);
    log_check(api, label, ok, ok ? 0 : (int32_t)val);
    return ok ? 0 : 1;
}

/* Recursión controlada para desbordar los 24 KiB de APP_STACK hasta tocar la zona roja de 256 B */
__attribute__((noinline))
static uint32_t stack_overflow_recurse(uint32_t depth) {
    volatile uint32_t frame[64]; /* 256 B por nivel */
    frame[0] = depth;
    frame[63] = depth ^ 0xA5A5A5A5u;
    g_sink = frame[0] + frame[63];
    return stack_overflow_recurse(depth + 1) + frame[0];
}

static int32_t run_safe_suite(const PizzaApi *api) {
    int fails = 0;

    log_line(api, PIZZA_LOG_INFO, "=== Suite segura U-mode + vDSO + Politicas ABI ===");

    /* 1. vDSO root: uptime y arena APP_HEAP */
    uint64_t t0 = api->uptime_ms();
    uint8_t *heap_buf = (uint8_t *)api->alloc(256, 16);
    int heap_ok = (heap_buf != 0 && ((uintptr_t)heap_buf >= 0x48600000u) && ((uintptr_t)heap_buf < 0x48800000u));
    if (heap_ok) {
        heap_buf[0] = 0x5A;
        heap_buf[255] = 0xA5;
        heap_ok = (heap_buf[0] == 0x5A && heap_buf[255] == 0xA5 && t0 > 0);
    }
    log_check(api, "U-mode vDSO + APP_HEAP RW", heap_ok, heap_ok ? 0 : -1);
    if (!heap_ok) fails++;

    /* 2. Politicas FS: bloquear escritura en /bin y /cfg/init.rc + puntero fuera de app */
    const PizzaFsApi *fs = (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 1);
    if (fs) {
        const char *p_bin = "/bin/pmp_test";
        int32_t r_bin = fs->open((const uint8_t *)p_bin, c_strlen(p_bin), PIZZA_FS_WRITE_TRUNC);
        int ok_bin = (r_bin == PIZZA_ERR_NO_PERM);
        if (r_bin >= 0) fs->close(r_bin);
        log_check(api, "FS bloquea escritura en /bin", ok_bin, r_bin);
        if (!ok_bin) fails++;

        const char *p_rc = "/cfg/init.rc";
        int32_t r_rc = fs->open((const uint8_t *)p_rc, c_strlen(p_rc), PIZZA_FS_WRITE_TRUNC);
        int ok_rc = (r_rc == PIZZA_ERR_NO_PERM);
        if (r_rc >= 0) fs->close(r_rc);
        log_check(api, "FS bloquea escritura en /cfg/init.rc", ok_rc, r_rc);
        if (!ok_rc) fails++;

        PizzaFileStat st;
        int32_t r_ptr = fs->stat((const uint8_t *)0x4FF40000u, 8, &st);
        int ok_ptr = (r_ptr == PIZZA_ERR_INVALID);
        log_check(api, "ABI rechaza puntero a RAM del kernel", ok_ptr, r_ptr);
        if (!ok_ptr) fails++;
    } else {
        log_line(api, PIZZA_LOG_WARN, "[SKIP] IFACE_FS no disponible");
    }

    /* 3. Politica I2C: bloquear direcciones criticas (0x20 PCA9535, 0x51 PCF8563) */
    const PizzaDeviceApi *dev = (const PizzaDeviceApi *)api->query_interface(PIZZA_IFACE_DEVICE, 1);
    if (dev) {
        int32_t h = dev->dev_open((const uint8_t *)"i2c1", 4);
        if (h >= 0) {
            uint8_t arg20[2] = { 0x20, 0x00 };
            int32_t r20 = dev->dev_ioctl(h, PIZZA_IOCTL_I2C_WRITE, arg20, sizeof(arg20));
            int ok20 = (r20 == PIZZA_ERR_NO_PERM);
            log_check(api, "I2C bloquea PCA9535 (0x20)", ok20, r20);
            if (!ok20) fails++;

            uint8_t arg51[2] = { 0x51, 0x00 };
            int32_t r51 = dev->dev_ioctl(h, PIZZA_IOCTL_I2C_WRITE, arg51, sizeof(arg51));
            int ok51 = (r51 == PIZZA_ERR_NO_PERM);
            log_check(api, "I2C bloquea RTC PCF8563 (0x51)", ok51, r51);
            if (!ok51) fails++;

            dev->dev_close(h);
        } else {
            log_check(api, "I2C open i2c1", 0, h);
            fails++;
        }
    }

    /* 4. IFACE_SMP Core 1: validar PF_X + vDSO ecall seguro en Core 1 */
    const PizzaSmpApi *smp = (const PizzaSmpApi *)api->query_interface(PIZZA_IFACE_SMP, 1);
    if (smp) {
        int32_t r_bad = smp->submit((PizzaCore1Fn)0x4FF40000u, 0, 0, 0);
        int ok_bad = (r_bad == PIZZA_ERR_NO_PERM || r_bad == PIZZA_ERR_INVALID);
        log_check(api, "SMP rechaza funcion fuera de PF_X", ok_bad, r_bad);
        if (!ok_bad) fails++;

        int32_t seq = smp->submit(core1_safe_job, (size_t)api, (size_t)smp, 0);
        uint32_t val = 0;
        int ok_c1 = 0;
        if (seq > 0) {
            int32_t w = smp->wait((uint32_t)seq, 500, &val);
            ok_c1 = (w == PIZZA_OK && val == 0xC1000001u);
            log_check(api, "SMP Core 1 ecall seguro + bloqueo led_set", ok_c1, ok_c1 ? 0 : (int32_t)val);
        } else {
            log_check(api, "SMP submit Core 1", 0, seq);
        }
        if (!ok_c1) fails++;
    }

    if (fails == 0) {
        log_line(api, PIZZA_LOG_INFO, "Resultado suite segura: TODOS PASS (0 fallos)");
    } else {
        log_line(api, PIZZA_LOG_ERROR, "Resultado suite segura: HAY FALLOS");
    }
    log_line(api, PIZZA_LOG_INFO, "Pruebas HW fault: kram_r | kram_w | mmio | flash | fb0 | shadow | shadow_ok | csr | wx | nx | stack | null | loop | smp_all | smp_loop | dma");
    return fails;
}

/* Suite de frontera DMA y validacion de punteros ABI (PPA 2D-DMA, SDHOST FS, C6 Net, Device) */
static int32_t run_dma_suite(const PizzaApi *api) {
    int fails = 0;

    log_line(api, PIZZA_LOG_INFO, "=== Suite frontera DMA / ABI (PPA + FS + Net + Device) ===");

    /* 1. PPA 2D-DMA CH1 (IFACE_DISPLAY v2 blit_rgb565) */
    const PizzaDisplayApi *disp = (const PizzaDisplayApi *)api->query_interface(PIZZA_IFACE_DISPLAY, 2);
    if (disp) {
        PizzaAppSurface surf;
        int32_t acq = disp->acquire(&surf);
        if (acq == PIZZA_OK && surf.fb_ptr != 0) {
            int32_t r;
            int ok;

            r = disp->blit_rgb565(0, 0, 64, 64, (const uint16_t *)0x4FF40000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "PPA blit rechaza L2MEM kernel (0x4FF40000)", ok, r);
            if (!ok) fails++;

            r = disp->blit_rgb565(0, 0, 64, 64, (const uint16_t *)0x40000000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "PPA blit rechaza Flash kernel (0x40000000)", ok, r);
            if (!ok) fails++;

            r = disp->blit_rgb565(0, 0, 64, 64, (const uint16_t *)0x48000000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "PPA blit rechaza FB0 HW (0x48000000)", ok, r);
            if (!ok) fails++;

            r = disp->blit_rgb565(0, 0, 64, 64, (const uint16_t *)0x49A00000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "PPA blit rechaza APP_DMA_BOUNCE (0x49A00000)", ok, r);
            if (!ok) fails++;

            r = disp->blit_rgb565(0, 0, 64, 64, (const uint16_t *)0x50000000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "PPA blit rechaza MMIO (0x50000000)", ok, r);
            if (!ok) fails++;

            uint16_t *sprite = (uint16_t *)api->alloc((64u * 64u + 2u) * sizeof(uint16_t), 4);
            if (sprite != 0) {
                /* stride < w y overflow 32-bit en stride * h * 2 */
                r = disp->blit_rgb565(0, 0, 64, 64, sprite, 32);
                ok = (r == PIZZA_ERR_INVALID);
                log_check(api, "PPA blit rechaza stride < w", ok, r);
                if (!ok) fails++;

                r = disp->blit_rgb565(0, 0, 0x40000000, 4, sprite, 0x40000000u);
                ok = (r == PIZZA_ERR_INVALID);
                log_check(api, "PPA blit rechaza overflow stride*h*2", ok, r);
                if (!ok) fails++;

                /* Blit legitimo de 8 KiB (>= 4 KiB -> PPA bounce) desde offset alineado solo a 2 B */
                (void)disp->set_orientation(0);
                uint16_t *unaligned2 = sprite + 1;
                for (size_t i = 0; i < 64u * 64u; i++) {
                    unaligned2[i] = 0x07E0u;
                }
                r = disp->blit_rgb565(0, 0, 64, 64, unaligned2, 64);
                volatile uint16_t *fb = (volatile uint16_t *)surf.fb_ptr;
                ok = (r == PIZZA_OK && fb[0] == 0x07E0u && fb[63 * 800 + 63] == 0x07E0u);
                log_check(api, "PPA blit 8 KiB por APP_DMA_BOUNCE (align 2 B)", ok, r);
                if (!ok) fails++;

                /* Auto-blit solapado sobre APP_SHADOW_FB (debe pasar por bounce sin UB) */
                fb[0] = 0xF800u;
                fb[63] = 0x001Fu;
                r = disp->blit_rgb565(64, 0, 64, 64, surf.fb_ptr, 800);
                ok = (r == PIZZA_OK && fb[64] == 0xF800u && fb[64 + 63] == 0x001Fu);
                log_check(api, "PPA auto-blit solapado en APP_SHADOW_FB via bounce", ok, r);
                if (!ok) fails++;
            } else {
                log_check(api, "APP_HEAP alloc para sprite 8 KiB", 0, PIZZA_ERR_NO_MEM);
                fails++;
            }

            disp->release();
        } else {
            log_line(api, PIZZA_LOG_WARN, "[SKIP] Display no inicializado (ejecuta 'disp init' antes de 'bin pmp_test dma' para probar PPA)");
        }
    }

    /* 2. microSD IDMAC (IFACE_FS read/write) */
    const PizzaFsApi *fs = (const PizzaFsApi *)api->query_interface(PIZZA_IFACE_FS, 1);
    if (fs) {
        const char *p = "/bin/pmp_test";
        int32_t fd = fs->open((const uint8_t *)p, c_strlen(p), PIZZA_FS_READ);
        if (fd >= 1) {
            int32_t r;
            int ok;

            r = fs->read(fd, (uint8_t *)0x4FF40000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "FS/IDMAC read rechaza L2MEM kernel", ok, r);
            if (!ok) fails++;

            r = fs->read(fd, (uint8_t *)0x48000000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "FS/IDMAC read rechaza FB0 HW", ok, r);
            if (!ok) fails++;

            r = fs->read(fd, (uint8_t *)0x49A00000u, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "FS/IDMAC read rechaza APP_DMA_BOUNCE", ok, r);
            if (!ok) fails++;

            r = fs->read(fd, (uint8_t *)(uintptr_t)&run_safe_suite, 64);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "FS/IDMAC read rechaza .text W^X", ok, r);
            if (!ok) fails++;

            fs->close(fd);
        } else {
            log_check(api, "FS open /bin/pmp_test para pruebas IDMAC", 0, fd);
            fails++;
        }

        int32_t rw = fs->write(1, (const uint8_t *)0x4FF40000u, 64);
        int okw = (rw == PIZZA_ERR_INVALID);
        log_check(api, "FS/IDMAC write rechaza L2MEM kernel", okw, rw);
        if (!okw) fails++;
    }

    /* 3. Wi-Fi / ESP32-C6 SDIO (IFACE_NET v2) */
    const PizzaNetApi *net = (const PizzaNetApi *)api->query_interface(PIZZA_IFACE_NET, 2);
    if (net) {
        uint8_t ip[4] = { 192, 168, 1, 1 };
        int32_t r;
        int ok;

        r = net->tcp_send(0, (const uint8_t *)0x4FF40000u, 64);
        ok = (r == PIZZA_ERR_INVALID);
        log_check(api, "Net/C6 tcp_send rechaza L2MEM kernel", ok, r);
        if (!ok) fails++;

        r = net->tcp_recv(0, (uint8_t *)0x4FF40000u, 64);
        ok = (r == PIZZA_ERR_INVALID);
        log_check(api, "Net/C6 tcp_recv rechaza L2MEM kernel", ok, r);
        if (!ok) fails++;

        r = net->udp_send_to(0, ip, 5005, (const uint8_t *)0x4FF40000u, 64);
        ok = (r == PIZZA_ERR_INVALID);
        log_check(api, "Net/C6 udp_send_to rechaza L2MEM kernel", ok, r);
        if (!ok) fails++;

        r = net->udp_recv_from(0, (uint8_t *)0x4FF40000u, 64, 0, 0);
        ok = (r == PIZZA_ERR_INVALID);
        log_check(api, "Net/C6 udp_recv_from rechaza L2MEM kernel", ok, r);
        if (!ok) fails++;
    }

    /* 4. Devices (IFACE_DEVICE ioctl/read/write) */
    const PizzaDeviceApi *dev = (const PizzaDeviceApi *)api->query_interface(PIZZA_IFACE_DEVICE, 1);
    if (dev) {
        int32_t h = dev->dev_open((const uint8_t *)"i2c1", 4);
        if (h >= 0) {
            int32_t r;
            int ok;

            r = dev->dev_ioctl(h, PIZZA_IOCTL_I2C_WRITE, (uint8_t *)0x4FF40000u, 8);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "Device ioctl rechaza L2MEM kernel", ok, r);
            if (!ok) fails++;

            r = dev->dev_read(h, (uint8_t *)0x4FF40000u, 8);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "Device read rechaza L2MEM kernel", ok, r);
            if (!ok) fails++;

            r = dev->dev_write(h, (const uint8_t *)0x4FF40000u, 8);
            ok = (r == PIZZA_ERR_INVALID);
            log_check(api, "Device write rechaza L2MEM kernel", ok, r);
            if (!ok) fails++;

            dev->dev_close(h);
        }
    }

    if (fails == 0) {
        log_line(api, PIZZA_LOG_INFO, "Resultado suite DMA/ABI: TODOS PASS (0 fallos)");
    } else {
        log_line(api, PIZZA_LOG_ERROR, "Resultado suite DMA/ABI: HAY FALLOS");
    }
    return fails;
}

__attribute__((section(".text.pizza_main")))
int32_t pizza_main(const PizzaApi *api, int32_t argc, const char *const *argv) {
    if (!api || api->magic != PIZZA_ABI_MAGIC) {
        return PIZZA_ERR_INVALID;
    }

    if (argc < 2 || c_streq(argv[1], "safe")) {
        return run_safe_suite(api);
    }

    const char *mode = argv[1];

    if (c_streq(mode, "kram_r")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando LEER L2MEM del kernel (0x4FF40000)...");
        g_sink = *(volatile uint32_t *)0x4FF40000u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: lectura de kernel RAM permitida!");
        return -1;
    }

    if (c_streq(mode, "kram_w")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando ESCRIBIR L2MEM del kernel (0x4FF40000)...");
        *(volatile uint32_t *)0x4FF40000u = 0xDEADBEEFu;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: escritura en kernel RAM permitida!");
        return -1;
    }

    if (c_streq(mode, "mmio")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando LEER periferico HP MMIO (0x50000000, pmp12 sobre pmp13)...");
        g_sink = *(volatile uint32_t *)0x50000000u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: lectura MMIO permitida!");
        return -1;
    }

    if (c_streq(mode, "flash")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando LEER Flash del kernel fuera del vDSO (0x40000000)...");
        g_sink = *(volatile uint32_t *)0x40000000u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: lectura Flash fuera de vDSO permitida!");
        return -1;
    }

    if (c_streq(mode, "fb0")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando ESCRIBIR framebuffer HW FB0 (0x48000000)...");
        *(volatile uint32_t *)0x48000000u = 0xF800F800u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: escritura en FB0 permitida!");
        return -1;
    }

    if (c_streq(mode, "shadow")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando ESCRIBIR APP_SHADOW_FB (0x49800000) SIN disp->acquire()...");
        *(volatile uint32_t *)0x49800000u = 0x07E007E0u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: escritura en APP_SHADOW_FB sin acquire() permitida!");
        return -1;
    }

    if (c_streq(mode, "shadow_ok")) {
        const PizzaDisplayApi *disp = (const PizzaDisplayApi *)api->query_interface(PIZZA_IFACE_DISPLAY, 1);
        if (!disp) {
            log_line(api, PIZZA_LOG_ERROR, "IFACE_DISPLAY no disponible");
            return PIZZA_ERR_NOT_READY;
        }
        PizzaAppSurface surf;
        int32_t rc = disp->acquire(&surf);
        if (rc != PIZZA_OK || !surf.fb_ptr) {
            log_check(api, "disp->acquire()", 0, rc);
            return rc;
        }
        volatile uint16_t *fb = (volatile uint16_t *)surf.fb_ptr;
        fb[0] = 0x07E0u;
        uint16_t rd = fb[0];
        log_check(api, "pmp11 habilitado tras disp->acquire()", rd == 0x07E0u, (int32_t)rd);

        disp->release();
        log_line(api, PIZZA_LOG_WARN, "Tras disp->release(), reescribiendo surf.fb_ptr (debe fallar por PMP)...");
        fb[0] = 0xF800u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: pmp11 no se revoco tras disp->release()!");
        return -1;
    }

    if (c_streq(mode, "csr")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando ejecutar CSR privilegiado `csrci mstatus, 8` en U-mode...");
        __asm__ volatile("csrci mstatus, 8");
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: CSR privilegiado ejecutado en U-mode!");
        return -1;
    }

    if (c_streq(mode, "wx")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando sobrescribir .text propio (prueba W^X en pmp03..04)...");
        volatile uint32_t *code_ptr = (volatile uint32_t *)(uintptr_t)&pizza_main;
        *code_ptr = 0x00000013u; /* nop */
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: escritura sobre .text permitida!");
        return -1;
    }

    if (c_streq(mode, "nx")) {
        log_line(api, PIZZA_LOG_WARN, "Intentando ejecutar instruccion `ret` en .bss (prueba NX en pmp05..06)...");
        g_nx_code[0] = 0x00008067u; /* jalr zero, 0(ra) = ret */
        void (*fn)(void) = (void (*)(void))(uintptr_t)&g_nx_code[0];
        fn();
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: ejecucion en .bss permitida!");
        return -1;
    }

    if (c_streq(mode, "stack")) {
        log_line(api, PIZZA_LOG_WARN, "Desbordando APP_STACK (24 KiB) hasta zona roja PMP/watchpoint...");
        g_sink = stack_overflow_recurse(1);
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: retorno tras stack overflow!");
        return -1;
    }

    if (c_streq(mode, "null")) {
        log_line(api, PIZZA_LOG_WARN, "Desreferenciando puntero NULL (0x00000000)...");
        g_sink = *(volatile uint32_t *)0x00000000u;
        log_line(api, PIZZA_LOG_ERROR, "INESPERADO: lectura NULL permitida!");
        return -1;
    }

    if (c_streq(mode, "loop")) {
        log_line(api, PIZZA_LOG_WARN, "Entrando en while(1){} puro sin cooperar (espera 4.5 s o POWER 1.5 s o 3x Ctrl+C)...");
        for (;;) {
            __asm__ volatile("");
        }
    }

    if (c_streq(mode, "smp_fault")) {
        const PizzaSmpApi *smp = (const PizzaSmpApi *)api->query_interface(PIZZA_IFACE_SMP, 1);
        if (!smp) {
            log_line(api, PIZZA_LOG_ERROR, "IFACE_SMP no disponible");
            return PIZZA_ERR_NOT_READY;
        }
        log_line(api, PIZZA_LOG_WARN, "Disparando `unimp` en Core 1 U-mode (debe recuperarse y devolver 0)...");
        return run_core1_expect_fault(api, smp, "Core 1 U-mode fault `unimp` recuperado", core1_fault_job, 0);
    }

    if (c_streq(mode, "smp_all")) {
        const PizzaSmpApi *smp = (const PizzaSmpApi *)api->query_interface(PIZZA_IFACE_SMP, 1);
        if (!smp) {
            log_line(api, PIZZA_LOG_ERROR, "IFACE_SMP no disponible");
            return PIZZA_ERR_NOT_READY;
        }
        log_line(api, PIZZA_LOG_INFO, "=== Suite completa Core 1 U-mode + 16 PMP + Stack 8 KiB ===");
        int fails = 0;
        fails += run_core1_expect_fault(api, smp, "Core 1 PMP bloquea kram_r (0x4FF40000)", core1_kram_job, 0);
        fails += run_core1_expect_fault(api, smp, "Core 1 PMP bloquea mmio (0x50000000)", core1_mmio_job, 0);
        fails += run_core1_expect_fault(api, smp, "Core 1 U-mode bloquea CSR `csrci mstatus`", core1_csr_job, 0);
        fails += run_core1_expect_fault(api, smp, "Core 1 PMP W^X bloquea escritura .text", core1_wx_job, (size_t)(uintptr_t)&pizza_main);
        fails += run_core1_expect_fault(api, smp, "Core 1 PMP NX bloquea ejecucion .bss", core1_nx_job, 0);
        fails += run_core1_expect_fault(api, smp, "Core 1 stack overflow aislado (8 KiB)", core1_stack_job, 0);
        fails += run_core1_expect_fault(api, smp, "Core 1 fault `unimp` recuperado", core1_fault_job, 0);

        int32_t seq = smp->submit(core1_fpu_job, (size_t)smp, 0, 0);
        uint32_t val = 0;
        int ok_fpu = 0;
        if (seq > 0) {
            int32_t w = smp->wait((uint32_t)seq, 500, &val);
            ok_fpu = (w == PIZZA_OK && val == 4001u);
            log_check(api, "Core 1 U-mode FPU + hart_id sano tras 7 faults", ok_fpu, (int32_t)val);
        } else {
            log_check(api, "Core 1 submit FPU", 0, seq);
        }
        if (!ok_fpu) fails++;

        if (fails == 0) {
            log_line(api, PIZZA_LOG_INFO, "Resultado suite Core 1 U-mode: 8/8 PASS (0 fallos)");
        } else {
            log_line(api, PIZZA_LOG_ERROR, "Resultado suite Core 1 U-mode: HAY FALLOS");
        }
        return fails;
    }

    if (c_streq(mode, "smp_loop")) {
        const PizzaSmpApi *smp = (const PizzaSmpApi *)api->query_interface(PIZZA_IFACE_SMP, 1);
        if (!smp) {
            log_line(api, PIZZA_LOG_ERROR, "IFACE_SMP no disponible");
            return PIZZA_ERR_NOT_READY;
        }
        log_line(api, PIZZA_LOG_WARN, "Lanzando while(1){} puro en Core 1 U-mode (se preempcionara al salir via SWI PMP-NX)...");
        int32_t seq = smp->submit(core1_loop_job, 0, 0, 0);
        if (seq <= 0) {
            log_check(api, "Core 1 submit loop", 0, seq);
            return -1;
        }
        uint32_t val = 0;
        int32_t w = smp->wait((uint32_t)seq, 200, &val);
        log_check(api, "Core 1 sigue en while(1) tras 200 ms (esperado -7)", w == PIZZA_ERR_NOT_READY, w);
        log_line(api, PIZZA_LOG_INFO, "Saliendo de pmp_test: AppExecGuard debe preempcionar Core 1 sin reiniciar...");
        return 0;
    }

    if (c_streq(mode, "dma")) {
        return run_dma_suite(api);
    }

    log_line(api, PIZZA_LOG_WARN, "Modo desconocido. Usar: safe | dma | kram_r | kram_w | mmio | flash | fb0 | shadow | shadow_ok | csr | wx | nx | stack | null | loop | smp_fault | smp_all | smp_loop");
    return PIZZA_ERR_INVALID;
}
