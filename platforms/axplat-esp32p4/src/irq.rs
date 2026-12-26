//! ESP32-P4 CLIC (`hw_ver1` legacy layout, rev v1.3) interrupt controller support.

use core::ptr::write_volatile;

use ax_plat::irq::{
    CPU_LOCAL_IRQ_DOMAIN, HwIrq, IpiTarget, IrqAffinity, IrqError, IrqId, IrqIf, IrqOrigin,
    IrqSource, IrqTrigger, TrapVector, dispatch_irq,
};

const CLIC_BASE: usize = 0x2080_0000;
const CLIC_INT_IE_BASE: usize = CLIC_BASE + 0x1001;
const CLIC_INT_ATTR_BASE: usize = CLIC_BASE + 0x1002;
const CLIC_INT_CTL_BASE: usize = CLIC_BASE + 0x1003;

const TIMER_LINE: usize = crate::timer::TIMER_CLIC_IRQ as usize;

pub(crate) fn configure_timer_irq() {
    unsafe {
        // SHV = 0 (non-vectored -> mtvec.BASE), level-triggered, highest priority/level.
        write_volatile((CLIC_INT_ATTR_BASE + 4 * TIMER_LINE) as *mut u8, 0x00);
        write_volatile((CLIC_INT_CTL_BASE + 4 * TIMER_LINE) as *mut u8, 0xE0);
        write_volatile((CLIC_INT_IE_BASE + 4 * TIMER_LINE) as *mut u8, 0x00);
    }
}

pub(crate) fn set_timer_irq_enabled(enabled: bool) {
    unsafe {
        write_volatile(
            (CLIC_INT_IE_BASE + 4 * TIMER_LINE) as *mut u8,
            u8::from(enabled),
        );
    }
}

struct IrqIfImpl;

#[impl_plat_interface]
impl IrqIf for IrqIfImpl {
    fn prepare(_vector: TrapVector) {}

    fn init_boot_irqs(_cpu_id: usize) -> Result<(), IrqError> {
        Ok(())
    }

    fn set_enable(irq: IrqId, enabled: bool) -> Result<(), IrqError> {
        if irq == crate::timer::timer_irq() {
            if !enabled && crate::display::is_active() {
                // Keep a <= 4 ms timer tick active so DW-GDMA LLI ring stays armed continuously.
                crate::timer::arm_display_refresh_tick();
                return Ok(());
            }
            set_timer_irq_enabled(enabled);
            return Ok(());
        }
        Err(IrqError::Unsupported)
    }

    fn set_trigger(_irq: IrqId, _trigger: IrqTrigger) -> Result<(), IrqError> {
        Ok(())
    }

    fn set_affinity(_irq: IrqId, _affinity: IrqAffinity) -> Result<(), IrqError> {
        Err(IrqError::Unsupported)
    }

    fn handle(vector: TrapVector, origin: IrqOrigin) -> Option<IrqId> {
        let code = (vector.0 & 0x0FFF) as u32;
        if code == TIMER_LINE as u32 {
            crate::display::service_lli_ring();
        }
        let irq = IrqId::new(CPU_LOCAL_IRQ_DOMAIN, HwIrq(code));
        if dispatch_irq(irq, origin).handled {
            Some(irq)
        } else {
            None
        }
    }

    fn send_ipi(_irq_num: IrqId, _target: IpiTarget) -> Result<(), IrqError> {
        Err(IrqError::Unsupported)
    }

    fn ipi_irq() -> IrqId {
        IrqId::new(CPU_LOCAL_IRQ_DOMAIN, HwIrq(3))
    }

    fn resolve_source(_source: IrqSource) -> Result<IrqId, IrqError> {
        Err(IrqError::Unsupported)
    }

    fn resolve_percpu(hwirq: HwIrq) -> Result<IrqId, IrqError> {
        Ok(IrqId::new(CPU_LOCAL_IRQ_DOMAIN, hwirq))
    }
}
