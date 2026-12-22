//! Loader estricto de binarios ELF32 RISC-V (`PT_LOAD`) hacia la arena `APP_CODE` en PSRAM.
//!
//! Valida cabecera, arquitectura (`EM_RISCV`), alineación de entrada y acota todos los segmentos
//! estrictamente dentro de `[APP_CODE_BASE .. APP_CODE_BASE + APP_CODE_MAX)` antes de escribir
//! memoria o sincronizar ICache.

use crate::abi::PizzaEntryFn;
use crate::platform::{cache, psram};

const ELF_MAGIC: [u8; 4] = *b"\x7FELF";
const ELFCLASS32: u8 = 1;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_RISCV: u16 = 243;
const PT_LOAD: u32 = 1;

#[derive(Clone, Copy, Debug)]
pub enum ElfError {
    TooSmall,
    BadMagic,
    UnsupportedFormat,
    BadProgramHeaders,
    NoPsram,
    SegmentOutOfBounds,
    NoLoadSegments,
    EntryOutOfBounds,
}

pub struct LoadedElf {
    pub entry: PizzaEntryFn,
    pub entry_addr: usize,
    pub load_min: usize,
    pub load_max: usize,
    pub segments: usize,
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Parsea `elf_bytes`, copia segmentos `PT_LOAD` en `APP_CODE`, limpia `.bss` y sincroniza ICache.
pub fn load_elf32_riscv(elf_bytes: &[u8]) -> Result<LoadedElf, ElfError> {
    if elf_bytes.len() < 52 {
        return Err(ElfError::TooSmall);
    }
    if elf_bytes[0..4] != ELF_MAGIC {
        return Err(ElfError::BadMagic);
    }
    if elf_bytes[4] != ELFCLASS32 || elf_bytes[5] != ELFDATA2LSB {
        return Err(ElfError::UnsupportedFormat);
    }

    let e_type = read_u16_le(elf_bytes, 16);
    let e_machine = read_u16_le(elf_bytes, 18);
    if e_type != ET_EXEC || e_machine != EM_RISCV {
        return Err(ElfError::UnsupportedFormat);
    }

    let e_entry = read_u32_le(elf_bytes, 24) as usize;
    let e_phoff = read_u32_le(elf_bytes, 28) as usize;
    let e_phentsize = read_u16_le(elf_bytes, 42) as usize;
    let e_phnum = read_u16_le(elf_bytes, 44) as usize;

    if e_phentsize < 32 || e_phnum == 0 || e_phnum > 32 {
        return Err(ElfError::BadProgramHeaders);
    }
    let ph_total = e_phentsize
        .checked_mul(e_phnum)
        .and_then(|n| e_phoff.checked_add(n))
        .ok_or(ElfError::BadProgramHeaders)?;
    if ph_total > elf_bytes.len() {
        return Err(ElfError::BadProgramHeaders);
    }

    let code_base = psram::app_arena::code_base();
    if code_base == 0 {
        return Err(ElfError::NoPsram);
    }
    let code_end = code_base + psram::map::APP_CODE_MAX;

    if e_entry < code_base || e_entry >= code_end || (e_entry & 1) != 0 {
        return Err(ElfError::EntryOutOfBounds);
    }

    // 1ª pasada: validar TODOS los segmentos PT_LOAD antes de tocar PSRAM
    let mut load_count = 0usize;
    let mut load_min = usize::MAX;
    let mut load_max = 0usize;

    for i in 0..e_phnum {
        let off = e_phoff + i * e_phentsize;
        let p_type = read_u32_le(elf_bytes, off);
        if p_type != PT_LOAD {
            continue;
        }
        let p_offset = read_u32_le(elf_bytes, off + 4) as usize;
        let p_vaddr = read_u32_le(elf_bytes, off + 8) as usize;
        let p_filesz = read_u32_le(elf_bytes, off + 16) as usize;
        let p_memsz = read_u32_le(elf_bytes, off + 20) as usize;

        if p_memsz == 0 {
            continue;
        }
        if p_filesz > p_memsz {
            return Err(ElfError::SegmentOutOfBounds);
        }
        let file_end = p_offset
            .checked_add(p_filesz)
            .ok_or(ElfError::SegmentOutOfBounds)?;
        if file_end > elf_bytes.len() {
            return Err(ElfError::SegmentOutOfBounds);
        }
        let mem_end = p_vaddr
            .checked_add(p_memsz)
            .ok_or(ElfError::SegmentOutOfBounds)?;
        if p_vaddr < code_base || mem_end > code_end {
            return Err(ElfError::SegmentOutOfBounds);
        }

        load_count += 1;
        if p_vaddr < load_min {
            load_min = p_vaddr;
        }
        if mem_end > load_max {
            load_max = mem_end;
        }
    }

    if load_count == 0 {
        return Err(ElfError::NoLoadSegments);
    }

    // 2ª pasada: copiar segmentos y limpiar .bss en PSRAM
    for i in 0..e_phnum {
        let off = e_phoff + i * e_phentsize;
        if read_u32_le(elf_bytes, off) != PT_LOAD {
            continue;
        }
        let p_offset = read_u32_le(elf_bytes, off + 4) as usize;
        let p_vaddr = read_u32_le(elf_bytes, off + 8) as usize;
        let p_filesz = read_u32_le(elf_bytes, off + 16) as usize;
        let p_memsz = read_u32_le(elf_bytes, off + 20) as usize;
        if p_memsz == 0 {
            continue;
        }

        unsafe {
            let dst = p_vaddr as *mut u8;
            if p_filesz > 0 {
                core::ptr::copy_nonoverlapping(elf_bytes.as_ptr().add(p_offset), dst, p_filesz);
            }
            let bss_len = p_memsz - p_filesz;
            if bss_len > 0 {
                core::ptr::write_bytes(dst.add(p_filesz), 0, bss_len);
            }
        }
    }

    // Sincronizar DCache -> PSRAM -> ICache + fence.i antes de saltar
    unsafe {
        cache::sync_icache_range(load_min, load_max - load_min);
    }

    let entry: PizzaEntryFn = unsafe { core::mem::transmute::<usize, PizzaEntryFn>(e_entry) };
    Ok(LoadedElf {
        entry,
        entry_addr: e_entry,
        load_min,
        load_max,
        segments: load_count,
    })
}
