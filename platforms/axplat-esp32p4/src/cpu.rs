//! CPU topology hooks for ESP32-P4 (single-core initial bring-up).

use ax_plat::cpu::CpuTopologyIf;

struct CpuTopologyIfImpl;

#[impl_plat_interface]
impl CpuTopologyIf for CpuTopologyIfImpl {
    fn resolve_cpu_index(hardware_id: usize) -> Option<usize> {
        (hardware_id == 0).then_some(0)
    }

    fn cpu_capacity(cpu_index: usize) -> Option<u16> {
        (cpu_index == 0).then_some(1024)
    }
}
