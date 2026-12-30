//! Tests de host para el validador ELF32 RISC-V W^X real (`src/abi/elf.rs`).

use crate::abi::elf::{ElfError, validate_elf32_riscv};

const CODE_BASE: usize = 0x4840_0000;
const CODE_END: usize = CODE_BASE + 2 * 1024 * 1024;

fn build_synthetic_elf(
    e_flags: u32,
    e_entry: u32,
    phdrs: &[(u32, u32, u32, u32, u32, u32)], // (type, off, vaddr, filesz, memsz, flags)
    payload_len: usize,
) -> Vec<u8> {
    let phoff = 52usize;
    let phentsize = 32usize;
    let hdr_end = phoff + phdrs.len() * phentsize;
    let mut buf = vec![0u8; hdr_end.max(payload_len)];
    buf[0..4].copy_from_slice(b"\x7FELF");
    buf[4] = 1; // ELFCLASS32
    buf[5] = 1; // ELFDATA2LSB
    buf[6] = 1; // EV_CURRENT
    buf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    buf[18..20].copy_from_slice(&243u16.to_le_bytes()); // EM_RISCV
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[24..28].copy_from_slice(&e_entry.to_le_bytes());
    buf[28..32].copy_from_slice(&(phoff as u32).to_le_bytes());
    buf[36..40].copy_from_slice(&e_flags.to_le_bytes());
    buf[40..42].copy_from_slice(&52u16.to_le_bytes());
    buf[42..44].copy_from_slice(&(phentsize as u16).to_le_bytes());
    buf[44..46].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());

    for (i, &(p_type, p_off, p_vaddr, p_filesz, p_memsz, p_flags)) in phdrs.iter().enumerate() {
        let o = phoff + i * phentsize;
        buf[o..o + 4].copy_from_slice(&p_type.to_le_bytes());
        buf[o + 4..o + 8].copy_from_slice(&p_off.to_le_bytes());
        buf[o + 8..o + 12].copy_from_slice(&p_vaddr.to_le_bytes());
        buf[o + 12..o + 16].copy_from_slice(&p_vaddr.to_le_bytes());
        buf[o + 16..o + 20].copy_from_slice(&p_filesz.to_le_bytes());
        buf[o + 20..o + 24].copy_from_slice(&p_memsz.to_le_bytes());
        buf[o + 24..o + 28].copy_from_slice(&p_flags.to_le_bytes());
        buf[o + 28..o + 32].copy_from_slice(&4096u32.to_le_bytes());
    }
    buf
}

#[test]
fn rejects_truncated_and_bad_magic_and_double_abi() {
    assert_eq!(validate_elf32_riscv(&[0; 20], CODE_BASE, CODE_END), Err(ElfError::TooSmall));

    let mut bad = build_synthetic_elf(0x2, CODE_BASE as u32, &[(1, 128, CODE_BASE as u32, 16, 16, 5)], 256);
    bad[0] = b'X';
    assert_eq!(validate_elf32_riscv(&bad, CODE_BASE, CODE_END), Err(ElfError::BadMagic));

    // EF_RISCV_FLOAT_ABI_DOUBLE (0x4) debe rechazarse en ESP32-P4 RV32IMAFC
    let dbl = build_synthetic_elf(0x4, CODE_BASE as u32, &[(1, 128, CODE_BASE as u32, 16, 16, 5)], 256);
    assert_eq!(validate_elf32_riscv(&dbl, CODE_BASE, CODE_END), Err(ElfError::UnsupportedFloatAbi));
}

#[test]
fn rejects_dynamic_overlap_oob_and_non_exec_entry() {
    // PT_DYNAMIC (2) prohibido
    let dyn_elf = build_synthetic_elf(0x2, CODE_BASE as u32, &[
        (1, 128, CODE_BASE as u32, 16, 16, 5),
        (2, 128, CODE_BASE as u32, 8, 8, 6),
    ], 256);
    assert_eq!(validate_elf32_riscv(&dyn_elf, CODE_BASE, CODE_END), Err(ElfError::UnsupportedDynamic));

    // Segmentos PT_LOAD solapados
    let ov = build_synthetic_elf(0x2, CODE_BASE as u32, &[
        (1, 128, CODE_BASE as u32, 64, 64, 5),
        (1, 128, (CODE_BASE + 32) as u32, 64, 64, 6),
    ], 256);
    assert_eq!(validate_elf32_riscv(&ov, CODE_BASE, CODE_END), Err(ElfError::OverlappingSegments));

    // Segmento fuera de APP_CODE (apuntando a L2MEM del kernel 0x4FF40000)
    let oob = build_synthetic_elf(0x2, CODE_BASE as u32, &[
        (1, 128, 0x4FF4_0000, 16, 16, 5),
    ], 256);
    assert_eq!(validate_elf32_riscv(&oob, CODE_BASE, CODE_END), Err(ElfError::SegmentOutOfBounds));

    // e_entry apuntando a segmento RW (sin PF_X)
    let nx_entry = build_synthetic_elf(0x2, CODE_BASE as u32, &[
        (1, 128, CODE_BASE as u32, 16, 16, 6), // PF_R | PF_W
    ], 256);
    assert_eq!(validate_elf32_riscv(&nx_entry, CODE_BASE, CODE_END), Err(ElfError::EntryNotExecutable));
}

#[test]
fn accepts_wx_split_and_real_repo_binaries() {
    // Sintético W^X válido: RX en 0x48400000 + RW en 0x48401000
    let ok = build_synthetic_elf(0x2, CODE_BASE as u32, &[
        (1, 128, CODE_BASE as u32, 64, 64, 5),               // R-X
        (1, 192, (CODE_BASE + 0x1000) as u32, 16, 128, 6),   // RW- (.data + .bss)
    ], 256);
    let plan = validate_elf32_riscv(&ok, CODE_BASE, CODE_END).expect("valid W^X ELF");
    assert!(plan.has_wx_split);
    assert_eq!(plan.segments, 2);
    assert_eq!(plan.ro_min, CODE_BASE);
    assert_eq!(plan.rw_min, CODE_BASE + 0x1000);
    assert_eq!(plan.rw_max, CODE_BASE + 0x1080);

    // Validar los binarios ELF32 reales del repo (C y Rust) contra el validador real del kernel
    for rel in [
        "../../sdk/examples/pmp_test/pmp_test",
        "../../sdk/examples/ui_demo/ui_demo",
        "../../sdk/examples/ui_demo_rs/ui_demo_rs",
        "../../sdk/examples/raycast_demo/raycast_demo",
    ] {
        let bytes = std::fs::read(rel).unwrap_or_else(|e| panic!("leer {rel}: {e}"));
        let p = validate_elf32_riscv(&bytes, CODE_BASE, CODE_END)
            .unwrap_or_else(|e| panic!("ELF real invalido {rel}: {e:?}"));
        assert_eq!(p.entry_addr, CODE_BASE, "{rel} entry debe ser 0x48400000");
        assert!(p.has_wx_split, "{rel} debe respetar W^X");
    }
}
