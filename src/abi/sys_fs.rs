//! Syscalls ABI del sistema de archivos VFS/FAT32 (IFACE_FS v3).

use super::guard::*;
use super::registry::{FS_BACKEND, FsBackend};
use super::types::*;
// --- FS (delegado a `FS_BACKEND`) ---

fn get_fs() -> Option<FsBackend> {
    critical_section::with(|cs| *FS_BACKEND.borrow_ref(cs))
}

pub(crate) extern "C" fn abi_fs_open(path_ptr: *const u8, path_len: usize, mode: u32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if mode != FS_MODE_READ && is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.open)(path, mode)
    })
}

pub(crate) extern "C" fn abi_fs_open_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        (fs.open_dir)(path)
    })
}

pub(crate) extern "C" fn abi_fs_read(fd: i32, out_ptr: *mut u8, out_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(out) = (unsafe { slice_mut_from_c(out_ptr, out_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.read)(fd, out)
    })
}

pub(crate) extern "C" fn abi_fs_write(fd: i32, data_ptr: *const u8, data_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(data) = (unsafe { slice_from_c(data_ptr, data_len) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.write)(fd, data)
    })
}

pub(crate) extern "C" fn abi_fs_seek(fd: i32, offset: i32, whence: u32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        (fs.seek)(fd, offset, whence)
    })
}

pub(crate) extern "C" fn abi_fs_readdir(fd: i32, out_entry: *mut PizzaDirEntry) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(dst) = (unsafe { typed_mut_from_c(out_entry) }) else {
            return PIZZA_ERR_INVALID;
        };
        (fs.readdir)(fd, dst)
    })
}

pub(crate) extern "C" fn abi_fs_stat(
    path_ptr: *const u8,
    path_len: usize,
    out_stat: *mut PizzaFileStat,
) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(dst) = (unsafe { typed_mut_from_c(out_stat) }) else {
            return PIZZA_ERR_INVALID;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        (fs.stat)(path, dst)
    })
}

pub(crate) extern "C" fn abi_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.remove)(path)
    })
}

pub(crate) extern "C" fn abi_fs_close(fd: i32) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        (fs.close)(fd)
    })
}

pub(crate) extern "C" fn abi_fs_rename(
    src_ptr: *const u8,
    src_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(src) =
            unsafe { slice_from_c(src_ptr, src_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        let Some(dst) =
            unsafe { slice_from_c(dst_ptr, dst_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(src) || is_protected_app_fs_write_path(dst) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.rename)(src, dst)
    })
}

pub(crate) extern "C" fn abi_fs_mkdir(path_ptr: *const u8, path_len: usize) -> i32 {
    abi_i32(|| {
        let Some(fs) = get_fs() else {
            return PIZZA_ERR_NOT_READY;
        };
        let Some(path) =
            unsafe { slice_from_c(path_ptr, path_len) }.and_then(|b| core::str::from_utf8(b).ok())
        else {
            return PIZZA_ERR_INVALID;
        };
        if is_protected_app_fs_write_path(path) {
            return PIZZA_ERR_NO_PERM;
        }
        (fs.mkdir)(path)
    })
}

