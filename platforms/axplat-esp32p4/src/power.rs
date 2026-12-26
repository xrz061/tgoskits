//! Power management hooks for ESP32-P4.

use ax_plat::power::PowerIf;

struct PowerIfImpl;

#[impl_plat_interface]
impl PowerIf for PowerIfImpl {
    fn system_off() -> ! {
        loop {
            unsafe { core::arch::asm!("csrc mstatus, 8; wfi", options(nomem, nostack)) };
        }
    }

    fn system_reset() -> ! {
        Self::system_off()
    }

    fn cpu_num() -> usize {
        1
    }
}
