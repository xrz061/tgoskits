//! Static ArceOS platform crate for ESP32-P4 (revision v1.3, RV32IMAFC M-mode).

#![no_std]

#[cfg(target_arch = "riscv32")]
#[macro_use]
extern crate ax_plat;

#[cfg(target_arch = "riscv32")]
mod console;
#[cfg(target_arch = "riscv32")]
mod cpu;
#[cfg(target_arch = "riscv32")]
pub mod display;
#[cfg(target_arch = "riscv32")]
mod font;
#[cfg(target_arch = "riscv32")]
mod init;
#[cfg(target_arch = "riscv32")]
mod irq;
#[cfg(target_arch = "riscv32")]
mod mem;
#[cfg(target_arch = "riscv32")]
mod platform;
#[cfg(target_arch = "riscv32")]
mod power;
#[cfg(target_arch = "riscv32")]
mod timer;

#[cfg(target_arch = "riscv32")]
mod rv32 {
    use core::{arch::naked_asm, num::NonZeroU32, ptr::NonNull};

    use ax_memory_addr::VirtAddr;

    const WDT_WKEY: u32 = 0x50D8_3AA1;
    const LP_WDT_CONFIG0_REG: usize = 0x5011_6000;
    const LP_WDT_WPROTECT_REG: usize = 0x5011_6018;
    const LP_WDT_SWD_CONFIG_REG: usize = 0x5011_601C;
    const LP_WDT_SWD_WPROTECT_REG: usize = 0x5011_6020;
    const LP_WDT_SWD_AUTO_FEED_EN: u32 = 1 << 18;
    const LP_WDT_SWD_DISABLE: u32 = 1 << 30;
    const TIMG0_BASE: usize = 0x500C_2000;
    const TIMG1_BASE: usize = 0x500C_3000;
    const TIMG_WDTCONFIG0_OFFSET: usize = 0x48;
    const TIMG_WDTWPROTECT_OFFSET: usize = 0x64;

    unsafe extern "C" {
        fn boot_stack();
        fn boot_stack_top();
        fn __cpu0_percpu_area();
    }

    /// Hardware entry point placed in `.text.init` at the image load address.
    ///
    /// # Safety
    ///
    /// Must only be entered once from reset/bootloader in machine mode with the
    /// linker-provided `boot_stack_top`, `__global_pointer$`, `_sbss`, and `_ebss`
    /// symbols pointing to valid writable HP L2MEM.
    #[unsafe(link_section = ".text.init")]
    #[unsafe(no_mangle)]
    #[unsafe(naked)]
    pub unsafe extern "C" fn _start() -> ! {
        naked_asm!(
            "fence rw, rw",
            "fence.i",
            "csrw mie, zero",
            "csrci mstatus, 0x8",
            "li t0, 0x2000",
            "csrs mstatus, t0",
            ".option push",
            ".option norelax",
            "la gp, __global_pointer$",
            ".option pop",
            "la sp, boot_stack_top",
            "la t0, _sbss",
            "la t1, _ebss",
            "1:",
            "bgeu t0, t1, 2f",
            "sw zero, 0(t0)",
            "addi t0, t0, 4",
            "j 1b",
            "2:",
            "j {entry}",
            entry = sym esp32p4_entry,
        );
    }

    #[unsafe(link_section = ".text.entry")]
    unsafe fn disable_watchdogs() {
        unsafe {
            core::ptr::write_volatile(LP_WDT_WPROTECT_REG as *mut u32, WDT_WKEY);
            core::ptr::write_volatile(LP_WDT_CONFIG0_REG as *mut u32, 0);
            core::ptr::write_volatile(LP_WDT_WPROTECT_REG as *mut u32, 0);

            core::ptr::write_volatile(LP_WDT_SWD_WPROTECT_REG as *mut u32, WDT_WKEY);
            let swd = core::ptr::read_volatile(LP_WDT_SWD_CONFIG_REG as *const u32);
            core::ptr::write_volatile(
                LP_WDT_SWD_CONFIG_REG as *mut u32,
                swd | LP_WDT_SWD_AUTO_FEED_EN | LP_WDT_SWD_DISABLE,
            );
            core::ptr::write_volatile(LP_WDT_SWD_WPROTECT_REG as *mut u32, 0);

            for base in [TIMG0_BASE, TIMG1_BASE] {
                core::ptr::write_volatile((base + TIMG_WDTWPROTECT_OFFSET) as *mut u32, WDT_WKEY);
                core::ptr::write_volatile((base + TIMG_WDTCONFIG0_OFFSET) as *mut u32, 0);
                core::ptr::write_volatile((base + TIMG_WDTWPROTECT_OFFSET) as *mut u32, 0);
            }
        }
    }

    #[unsafe(link_section = ".text.entry")]
    extern "C" fn esp32p4_entry() -> ! {
        unsafe { disable_watchdogs() };

        let template_size = cpu_local::cpu_area_template_size()
            .expect("CPU-area template sentinel must follow prefix");
        let area_stride = (template_size + 63) & !63;
        let base = NonNull::new(__cpu0_percpu_area as *mut u8)
            .expect("cpu0 percpu storage must be non-null");
        let region = ax_percpu::PerCpuRegion::new(base, area_stride, NonZeroU32::new(1).unwrap());
        unsafe {
            ax_percpu::initialize_layout(region)
                .expect("failed to initialize ESP32-P4 per-CPU layout");
            let cpu_index = ax_percpu::CpuIndex::try_from(0).unwrap();
            let cpu_area = ax_percpu::area(cpu_index)
                .unwrap()
                .cpu_area()
                .expect("cpu0 area prefix must be valid");
            cpu_local::install_cpu_area(cpu_area).expect("failed to bind cpu0 area");
        }

        ax_plat::call_main(0, 0)
    }

    /// Returns the base and byte length of CPU 0's boot stack.
    pub fn boot_stack_bounds(cpu_id: usize) -> (VirtAddr, usize) {
        assert_eq!(cpu_id, 0, "ESP32-P4 initial bring-up is single-core");
        let start = boot_stack as *const () as usize;
        let end = boot_stack_top as *const () as usize;
        (VirtAddr::from_usize(start), end.saturating_sub(start))
    }

    /// Reports whether this platform provides software DMA data-cache maintenance.
    pub fn has_dma_cache_maintenance() -> bool {
        false
    }

    /// Wall-clock epoch initialization stub.
    pub fn try_init_epoch_offset(_epoch_time_nanos: u64) -> bool {
        false
    }
}

#[cfg(target_arch = "riscv32")]
pub use rv32::{_start, boot_stack_bounds, has_dma_cache_maintenance, try_init_epoch_offset};

#[cfg(not(target_arch = "riscv32"))]
/// Returns a zero-length boot stack range on non-RV32 hosts.
pub fn boot_stack_bounds(_cpu_id: usize) -> (ax_memory_addr::VirtAddr, usize) {
    (ax_memory_addr::VirtAddr::from_usize(0), 0)
}

#[cfg(not(target_arch = "riscv32"))]
/// Reports that no DMA cache maintenance backend is active on non-RV32 hosts.
pub fn has_dma_cache_maintenance() -> bool {
    false
}

#[cfg(not(target_arch = "riscv32"))]
/// Wall-clock epoch initialization stub on non-RV32 hosts.
pub fn try_init_epoch_offset(_epoch_time_nanos: u64) -> bool {
    false
}
