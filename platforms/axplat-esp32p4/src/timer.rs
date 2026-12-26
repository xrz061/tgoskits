//! ESP32-P4 CLINT timer calibrated against the fixed 16 MHz SYSTIMER.

use core::{
    ptr::{read_volatile, write_volatile},
    sync::atomic::{AtomicU32, Ordering},
};

use ax_plat::{
    irq::{CPU_LOCAL_IRQ_DOMAIN, HwIrq, IrqId},
    time::{NANOS_PER_SEC, SchedulerClockStability, TimeIf},
};

pub(crate) const CLINT_BASE: usize = 0x2000_0000;
const CLINT_MTIMECMP_LO: usize = CLINT_BASE + 0x4000;
const CLINT_MTIMECMP_HI: usize = CLINT_BASE + 0x4004;
const CLINT_MTIMECTL: usize = CLINT_BASE + 0x4010;
const CLINT_MTIME_LO: usize = CLINT_BASE + 0xBFF8;
const CLINT_MTIME_HI: usize = CLINT_BASE + 0xBFFC;

const SYSTIMER_BASE: usize = 0x500E_2000;
const SYSTIMER_UNIT0_OP: usize = SYSTIMER_BASE + 0x04;
const SYSTIMER_UNIT0_VAL_HI: usize = SYSTIMER_BASE + 0x40;
const SYSTIMER_UNIT0_VAL_LO: usize = SYSTIMER_BASE + 0x44;
const SYSTIMER_FREQ_HZ: u64 = 16_000_000;

pub(crate) const TIMER_CLIC_IRQ: u32 = 7;

// Verified live after ROM boot: 160 MHz; calibrated dynamically in init_timer().
static CLINT_FREQ_HZ: AtomicU32 = AtomicU32::new(160_000_000);

fn read_systimer() -> u64 {
    unsafe {
        write_volatile(SYSTIMER_UNIT0_OP as *mut u32, 1 << 30);
        for _ in 0..1000 {
            if read_volatile(SYSTIMER_UNIT0_OP as *const u32) & (1 << 29) != 0 {
                break;
            }
        }
        let hi1 = read_volatile(SYSTIMER_UNIT0_VAL_HI as *const u32) & 0xF_FFFF;
        let lo = read_volatile(SYSTIMER_UNIT0_VAL_LO as *const u32);
        let hi2 = read_volatile(SYSTIMER_UNIT0_VAL_HI as *const u32) & 0xF_FFFF;
        let hi = if hi1 == hi2 { hi1 } else { hi2 };
        ((hi as u64) << 32) | (lo as u64)
    }
}

/// Busy-waits for `ms` milliseconds using the fixed 16 MHz SYSTIMER.
pub(crate) fn delay_ms(ms: u32) {
    let target_ticks = (ms as u64) * (SYSTIMER_FREQ_HZ / 1000);
    let start = read_systimer();
    while read_systimer().wrapping_sub(start) < target_ticks {
        core::hint::spin_loop();
    }
}

#[inline]
pub(crate) fn read_mtime() -> u64 {
    unsafe {
        loop {
            let hi1 = read_volatile(CLINT_MTIME_HI as *const u32);
            let lo = read_volatile(CLINT_MTIME_LO as *const u32);
            let hi2 = read_volatile(CLINT_MTIME_HI as *const u32);
            if hi1 == hi2 {
                return ((hi1 as u64) << 32) | (lo as u64);
            }
        }
    }
}

#[inline]
pub(crate) fn write_mtimecmp(val: u64) {
    unsafe {
        write_volatile(CLINT_MTIMECMP_HI as *mut u32, u32::MAX);
        write_volatile(CLINT_MTIMECMP_LO as *mut u32, val as u32);
        write_volatile(CLINT_MTIMECMP_HI as *mut u32, (val >> 32) as u32);
    }
}

pub(crate) fn init_timer() {
    unsafe {
        let ctl = read_volatile(CLINT_MTIMECTL as *const u32);
        write_volatile(CLINT_MTIMECTL as *mut u32, ctl | 1);
        write_mtimecmp(u64::MAX);
    }

    // Calibrate CLINT mtime over ~10 ms (160_000 SYSTIMER ticks at 16 MHz).
    let st0 = read_systimer();
    let mt0 = read_mtime();
    let mut dst = 0u64;
    while dst < 160_000 {
        dst = read_systimer().wrapping_sub(st0);
    }
    let dmt = read_mtime().wrapping_sub(mt0);
    if dst > 0 && dmt > 0 {
        let freq = ((dmt as u128) * (SYSTIMER_FREQ_HZ as u128) / (dst as u128)) as u64;
        if (10_000_000..=600_000_000).contains(&freq) {
            CLINT_FREQ_HZ.store(freq as u32, Ordering::Release);
        }
    }

    crate::irq::configure_timer_irq();
}

pub(crate) fn timer_irq() -> IrqId {
    IrqId::new(CPU_LOCAL_IRQ_DOMAIN, HwIrq(TIMER_CLIC_IRQ))
}

const DISPLAY_REFRESH_MAX_NS: u64 = 4_000_000; // 4 ms (< 18 ms 55.7 Hz frame period)

pub(crate) fn arm_display_refresh_tick() {
    let now = read_mtime();
    let max_delta = TimeIfImpl::nanos_to_ticks(DISPLAY_REFRESH_MAX_NS);
    write_mtimecmp(now.saturating_add(max_delta));
    crate::irq::set_timer_irq_enabled(true);
}

struct TimeIfImpl;

#[impl_plat_interface]
impl TimeIf for TimeIfImpl {
    fn current_ticks() -> u64 {
        read_mtime()
    }

    fn ticks_to_nanos(ticks: u64) -> u64 {
        let freq = CLINT_FREQ_HZ.load(Ordering::Relaxed) as u128;
        ((ticks as u128) * (NANOS_PER_SEC as u128) / freq) as u64
    }

    fn scheduler_clock_raw_nanos() -> u64 {
        Self::ticks_to_nanos(read_mtime())
    }

    fn nanos_to_ticks(nanos: u64) -> u64 {
        let freq = CLINT_FREQ_HZ.load(Ordering::Relaxed) as u128;
        ((nanos as u128) * freq / (NANOS_PER_SEC as u128)) as u64
    }

    fn scheduler_clock_stability() -> SchedulerClockStability {
        SchedulerClockStability::Stable
    }

    fn epochoffset_nanos() -> u64 {
        0
    }

    fn irq_num() -> IrqId {
        timer_irq()
    }

    fn set_oneshot_timer(deadline_ns: u64) {
        let now = read_mtime();
        let mut target = Self::nanos_to_ticks(deadline_ns);
        if crate::display::is_active() {
            let max_target = now.saturating_add(Self::nanos_to_ticks(DISPLAY_REFRESH_MAX_NS));
            if target > max_target {
                target = max_target;
            }
        }
        let armed = if target <= now {
            now.saturating_add(1_000)
        } else {
            target
        };
        write_mtimecmp(armed);
        crate::irq::set_timer_irq_enabled(true);
    }

    fn oneshot_timer_requires_irq_quiesce() -> bool {
        true
    }

    fn resume_oneshot_timer(deadline_ns: u64) {
        Self::set_oneshot_timer(deadline_ns);
    }

    fn cancel_oneshot_timer() {
        if crate::display::is_active() {
            // Keep a <= 4 ms timer tick active so the DW-GDMA LLI ring stays
            // armed continuously, while setting a future MTIMECMP still
            // quiesces any pending level-triggered CLINT IRQ.
            arm_display_refresh_tick();
            return;
        }
        crate::irq::set_timer_irq_enabled(false);
        write_mtimecmp(u64::MAX);
    }
}
