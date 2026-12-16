use core::panic::PanicInfo;

#[repr(C)]
#[allow(dead_code)]
pub struct EspAppDesc {
    magic_word: u32,
    secure_version: u32,
    reserv1: [u32; 2],
    version: [u8; 32],
    project_name: [u8; 32],
    time: [u8; 16],
    date: [u8; 16],
    idf_ver: [u8; 32],
    app_elf_sha256: [u8; 32],
    reserv2: [u32; 20],
}

const fn to_fixed_cstr<const N: usize>(s: &str) -> [u8; N] {
    let bytes = s.as_bytes();
    let mut out = [0u8; N];
    let mut i = 0;

    while i < bytes.len() && i < N - 1 {
        out[i] = bytes[i];
        i += 1;
    }

    out
}

#[used]
#[unsafe(link_section = ".rodata_desc")]
#[unsafe(export_name = "esp_app_desc")]
pub static ESP_APP_DESC: EspAppDesc = EspAppDesc {
    magic_word: 0xABCD_5432,
    secure_version: 0,
    reserv1: [0; 2],
    version: to_fixed_cstr(env!("CARGO_PKG_VERSION")),
    project_name: to_fixed_cstr(env!("CARGO_PKG_NAME")),
    time: [0; 16],
    date: [0; 16],
    idf_ver: to_fixed_cstr("rust-no-std"),
    app_elf_sha256: [0; 32],
    reserv2: [0; 20],
};

fn cstr_bytes_to_str(bytes: &'static [u8]) -> &'static str {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..len]).unwrap_or("invalid-utf8")
}

pub fn project_name() -> &'static str {
    cstr_bytes_to_str(&ESP_APP_DESC.project_name)
}

pub fn version() -> &'static str {
    cstr_bytes_to_str(&ESP_APP_DESC.version)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    esp_println::println!("\n[PANIC] {}", info);
    loop {}
}
