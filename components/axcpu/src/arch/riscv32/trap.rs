//! RV32 M-mode CLIC trap entry and dispatch.

use core::mem::size_of;

use super::context::TrapFrame;
use crate::TrapOrigin;

#[repr(transparent)]
struct RawTrapFrame(TrapFrame);

const _: () = {
    assert!(size_of::<RawTrapFrame>() == 144);
};

/// Lifetime-bound view of a machine-mode RV32 trap frame.
pub struct KernelTrapFrame<'a> {
    raw: &'a mut RawTrapFrame,
    _not_send: core::marker::PhantomData<*mut ()>,
}

impl<'a> KernelTrapFrame<'a> {
    /// Always returns `Kernel` on flat M-mode RV32 builds.
    pub const fn origin(&self) -> TrapOrigin {
        TrapOrigin::Kernel
    }

    /// Copies the saved register image.
    pub const fn snapshot(&self) -> TrapFrame {
        self.raw.0
    }

    /// Applies updated register values while preserving `gp` and `tp`.
    pub fn apply_registers(&mut self, updated: &TrapFrame) {
        let kernel_gp = self.raw.0.regs.gp;
        let kernel_tp = self.raw.0.regs.tp;
        self.raw.0 = *updated;
        self.raw.0.regs.gp = kernel_gp;
        self.raw.0.regs.tp = kernel_tp;
    }

    /// Returns the saved instruction pointer.
    pub const fn ip(&self) -> usize {
        self.raw.0.ip()
    }

    /// Sets the saved instruction pointer.
    pub const fn set_ip(&mut self, ip: usize) {
        self.raw.0.set_ip(ip);
    }

    unsafe fn from_raw(raw: &'a mut RawTrapFrame) -> Self {
        Self {
            raw,
            _not_send: core::marker::PhantomData,
        }
    }
}

impl core::fmt::Debug for KernelTrapFrame<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.snapshot().fmt(formatter)
    }
}

core::arch::global_asm!(
    ".section .text.trap",
    ".balign 64",
    ".global trap_vector_base",
    "trap_vector_base:",
    "addi sp, sp, -144",
    "sw zero, 0(sp)",
    "sw ra,   4(sp)",
    "addi ra, sp, 144",
    "sw ra,   8(sp)",
    "sw gp,   12(sp)",
    "sw tp,   16(sp)",
    "sw t0,   20(sp)",
    "sw t1,   24(sp)",
    "sw t2,   28(sp)",
    "sw s0,   32(sp)",
    "sw s1,   36(sp)",
    "sw a0,   40(sp)",
    "sw a1,   44(sp)",
    "sw a2,   48(sp)",
    "sw a3,   52(sp)",
    "sw a4,   56(sp)",
    "sw a5,   60(sp)",
    "sw a6,   64(sp)",
    "sw a7,   68(sp)",
    "sw s2,   72(sp)",
    "sw s3,   76(sp)",
    "sw s4,   80(sp)",
    "sw s5,   84(sp)",
    "sw s6,   88(sp)",
    "sw s7,   92(sp)",
    "sw s8,   96(sp)",
    "sw s9,   100(sp)",
    "sw s10,  104(sp)",
    "sw s11,  108(sp)",
    "sw t3,   112(sp)",
    "sw t4,   116(sp)",
    "sw t5,   120(sp)",
    "sw t6,   124(sp)",
    "csrr t0, mepc",
    "sw t0,   128(sp)",
    "csrr t0, mstatus",
    "sw t0,   132(sp)",
    "csrr t0, mcause",
    "sw t0,   136(sp)",
    "sw zero, 140(sp)",
    // Drop CLIC active interrupt level (mintstatus.MIL) to 0 while keeping
    // mstatus.MIE = 0 so a preemption context switch performed inside the IRQ
    // handler never leaks the active interrupt level into the next task.
    "bgez t0, 1f",
    "csrr t0, mstatus",
    "lui  t1, 0x6",
    "and  t0, t0, t1",
    "lui  t1, 0x2",
    "addi t1, t1, -0x800",
    "or   t0, t0, t1",
    "csrw mstatus, t0",
    "lui  t0, 0xb0000",
    "csrw mcause, t0",
    "la   t0, 1f",
    "csrw mepc, t0",
    "mret",
    "1:",
    "mv a0, sp",
    "call riscv32_trap_handler",
    "lw t0,   136(sp)",
    "csrw mcause, t0",
    "lw t0,   132(sp)",
    "csrw mstatus, t0",
    "lw t0,   128(sp)",
    "csrw mepc, t0",
    "lw ra,   4(sp)",
    "lw gp,   12(sp)",
    "lw tp,   16(sp)",
    "lw t0,   20(sp)",
    "lw t1,   24(sp)",
    "lw t2,   28(sp)",
    "lw s0,   32(sp)",
    "lw s1,   36(sp)",
    "lw a0,   40(sp)",
    "lw a1,   44(sp)",
    "lw a2,   48(sp)",
    "lw a3,   52(sp)",
    "lw a4,   56(sp)",
    "lw a5,   60(sp)",
    "lw a6,   64(sp)",
    "lw a7,   68(sp)",
    "lw s2,   72(sp)",
    "lw s3,   76(sp)",
    "lw s4,   80(sp)",
    "lw s5,   84(sp)",
    "lw s6,   88(sp)",
    "lw s7,   92(sp)",
    "lw s8,   96(sp)",
    "lw s9,   100(sp)",
    "lw s10,  104(sp)",
    "lw s11,  108(sp)",
    "lw t3,   112(sp)",
    "lw t4,   116(sp)",
    "lw t5,   120(sp)",
    "lw t6,   124(sp)",
    "addi sp, sp, 144",
    "mret",
);

#[unsafe(no_mangle)]
unsafe extern "C" fn riscv32_trap_handler(raw_tf: *mut RawTrapFrame) {
    let raw = unsafe { &mut *raw_tf };
    let mut tf = unsafe { KernelTrapFrame::from_raw(raw) };
    let mcause = tf.raw.0.mcause;
    let is_interrupt = (mcause & (1usize << 31)) != 0;
    let code = mcause & 0x0FFF;

    if is_interrupt {
        let irq_vector = (1usize << 31) | code;
        crate::trap::dispatch_irq(
            irq_vector,
            TrapOrigin::Kernel,
            Some(tf.snapshot().interrupted_context()),
        );
    } else if code == 3 {
        if !crate::trap::breakpoint_handler(&mut tf) {
            tf.set_ip(tf.ip() + 2);
        }
    } else {
        let mtval: usize;
        unsafe { core::arch::asm!("csrr {}, mtval", out(reg) mtval, options(nomem, nostack)) };
        let snapshot = tf.snapshot();
        let bt = crate::trap::diagnostics::BacktraceDisplay(snapshot.backtrace_registers());
        panic!(
            "Unhandled M-mode exception code={code} mcause={mcause:#x} mepc={:#x} \
             mtval={mtval:#x}:\n{snapshot:#x?}\n{bt}",
            tf.raw.0.mepc
        );
    }
}
