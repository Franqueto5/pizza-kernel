//! Tests de host para la frontera ABI/DMA (`src/abi/bounds.rs`):
//! validación de punteros de usuario, rechazo de regiones de kernel/DMA/MMIO,
//! chequeo de overflow/solapamiento en `blit_rgb565` y protección de rutas FS.

use crate::abi::bounds::{
    AppMemMap, check_blit_bounds, is_protected_app_fs_write_path, ranges_overlap,
    validate_app_range_with,
};

fn sample_app_map() -> AppMemMap {
    AppMemMap {
        active: true,
        load_min: 0x4840_0000,
        load_max: 0x4841_4000,
        exec_min: 0x4840_0000,
        exec_max: 0x4841_0000,
        rw_min: 0x4841_0000,
        rw_max: 0x4841_4000,
        stack_guard_end: 0x4FF4_D400, // 256 B de zona roja en 0x4FF4_D300..0x4FF4_D400
        stack_usable_top: 0x4FF5_3100,
        stack_end: 0x4FF5_3300,       // bloque argv en 0x4FF5_3100..0x4FF5_3300
    }
}

#[test]
fn rejects_kernel_dma_mmio_flash_fb0_and_enforces_wx_and_redzone() {
    let m = sample_app_map();
    let heap_base = 0x4860_0000usize;
    let heap_used = 4096usize;
    let shadow_fb = Some((0x4980_0000usize, 0x4980_0000usize + 2_048_000usize));

    // Regiones legítimas de la app
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4840_0000, 64, 4, false)); // .text R
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4840_0000, 64, 4, true)); // .text W (W^X)
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4841_0000, 64, 4, true));  // .data/.bss RW
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4860_0000, 4096, 4, true)); // APP_HEAP usado
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4860_0000, 4097, 1, false)); // 1 B pasado del heap
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4FF4_D400, 256, 4, true)); // APP_STACK usable
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4FF5_3100, 32, 1, false)); // argv R
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4FF5_3100, 32, 1, true)); // argv W bloqueado
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4FF4_D3FC, 4, 4, true));  // zona roja stack

    // Regiones prohibidas (kernel RAM, Flash, FB0/FB1, APP_DMA_BOUNCE, MMIO, NULL)
    for &bad_addr in &[
        0x0000_0000usize, // NULL
        0x4000_0000usize, // Flash kernel
        0x4800_0000usize, // FB0 hardware
        0x4820_0000usize, // FB1 hardware
        0x4880_0000usize, // NET_DL PSRAM
        0x4900_0000usize, // MEDIA_RAW PSRAM
        0x49A0_0000usize, // APP_DMA_BOUNCE (26..28 MiB, exclusivo DMA del kernel)
        0x4FF4_0000usize, // L2MEM del kernel
        0x5000_0000usize, // HP MMIO periféricos
    ] {
        assert!(
            !validate_app_range_with(&m, heap_base, heap_used, shadow_fb, bad_addr, 64, 1, false),
            "debe rechazar lectura en 0x{:08X}",
            bad_addr
        );
        assert!(
            !validate_app_range_with(&m, heap_base, heap_used, shadow_fb, bad_addr, 64, 1, true),
            "debe rechazar escritura en 0x{:08X}",
            bad_addr
        );
    }

    // APP_SHADOW_FB solo permitido cuando la app adquirió pantalla
    assert!(validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4980_0000, 1600, 2, true));
    assert!(!validate_app_range_with(&m, heap_base, heap_used, None, 0x4980_0000, 1600, 2, false));

    // Alineación y desbordamiento aritmético
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, 0x4860_0001, 4, 2, false));
    assert!(!validate_app_range_with(&m, heap_base, heap_used, shadow_fb, usize::MAX - 8, 16, 1, false));

    // Mapa inactivo siempre rechaza
    let inactive = AppMemMap::empty();
    assert!(!validate_app_range_with(&inactive, heap_base, heap_used, shadow_fb, 0x4860_0000, 16, 4, false));
}

#[test]
fn blit_bounds_overlap_and_protected_fs_paths() {
    // Geometría válida y default stride=0 -> w
    assert_eq!(check_blit_bounds(100, 50, 0), Some((100, 5000)));
    assert_eq!(check_blit_bounds(100, 50, 128), Some((128, 6400)));

    // Rechazos: w/h <= 0, stride < w, overflow en stride*h*2
    assert_eq!(check_blit_bounds(0, 10, 0), None);
    assert_eq!(check_blit_bounds(10, -1, 0), None);
    assert_eq!(check_blit_bounds(100, 10, 64), None);
    assert_eq!(check_blit_bounds(i32::MAX, i32::MAX, u32::MAX), None);

    // Detección de solapamiento (previene aliasing UB contra APP_SHADOW_FB)
    let fb_start = 0x4980_0000usize;
    let fb_len = 2_048_000usize;
    let bounce_start = 0x49A0_0000usize;
    assert!(ranges_overlap(fb_start, 4096, fb_start, fb_len));
    assert!(ranges_overlap(fb_start + fb_len - 16, 32, fb_start, fb_len));
    assert!(!ranges_overlap(bounce_start, 4096, fb_start, fb_len));
    assert!(!ranges_overlap(0x4860_0000, 4096, fb_start, fb_len));
    assert!(ranges_overlap(usize::MAX - 4, 16, fb_start, fb_len)); // conservador ante wrap

    // Protección de rutas del sistema desde /bin
    assert!(is_protected_app_fs_write_path("/bin/pmp_test"));
    assert!(is_protected_app_fs_write_path("/BIN/evil"));
    assert!(is_protected_app_fs_write_path("/cfg/init.rc"));
    assert!(is_protected_app_fs_write_path("/cfg/INIT.RC"));
    assert!(is_protected_app_fs_write_path("/logs/../bin/x"));
    assert!(is_protected_app_fs_write_path("/logs/~PIZZADL.PRT"));
    assert!(!is_protected_app_fs_write_path("/cfg/app.cfg"));
    assert!(!is_protected_app_fs_write_path("/logs/demo.log"));
}
