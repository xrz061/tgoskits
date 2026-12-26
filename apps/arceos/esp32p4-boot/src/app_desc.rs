//! ESP-IDF application descriptor (`esp_app_desc_t`) required by `espflash` and
//! the ESP32-P4 second-stage bootloader for Flash XIP images.

/// Standard 256-byte `esp_app_desc_t` placed at the start of the DROM segment.
#[repr(C)]
pub struct EspAppDesc {
    pub magic_word: u32,
    pub secure_version: u32,
    pub reserv1: [u32; 2],
    pub version: [u8; 32],
    pub project_name: [u8; 32],
    pub time: [u8; 16],
    pub date: [u8; 16],
    pub idf_ver: [u8; 32],
    pub app_elf_sha256: [u8; 32],
    pub min_efuse_blk_rev_full: u16,
    pub max_efuse_blk_rev_full: u16,
    pub mmu_page_size: u8,
    pub reserv3: [u8; 3],
    pub reserv2: [u32; 18],
}

const _: () = assert!(core::mem::size_of::<EspAppDesc>() == 256);

const fn copy_str<const N: usize>(s: &str) -> [u8; N] {
    let mut buf = [0u8; N];
    let bytes = s.as_bytes();
    let len = if bytes.len() < N - 1 {
        bytes.len()
    } else {
        N - 1
    };
    let mut i = 0;
    while i < len {
        buf[i] = bytes[i];
        i += 1;
    }
    buf
}

#[unsafe(link_section = ".rodata_desc")]
#[unsafe(no_mangle)]
#[used]
pub static ESP_APP_DESC: EspAppDesc = EspAppDesc {
    magic_word: 0xABCD_5432,
    secure_version: 0,
    reserv1: [0; 2],
    version: copy_str("0.1.0"),
    project_name: copy_str("arceos-esp32p4"),
    time: copy_str("00:00:00"),
    date: copy_str("2026-12-25"),
    idf_ver: copy_str("v5.5"),
    app_elf_sha256: [0; 32],
    min_efuse_blk_rev_full: 0,
    max_efuse_blk_rev_full: 199,
    mmu_page_size: 16, // 64 KB MMU page size
    reserv3: [0; 3],
    reserv2: [0; 18],
};
