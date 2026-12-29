//! Loader estricto de binarios ELF32 RISC-V (`PT_LOAD`) hacia la arena `APP_CODE` en PSRAM.
//!
//! Valida cabecera, arquitectura (`EM_RISCV`), ABI flotante (`e_flags`, rechaza `DOUBLE`),
//! ausencia de segmentos dinámicos (`PT_DYNAMIC`/`PT_INTERP`), no solapamiento entre `PT_LOAD`,
//! entrada (`e_entry`) dentro de un segmento `PF_X` y cotas estrictas en `[APP_CODE_BASE .. APP_CODE_END)`.
//! Registra rangos `RX` (`PF_X`) y `RW` (`PF_W`) para validación ABI y futuro aislamiento PMP W^X en U-mode.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::abi::PizzaEntryFn;
use crate::platform::{cache, psram, smp};

const ELF_MAGIC: [u8; 4] = *b"\x7FELF";
const ELFCLASS32: u8 = 1;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_RISCV: u16 = 243;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;

const PF_X: u32 = 0x1;
const PF_W: u32 = 0x2;

const EF_RISCV_FLOAT_ABI_MASK: u32 = 0x0006;
const EF_RISCV_FLOAT_ABI_DOUBLE: u32 = 0x0004;

const MAX_LOAD_SEGS: usize = 16;

static PREV_LOAD_END: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    TooSmall,
    BadMagic,
    UnsupportedFormat,
    UnsupportedFloatAbi,
    UnsupportedDynamic,
    BadProgramHeaders,
    NoPsram,
    SegmentOutOfBounds,
    OverlappingSegments,
    NoLoadSegments,
    EntryOutOfBounds,
    EntryNotExecutable,
}

/// Plan de carga validado (puro, independiente de PSRAM/hardware y testeable en host).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElfPlan {
    pub entry_addr: usize,
    pub load_min: usize,
    pub load_max: usize,
    pub ro_min: usize,
    pub ro_max: usize,
    pub exec_min: usize,
    pub exec_max: usize,
    pub rw_min: usize,
    pub rw_max: usize,
    pub has_wx_split: bool,
    pub segments: usize,
    pub e_phoff: usize,
    pub e_phentsize: usize,
    pub e_phnum: usize,
}

pub struct LoadedElf {
    pub entry: PizzaEntryFn,
    pub entry_addr: usize,
    pub load_min: usize,
    pub load_max: usize,
    /// Rango no escribible (`!PF_W`: `.text` + `.rodata`) para mapear PMP `-R-X` en U-mode.
    pub ro_min: usize,
    pub ro_max: usize,
    /// Rango ejecutable (`PF_X`) validado para `entry` y `IFACE_SMP::submit`.
    pub exec_min: usize,
    pub exec_max: usize,
    /// Rango escribible (`PF_W`: `.data` + `.bss`) para buffers ABI mutables y PMP `-RW-`.
    pub rw_min: usize,
    pub rw_max: usize,
    /// `true` cuando el ELF separa limpiamente segmentos no escribibles (`!PF_W`) y `RW` (`PF_W`) sin solapar.
    pub has_wx_split: bool,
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

/// 1ª pasada pura: valida cabecera ELF32 RISC-V, ABI flotante, ausencia de segmentos dinámicos,
/// cotas estrictas dentro de `[code_base .. code_end)`, no solapamiento y partición W^X.
pub fn validate_elf32_riscv(
    elf_bytes: &[u8],
    code_base: usize,
    code_end: usize,
) -> Result<ElfPlan, ElfError> {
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

    // ESP32-P4 es RV32IMAFC (FPU de precisión simple F): rechazar binarios compilados con ABI double (`ilp32d`)
    let e_flags = read_u32_le(elf_bytes, 36);
    if (e_flags & EF_RISCV_FLOAT_ABI_MASK) == EF_RISCV_FLOAT_ABI_DOUBLE {
        return Err(ElfError::UnsupportedFloatAbi);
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

    if code_base == 0 || code_end <= code_base {
        return Err(ElfError::NoPsram);
    }

    if e_entry < code_base || e_entry >= code_end || (e_entry & 1) != 0 {
        return Err(ElfError::EntryOutOfBounds);
    }

    let mut load_count = 0usize;
    let mut load_min = usize::MAX;
    let mut load_max = 0usize;
    let mut ro_min = usize::MAX;
    let mut ro_max = 0usize;
    let mut exec_min = usize::MAX;
    let mut exec_max = 0usize;
    let mut rw_min = usize::MAX;
    let mut rw_max = 0usize;
    let mut any_wx_segment = false;
    let mut entry_in_exec = false;
    let mut seg_ranges: [(usize, usize); MAX_LOAD_SEGS] = [(0, 0); MAX_LOAD_SEGS];

    for i in 0..e_phnum {
        let off = e_phoff + i * e_phentsize;
        let p_type = read_u32_le(elf_bytes, off);
        if p_type == PT_DYNAMIC || p_type == PT_INTERP {
            return Err(ElfError::UnsupportedDynamic);
        }
        if p_type != PT_LOAD {
            continue;
        }
        let p_offset = read_u32_le(elf_bytes, off + 4) as usize;
        let p_vaddr = read_u32_le(elf_bytes, off + 8) as usize;
        let p_filesz = read_u32_le(elf_bytes, off + 16) as usize;
        let p_memsz = read_u32_le(elf_bytes, off + 20) as usize;
        let p_flags = read_u32_le(elf_bytes, off + 24);

        if p_memsz == 0 {
            continue;
        }
        if load_count >= MAX_LOAD_SEGS {
            return Err(ElfError::BadProgramHeaders);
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

        // Rechazar segmentos PT_LOAD solapados en memoria virtual
        for &(s0, s1) in &seg_ranges[..load_count] {
            if p_vaddr < s1 && s0 < mem_end {
                return Err(ElfError::OverlappingSegments);
            }
        }
        seg_ranges[load_count] = (p_vaddr, mem_end);
        load_count += 1;

        if p_vaddr < load_min {
            load_min = p_vaddr;
        }
        if mem_end > load_max {
            load_max = mem_end;
        }
        if (p_flags & PF_X) != 0 {
            if p_vaddr < exec_min {
                exec_min = p_vaddr;
            }
            if mem_end > exec_max {
                exec_max = mem_end;
            }
            if e_entry >= p_vaddr && e_entry < mem_end {
                entry_in_exec = true;
            }
        }
        if (p_flags & PF_W) != 0 {
            if p_vaddr < rw_min {
                rw_min = p_vaddr;
            }
            if mem_end > rw_max {
                rw_max = mem_end;
            }
        } else {
            if p_vaddr < ro_min {
                ro_min = p_vaddr;
            }
            if mem_end > ro_max {
                ro_max = mem_end;
            }
        }
        if (p_flags & (PF_W | PF_X)) == (PF_W | PF_X) {
            any_wx_segment = true;
        }
    }

    if load_count == 0 {
        return Err(ElfError::NoLoadSegments);
    }
    if !entry_in_exec {
        return Err(ElfError::EntryNotExecutable);
    }

    let (ro_min_out, ro_max_out) = if ro_min < ro_max {
        (ro_min, ro_max)
    } else {
        (0, 0)
    };
    let (rw_min_out, rw_max_out) = if rw_min < rw_max {
        (rw_min, rw_max)
    } else {
        (0, 0)
    };
    let ro_end_a4 = (ro_max_out + 3) & !3usize;
    let rw_start_a4 = rw_min_out & !3usize;
    let rw_end_a4 = (rw_max_out + 3) & !3usize;
    let ro_start_a4 = ro_min_out & !3usize;
    let has_wx_split = !any_wx_segment
        && ro_min_out < ro_max_out
        && (rw_min_out == 0 || ro_end_a4 <= rw_start_a4 || rw_end_a4 <= ro_start_a4);

    Ok(ElfPlan {
        entry_addr: e_entry,
        load_min,
        load_max,
        ro_min: ro_min_out,
        ro_max: ro_max_out,
        exec_min,
        exec_max,
        rw_min: rw_min_out,
        rw_max: rw_max_out,
        has_wx_split,
        segments: load_count,
        e_phoff,
        e_phentsize,
        e_phnum,
    })
}

/// Parsea `elf_bytes`, limpia memoria residual de ejecuciones previas, copia segmentos `PT_LOAD`
/// en `APP_CODE`, limpia `.bss`, sincroniza ICache en Core 0 y marca `fence.i` diferido en Core 1.
pub fn load_elf32_riscv(elf_bytes: &[u8]) -> Result<LoadedElf, ElfError> {
    let code_base = psram::app_arena::code_base();
    if code_base == 0 {
        return Err(ElfError::NoPsram);
    }
    let code_end = code_base + psram::map::APP_CODE_MAX;
    let plan = validate_elf32_riscv(elf_bytes, code_base, code_end)?;

    // Limpiar la huella previa en APP_CODE (y huecos entre segmentos) antes de cargar el nuevo ELF
    let prev_end = PREV_LOAD_END.load(Ordering::Acquire).clamp(code_base, code_end);
    let wipe_end = prev_end.max(plan.load_max);
    if wipe_end > code_base {
        unsafe {
            core::ptr::write_bytes(code_base as *mut u8, 0, wipe_end - code_base);
        }
    }

    // 2ª pasada: copiar segmentos y limpiar .bss en PSRAM
    for i in 0..plan.e_phnum {
        let off = plan.e_phoff + i * plan.e_phentsize;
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

    PREV_LOAD_END.store(plan.load_max, Ordering::Release);

    // Sincronizar DCache -> PSRAM -> ICache + fence.i en Core 0 y marcar fence.i en Core 1
    unsafe {
        cache::sync_icache_range(plan.load_min, plan.load_max - plan.load_min);
    }
    smp::request_icache_invalidate();

    let entry: PizzaEntryFn = unsafe { core::mem::transmute::<usize, PizzaEntryFn>(plan.entry_addr) };
    Ok(LoadedElf {
        entry,
        entry_addr: plan.entry_addr,
        load_min: plan.load_min,
        load_max: plan.load_max,
        ro_min: plan.ro_min,
        ro_max: plan.ro_max,
        exec_min: plan.exec_min,
        exec_max: plan.exec_max,
        rw_min: plan.rw_min,
        rw_max: plan.rw_max,
        has_wx_split: plan.has_wx_split,
        segments: plan.segments,
    })
}
