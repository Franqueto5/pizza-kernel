/*
 * pizza_app.ld — Linker script estándar para binarios nativos /bin en pizza-kernel (ESP32-P4).
 *
 * Región de código/datos del binario: PSRAM offset 4 MiB..6 MiB (0x48400000, 2 MiB).
 * El heap dinámico de la app (6..8 MiB) se gestiona mediante api->alloc().
 *
 * Separación W^X (Fase 32, preparada para PMP en U-mode):
 * - Segmento `rx` (PF_R | PF_X = 5): .text, .rodata, .data.rel.ro
 * - Segmento `rw` (PF_R | PF_W = 6): .data, .bss (alineado a página de 4 KiB)
 */

OUTPUT_ARCH(riscv)
ENTRY(pizza_main)

MEMORY
{
    APP_PSRAM (rwx) : ORIGIN = 0x48400000, LENGTH = 2M
}

PHDRS
{
    rx PT_LOAD FLAGS(5); /* PF_R | PF_X */
    rw PT_LOAD FLAGS(6); /* PF_R | PF_W */
}

SECTIONS
{
    .text : ALIGN(16)
    {
        KEEP(*(.text.pizza_main))
        *(.text .text.*)
    } > APP_PSRAM :rx

    .rodata : ALIGN(16)
    {
        *(.rodata .rodata.* .srodata .srodata.*)
        *(.data.rel.ro .data.rel.ro.*)
    } > APP_PSRAM :rx

    __rw_start = ALIGN(4096);

    .data __rw_start : ALIGN(16)
    {
        *(.data .data.* .sdata .sdata.*)
    } > APP_PSRAM :rw

    .bss (NOLOAD) : ALIGN(16)
    {
        __bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        __bss_end = .;
    } > APP_PSRAM :rw

    /DISCARD/ :
    {
        *(.eh_frame*)
        *(.comment)
    }
}
