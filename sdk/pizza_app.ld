/*
 * pizza_app.ld — Linker script estándar para binarios nativos /bin en pizza-kernel (ESP32-P4).
 *
 * Región de código/datos del binario: PSRAM offset 4 MiB..6 MiB (0x48400000, 2 MiB).
 * El heap dinámico de la app (6..8 MiB) se gestiona mediante api->alloc().
 */

OUTPUT_ARCH(riscv)
ENTRY(pizza_main)

MEMORY
{
    APP_PSRAM (rwx) : ORIGIN = 0x48400000, LENGTH = 2M
}

SECTIONS
{
    .text : ALIGN(16)
    {
        KEEP(*(.text.pizza_main))
        *(.text .text.*)
    } > APP_PSRAM

    .rodata : ALIGN(16)
    {
        *(.rodata .rodata.* .srodata .srodata.*)
    } > APP_PSRAM

    .data : ALIGN(16)
    {
        *(.data .data.* .sdata .sdata.*)
    } > APP_PSRAM

    .bss (NOLOAD) : ALIGN(16)
    {
        __bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        __bss_end = .;
    } > APP_PSRAM

    /DISCARD/ :
    {
        *(.eh_frame*)
        *(.comment)
    }
}
