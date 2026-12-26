//! Platform initialization hooks for ESP32-P4.

use ax_plat::init::InitIf;

struct InitIfImpl;

#[impl_plat_interface]
impl InitIf for InitIfImpl {
    fn init_early(cpu_id: usize, _arg: usize) {
        crate::timer::init_timer();
        unsafe { ax_plat::time::init_scheduler_clock(cpu_id) }
            .unwrap_or_else(|error| panic!("failed to initialize scheduler clock: {error}"));
    }

    fn init_later(_cpu_id: usize, _arg: usize) {}
}
