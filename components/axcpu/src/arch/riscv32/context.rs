//! RV32 M-mode trap frame and callee-saved task context.

#[cfg(feature = "context")]
use core::arch::naked_asm;
#[cfg(feature = "context")]
use core::mem::{align_of, offset_of, size_of};

#[cfg(feature = "context")]
use ax_memory_addr::VirtAddr;

use super::registers::{GeneralRegisters, Mstatus};
#[cfg(feature = "context")]
use crate::{KernelTlsBase, TaskLocalState, context::TaskAnchor};

/// Saved registers when a machine-mode trap occurs on RV32.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TrapFrame {
    /// All general registers (x0..x31, 32 words).
    pub regs: GeneralRegisters,
    /// Machine Exception Program Counter (word 32).
    pub mepc: usize,
    /// Machine Status Register (word 33).
    pub mstatus: Mstatus,
    /// Machine Cause Register (word 34, preserves CLIC MPP/MPIE/MPIL across `mret`).
    pub mcause: usize,
    /// Padding to keep the frame 16-byte aligned (word 35, total 144 bytes).
    pub _pad: usize,
}

const _: () = {
    assert!(size_of::<TrapFrame>() == 144);
    assert!(align_of::<TrapFrame>() == 4);
};

impl TrapFrame {
    /// Copies IRQ sampling values from this saved machine image.
    pub fn interrupted_context(&self) -> crate::trap::InterruptedContext {
        use crate::trap::{InterruptedContext, InterruptedPrivilege};
        InterruptedContext {
            pc: self.ip(),
            sp: self.regs.sp,
            fp: self.regs.s0,
            privilege: InterruptedPrivilege::Kernel,
        }
    }

    /// Always returns `Kernel` in M-mode flat RV32 builds.
    pub const fn origin(&self) -> crate::TrapOrigin {
        crate::TrapOrigin::Kernel
    }

    /// Gets the instruction pointer.
    pub const fn ip(&self) -> usize {
        self.mepc
    }

    /// Sets the instruction pointer.
    pub const fn set_ip(&mut self, pc: usize) {
        self.mepc = pc;
    }

    /// Gets the stack pointer.
    pub const fn sp(&self) -> usize {
        self.regs.sp
    }

    /// Sets the stack pointer.
    pub const fn set_sp(&mut self, sp: usize) {
        self.regs.sp = sp;
    }

    /// Copies the machine registers needed by a runtime stack unwinder.
    pub fn backtrace_registers(&self) -> crate::trap::BacktraceRegisters {
        crate::trap::BacktraceRegisters::new(self.regs.s0, self.mepc, self.regs.ra)
    }
}

/// Saved callee-saved hardware state of a kernel task on RV32.
#[repr(C)]
#[derive(Debug, Default)]
#[cfg(feature = "context")]
pub struct TaskContext {
    /// Return address register (`x1`).
    pub ra: usize,
    /// Stack pointer register (`x2`).
    pub sp: usize,
    /// Saved register `s0`/`fp` (`x8`).
    pub s0: usize,
    /// Saved register `s1` (`x9`).
    pub s1: usize,
    /// Saved register `s2` (`x18`).
    pub s2: usize,
    /// Saved register `s3` (`x19`).
    pub s3: usize,
    /// Saved register `s4` (`x20`).
    pub s4: usize,
    /// Saved register `s5` (`x21`).
    pub s5: usize,
    /// Saved register `s6` (`x22`).
    pub s6: usize,
    /// Saved register `s7` (`x23`).
    pub s7: usize,
    /// Saved register `s8` (`x24`).
    pub s8: usize,
    /// Saved register `s9` (`x25`).
    pub s9: usize,
    /// Saved register `s10` (`x26`).
    pub s10: usize,
    /// Saved register `s11` (`x27`).
    pub s11: usize,
    /// Architecture-neutral current-header and kernel-TLS switch state.
    task_local: TaskLocalState,
}

#[cfg(feature = "context")]
const _: () = {
    assert!(size_of::<KernelTlsBase>() == size_of::<usize>());
    assert!(align_of::<KernelTlsBase>() == align_of::<usize>());
    assert!(offset_of!(TaskContext, ra) == 0);
    assert!(offset_of!(TaskContext, sp) == 4);
    assert!(offset_of!(TaskContext, task_local) % size_of::<usize>() == 0);
};

#[cfg(feature = "context")]
impl TaskContext {
    /// Creates an empty task context.
    pub fn new() -> Self {
        Self::default()
    }

    /// [`Self::init`] sets the entry point in a register and reserves no stack bytes.
    pub const INITIAL_STACK_SIZE: usize = 0;

    /// Initializes a new task with its entry point, stack and kernel TLS base.
    ///
    /// # Safety
    ///
    /// `kstack_top` must be the 16-byte-aligned end of a writable kernel
    /// stack allocation with at least [`Self::INITIAL_STACK_SIZE`] bytes
    /// available immediately below it. This size covers initialization only.
    /// The caller must also provide enough stack space for `entry` and its
    /// callees. Keep the stack live and exclusively reserved for this task
    /// until its context can no longer run.
    pub unsafe fn init(&mut self, entry: usize, kstack_top: VirtAddr, tls_area: KernelTlsBase) {
        self.sp = kstack_top.as_usize();
        self.ra = entry;
        self.task_local.set_kernel_tls(tls_area);
    }

    /// Sets the pinned task-owned runtime task anchor.
    pub fn set_task_anchor(&mut self, header: TaskAnchor) {
        self.task_local.set_task_anchor(header);
    }

    /// Returns the configured task-owned runtime task anchor.
    pub const fn task_anchor(&self) -> Option<TaskAnchor> {
        self.task_local.task_anchor()
    }

    /// Completes any pre-switch FP work (no-op in baseline RV32 build).
    pub fn prepare_switch_to(&mut self, _next_ctx: &Self) {}

    /// Performs the callee-saved GPR and `tp` switch.
    ///
    /// # Safety
    ///
    /// Both `self` and `next_ctx` must be valid, properly aligned contexts with
    /// initialized kernel stacks, and the caller must hold scheduler ownership
    /// across the switch.
    #[inline(always)]
    pub unsafe fn switch_to(&mut self, next_ctx: &Self) {
        unsafe { context_switch_raw(self, next_ctx) }
    }
}

#[cfg(feature = "context")]
#[unsafe(naked)]
unsafe extern "C" fn context_switch_raw(_current_task: &mut TaskContext, _next_task: &TaskContext) {
    naked_asm!(
        "sw  ra,  {ra_off}(a0)",
        "sw  sp,  {sp_off}(a0)",
        "sw  s0,  {s0_off}(a0)",
        "sw  s1,  {s1_off}(a0)",
        "sw  s2,  {s2_off}(a0)",
        "sw  s3,  {s3_off}(a0)",
        "sw  s4,  {s4_off}(a0)",
        "sw  s5,  {s5_off}(a0)",
        "sw  s6,  {s6_off}(a0)",
        "sw  s7,  {s7_off}(a0)",
        "sw  s8,  {s8_off}(a0)",
        "sw  s9,  {s9_off}(a0)",
        "sw  s10, {s10_off}(a0)",
        "sw  s11, {s11_off}(a0)",
        "lw  s11, {s11_off}(a1)",
        "lw  s10, {s10_off}(a1)",
        "lw  s9,  {s9_off}(a1)",
        "lw  s8,  {s8_off}(a1)",
        "lw  s7,  {s7_off}(a1)",
        "lw  s6,  {s6_off}(a1)",
        "lw  s5,  {s5_off}(a1)",
        "lw  s4,  {s4_off}(a1)",
        "lw  s3,  {s3_off}(a1)",
        "lw  s2,  {s2_off}(a1)",
        "lw  s1,  {s1_off}(a1)",
        "lw  s0,  {s0_off}(a1)",
        "lw  sp,  {sp_off}(a1)",
        "lw  tp,  {tp_off}(a1)",
        "lw  ra,  {ra_off}(a1)",
        "ret",
        ra_off = const offset_of!(TaskContext, ra),
        sp_off = const offset_of!(TaskContext, sp),
        s0_off = const offset_of!(TaskContext, s0),
        s1_off = const offset_of!(TaskContext, s1),
        s2_off = const offset_of!(TaskContext, s2),
        s3_off = const offset_of!(TaskContext, s3),
        s4_off = const offset_of!(TaskContext, s4),
        s5_off = const offset_of!(TaskContext, s5),
        s6_off = const offset_of!(TaskContext, s6),
        s7_off = const offset_of!(TaskContext, s7),
        s8_off = const offset_of!(TaskContext, s8),
        s9_off = const offset_of!(TaskContext, s9),
        s10_off = const offset_of!(TaskContext, s10),
        s11_off = const offset_of!(TaskContext, s11),
        tp_off = const offset_of!(TaskContext, task_local) + offset_of!(TaskLocalState, context_header),
    )
}
