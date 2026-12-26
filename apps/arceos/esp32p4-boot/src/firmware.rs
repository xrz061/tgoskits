extern crate alloc;
extern crate ax_alloc as _;
extern crate ax_runtime as _;
extern crate axplat_esp32p4;

use alloc::{string::String, sync::Arc, vec::Vec};
use core::{
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::Duration,
};

use ax_hal::time::{current_ticks, monotonic_time_nanos};
#[cfg(feature = "rtos-ipc-tests")]
use ax_task::sync::{
    EventGroup, EventGroupIrqError, EventGroupIrqQueue, MessageQueue, NotificationError,
    NotifyAction, QueueError, TaskNotification, WaitMode,
};
use ax_task::{
    sched::{DeadlineFlags, DeadlinePolicy, FairMode, Nice, RtPriority, SchedulePolicy},
    sync::{WaitOrder, WaitQueue},
    thread::{
        ThreadBuilder,
        current::{current_thread_handle, sleep, yield_current_cpu},
    },
    time::MonotonicDeadline,
};

struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        ax_hal::console::write_text_bytes(s.as_bytes());
        Ok(())
    }
}

macro_rules! kprintln {
    ($($arg:tt)*) => {{
        let mut c = Console;
        let _ = writeln!(c, $($arg)*);
    }};
}

const TEST_STACK_SIZE: usize = 16 * 1024;
const MS: u64 = 1_000_000;

#[repr(C, align(64))]
struct DisplayDmaBuffers {
    fb: [u16; 1024 * 60],
    lli: [u8; 600 * 64],
}

struct DisplayDmaBuf(core::cell::UnsafeCell<core::mem::MaybeUninit<DisplayDmaBuffers>>);

// SAFETY: `DISPLAY_DMA_BUFFERS` lives in `.dma_noload` (outside `_sbss.._ebss`)
// so `_start` never dirties it in the L1 data cache; `main()` derives raw
// physical pointers once and passes them exclusively to the display driver,
// which accesses both buffers solely through the non-cacheable alias.
unsafe impl Sync for DisplayDmaBuf {}

#[unsafe(link_section = ".dma_noload")]
static DISPLAY_DMA_BUFFERS: DisplayDmaBuf =
    DisplayDmaBuf(core::cell::UnsafeCell::new(core::mem::MaybeUninit::uninit()));

/// Temporarily lowers the main thread to Fair priority so the single-core
/// deferred task-work reaper can reclaim exited worker stacks.
fn yield_to_reaper() {
    if let Ok(me) = current_thread_handle() {
        let _ = me.set_policy(SchedulePolicy::fair(Nice::ZERO, FairMode::Normal));
        sleep(Duration::from_millis(5));
        let _ = me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()));
    }
}

struct StartGate {
    open: AtomicBool,
    waiters: WaitQueue,
}

impl StartGate {
    const fn new() -> Self {
        Self::with_order(WaitOrder::Fifo)
    }

    const fn with_order(order: WaitOrder) -> Self {
        Self {
            open: AtomicBool::new(false),
            waiters: WaitQueue::with_order(order),
        }
    }

    fn open(&self) {
        self.open.store(true, Ordering::Release);
        self.waiters.notify_all();
    }

    fn wait(&self, deadline: MonotonicDeadline) -> bool {
        !self
            .waiters
            .wait_until_deadline(deadline, || self.open.load(Ordering::Acquire))
    }
}

fn deadline_after_ms(ms: u64) -> MonotonicDeadline {
    MonotonicDeadline::from_nanos(monotonic_time_nanos().saturating_add(ms * MS))
        .expect("deadline within signed ktime domain")
}

fn spin_ms(ms: u64) {
    let start = monotonic_time_nanos();
    while monotonic_time_nanos().saturating_sub(start) < ms * MS {
        core::hint::spin_loop();
    }
}

fn burn_work_unit() {
    let mut acc = 0u32;
    for i in 0u32..4_000 {
        acc = acc.wrapping_mul(1_664_525).wrapping_add(i);
    }
    core::hint::black_box(acc);
}

#[derive(Clone, Copy)]
struct TestSummary {
    heap_sum: u32,
    timer_dt_ms: u64,
    fifo_ok: bool,
    fifo_high: u32,
    fifo_low: u32,
    rr_ok: bool,
    rr_switches: u32,
    rr_irqs: u64,
    dl_ok: bool,
    dl_adm: bool,
    dl_early: u32,
    dl_late: u32,
    dl_fifo_preempted: bool,
    cbs_base_us: u32,
    cbs_dt_us: u32,
    cbs_hits: u32,
    mq_ok: Option<bool>,
    mq_first_woke: u32,
    eg_ok: Option<bool>,
    eg_irq_bits: u32,
    nt_ok: Option<bool>,
    nt_recv: u32,
}

impl TestSummary {
    fn all_pass(&self) -> bool {
        self.fifo_ok
            && self.rr_ok
            && self.dl_ok
            && self.mq_ok.unwrap_or(true)
            && self.eg_ok.unwrap_or(true)
            && self.nt_ok.unwrap_or(true)
    }
}

fn badge(ok: bool) -> &'static str {
    if ok {
        "\x1b[1;32mPASS\x1b[0m"
    } else {
        "\x1b[1;31mFAIL\x1b[0m"
    }
}

fn opt_badge(ok: Option<bool>) -> &'static str {
    match ok {
        Some(v) => badge(v),
        None => "\x1b[90mN/A \x1b[0m",
    }
}

fn render_dashboard(summary: &TestSummary, boot_ns: u64, frame: u64) {
    let uptime_ms = monotonic_time_nanos().saturating_sub(boot_ns) / MS;
    let up_s = uptime_ms / 1000;
    let up_h = up_s / 3600;
    let up_m = (up_s % 3600) / 60;
    let up_sec = up_s % 60;
    let up_d = (uptime_ms % 1000) / 100;
    let irqs = ax_runtime::diagnostics::timer_irq_count();
    let spin_chars = ['|', '/', '-', '\\'];
    let sp = spin_chars[(frame as usize) % spin_chars.len()];
    let bar_len = 20usize;
    let pos = (frame as usize) % bar_len;

    // Clear screen & move cursor home for a persistent live status UI.
    let mut c = Console;
    let _ = write!(c, "\x1b[2J\x1b[H");
    let _ = writeln!(
        c,
        "\x1b[1;36m+==============================================================+\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m   \x1b[1;37mArceOS / TGOSKits on ESP32-P4\x1b[0m   \x1b[90mRV32IMAFC \
         / Flash XIP\x1b[0m      \x1b[1;36m|\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m+==============================================================+\x1b[0m"
    );
    if summary.all_pass() {
        let status_msg = if cfg!(feature = "rtos-ipc-tests") {
            "All 6 RTOS & IPC checks passed"
        } else {
            "All 3 RTOS scheduling checks passed"
        };
        let _ = writeln!(
            c,
            "\x1b[1;36m|\x1b[0m  Status : \x1b[1;32m[ONLINE]\x1b[0m  \
             {status_msg:<41}\x1b[1;36m|\x1b[0m"
        );
    } else {
        let _ = writeln!(
                c,
                "\x1b[1;36m|\x1b[0m  Status : \x1b[1;33m[WARN]\x1b[0m    One or more checks \
                 failed                \x1b[1;36m|\x1b[0m"
            );
    }
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m  Uptime : {up_h:02}:{up_m:02}:{up_sec:02}.{up_d}   CLIC IRQs: \
         {irqs:<8}  Beat: [{sp}]       \x1b[1;36m|\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m  Memory : HP L2MEM 512 KB (Slab Heap, 158 KB LCD, 32 KB \
         Stack)\x1b[1;36m|\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m  Kernel : heap_sum={:<6}  timer_dt={:<3} ms  irq_en=true      \
         \x1b[1;36m|\x1b[0m",
        summary.heap_sum, summary.timer_dt_ms
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m+--------------------------------------------------------------+\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m  \x1b[1;37mDirection 1: Real-Time Scheduling\x1b[0m                           \x1b[1;36m|\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] FIFO Preemption    high={:<2} low={:<2}                      \
         \x1b[1;36m|\x1b[0m",
        summary.fifo_high,
        summary.fifo_low,
        b = badge(summary.fifo_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] RR Time-Slicing    switches={:<3} irqs={:<3}             \
         \x1b[1;36m|\x1b[0m",
        summary.rr_switches,
        summary.rr_irqs,
        b = badge(summary.rr_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] Deadline EDF+CBS   adm={} edf={}/{} pre={}             \
         \x1b[1;36m|\x1b[0m",
        if summary.dl_adm { "Y" } else { "N" },
        summary.dl_early,
        summary.dl_late,
        if summary.dl_fifo_preempted { "Y" } else { "N" },
        b = badge(summary.dl_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m           CBS throttle: {} ms -> {} ms (canary={:<3})        \
         \x1b[1;36m|\x1b[0m",
        summary.cbs_base_us / 1000,
        summary.cbs_dt_us / 1000,
        summary.cbs_hits
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m+--------------------------------------------------------------+\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m  \x1b[1;37mDirection 2: RTOS IPC Primitives\x1b[0m                            \x1b[1;36m|\x1b[0m"
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] MessageQueue       wrap/close/prio wake={:<2}          \
         \x1b[1;36m|\x1b[0m",
        summary.mq_first_woke,
        b = opt_badge(summary.mq_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] EventGroup+IrqQ    snapshot/clear/irq={:#04x}          \
         \x1b[1;36m|\x1b[0m",
        summary.eg_irq_bits,
        b = opt_badge(summary.eg_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m|\x1b[0m    [{b}] TaskNotification   zero/take/wake={:#04x}              \
         \x1b[1;36m|\x1b[0m",
        summary.nt_recv,
        b = opt_badge(summary.nt_ok)
    );
    let _ = writeln!(
        c,
        "\x1b[1;36m+--------------------------------------------------------------+\x1b[0m"
    );
    let _ = write!(c, "\x1b[1;36m|\x1b[0m  Heartbeat: [");
    for i in 0..bar_len {
        let _ = write!(c, "{}", if i == pos { '=' } else { ' ' });
    }
    let _ = writeln!(c, "]   Press 'r' test / 'b' bench \x1b[1;36m|\x1b[0m");
    let _ = writeln!(
        c,
        "\x1b[1;36m+==============================================================+\x1b[0m"
    );
}

fn bench_stats(samples: &mut [u32]) -> (u32, u32, u32, u32) {
    if samples.is_empty() {
        return (0, 0, 0, 0);
    }
    samples.sort_unstable();
    let n = samples.len();
    (
        samples[0],
        samples[n / 2],
        samples[(n * 99) / 100],
        samples[n - 1],
    )
}

fn bench_alloc_size(size: usize, align: usize, rounds: u32) -> u32 {
    let layout = core::alloc::Layout::from_size_align(size, align).expect("bench layout");
    let t0 = monotonic_time_nanos();
    for _ in 0..rounds {
        unsafe {
            let p = alloc::alloc::alloc(layout);
            core::hint::black_box(p);
            if !p.is_null() {
                alloc::alloc::dealloc(p, layout);
            }
        }
    }
    let dt = monotonic_time_nanos().saturating_sub(t0);
    (dt / (rounds as u64)) as u32
}

fn run_rt_benchmarks() {
    let me = current_thread_handle().expect("current thread");

    // 1. Equal-priority FIFO yield round-trip (200 rounds = 400 switches).
    const YIELD_ROUNDS: u32 = 200;
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");
    let gate = Arc::new(StartGate::new());
    let turn = Arc::new(AtomicU32::new(0));
    let spawn_ping = |name: &str, id: u32| {
        let gate = Arc::clone(&gate);
        let turn = Arc::clone(&turn);
        ThreadBuilder::new(String::from(name))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(50).unwrap()))
            .spawn(move || {
                let _ = gate.wait(deadline_after_ms(500));
                for r in 0..YIELD_ROUNDS {
                    let expect = r * 2 + id;
                    while turn.load(Ordering::Acquire) != expect {
                        let _ = yield_current_cpu();
                    }
                    turn.store(expect + 1, Ordering::Release);
                    let _ = yield_current_cpu();
                }
            })
            .expect("spawn bench ping")
    };
    let p0 = spawn_ping("b-ping0", 0);
    let p1 = spawn_ping("b-ping1", 1);
    sleep(Duration::from_millis(5));
    let t0 = monotonic_time_nanos();
    gate.open();
    p0.join().expect("join b-ping0");
    p1.join().expect("join b-ping1");
    let ctx_dt_ns = monotonic_time_nanos().saturating_sub(t0);
    let switches = YIELD_ROUNDS * 2;
    kprintln!(
        "BENCH_CTX_SWITCH switches={switches} total_us={} avg_ns={}",
        ctx_dt_ns / 1000,
        ctx_dt_ns / (switches as u64)
    );
    yield_to_reaper();

    // 2. Priority preemption latency via WaitQueue (FIFO 40 -> FIFO 70).
    const ITERS: usize = 50;
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(40).unwrap()))
        .expect("set main FIFO 40");
    let wq = Arc::new(WaitQueue::with_order(WaitOrder::Priority));
    let seq = Arc::new(AtomicU32::new(0));
    let ts = Arc::new(AtomicU32::new(0));
    let wq_samples = Arc::new((0..ITERS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>());
    let waiter = {
        let wq = Arc::clone(&wq);
        let seq = Arc::clone(&seq);
        let ts = Arc::clone(&ts);
        let out = Arc::clone(&wq_samples);
        ThreadBuilder::new(String::from("b-preempt"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(70).unwrap()))
            .spawn(move || {
                for i in 0..ITERS {
                    let target = (i as u32) + 1;
                    let _ = wq.wait_until_deadline(deadline_after_ms(500), || {
                        seq.load(Ordering::Acquire) >= target
                    });
                    let dt =
                        (monotonic_time_nanos() as u32).wrapping_sub(ts.load(Ordering::Acquire));
                    out[i].store(dt, Ordering::Release);
                }
            })
            .expect("spawn b-preempt")
    };
    for i in 0..ITERS {
        sleep(Duration::from_millis(2));
        ts.store(monotonic_time_nanos() as u32, Ordering::Release);
        seq.store((i as u32) + 1, Ordering::Release);
        let _ = wq.notify_one();
    }
    waiter.join().expect("join b-preempt");
    let mut vals: Vec<u32> = wq_samples
        .iter()
        .map(|v| v.load(Ordering::Acquire))
        .collect();
    let (mn, p50, p99, mx) = bench_stats(&mut vals);
    kprintln!("BENCH_PREEMPT_WQ n={ITERS} min_ns={mn} p50_ns={p50} p99_ns={p99} max_ns={mx}");
    yield_to_reaper();

    // 3. Sleep timer overshoot (hard park for RT FIFO 80 vs soft park for Fair).
    let mut hard_us = Vec::with_capacity(ITERS);
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(80).unwrap()))
        .expect("set main FIFO 80");
    for _ in 0..ITERS {
        let s0 = monotonic_time_nanos();
        sleep(Duration::from_millis(5));
        let dt = monotonic_time_nanos().saturating_sub(s0);
        hard_us.push((dt.saturating_sub(5 * MS) / 1000) as u32);
    }
    let (mn, p50, p99, mx) = bench_stats(&mut hard_us);
    kprintln!("BENCH_TIMER_HARD n={ITERS} min_us={mn} p50_us={p50} p99_us={p99} max_us={mx}");

    let mut soft_us = Vec::with_capacity(ITERS);
    me.set_policy(SchedulePolicy::fair(Nice::ZERO, FairMode::Normal))
        .expect("set main Fair");
    for _ in 0..ITERS {
        let s0 = monotonic_time_nanos();
        sleep(Duration::from_millis(5));
        let dt = monotonic_time_nanos().saturating_sub(s0);
        soft_us.push((dt.saturating_sub(5 * MS) / 1000) as u32);
    }
    let (mn, p50, p99, mx) = bench_stats(&mut soft_us);
    kprintln!("BENCH_TIMER_SOFT n={ITERS} min_us={mn} p50_us={p50} p99_us={p99} max_us={mx}");

    // 4. buddy-slab-allocator alloc+dealloc average latency.
    const ALLOC_ROUNDS: u32 = 1000;
    let avg64 = bench_alloc_size(64, 8, ALLOC_ROUNDS);
    let avg512 = bench_alloc_size(512, 8, ALLOC_ROUNDS);
    let avg4k = bench_alloc_size(4096, 4096, ALLOC_ROUNDS);
    kprintln!(
        "BENCH_ALLOC rounds={ALLOC_ROUNDS} avg_64b_ns={avg64} avg_512b_ns={avg512} \
         avg_4096b_ns={avg4k}"
    );

    // 5. Optional Direction 2 IPC wakeup latency (FIFO 40 -> FIFO 70).
    #[cfg(feature = "rtos-ipc-tests")]
    {
        me.set_policy(SchedulePolicy::fifo(RtPriority::new(40).unwrap()))
            .expect("set main FIFO 40");

        let note = Arc::new(TaskNotification::new());
        let ts_n = Arc::new(AtomicU32::new(0));
        let n_samples = Arc::new((0..ITERS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>());
        let nw = {
            let note = Arc::clone(&note);
            let ts_n = Arc::clone(&ts_n);
            let out = Arc::clone(&n_samples);
            ThreadBuilder::new(String::from("b-ipc-nt"))
                .stack_size(TEST_STACK_SIZE)
                .policy(SchedulePolicy::fifo(RtPriority::new(70).unwrap()))
                .spawn(move || {
                    for i in 0..ITERS {
                        let _ = note.wait_until(0, u32::MAX, deadline_after_ms(500));
                        let dt = (monotonic_time_nanos() as u32)
                            .wrapping_sub(ts_n.load(Ordering::Acquire));
                        out[i].store(dt, Ordering::Release);
                    }
                })
                .expect("spawn b-ipc-nt")
        };
        for i in 0..ITERS {
            sleep(Duration::from_millis(2));
            ts_n.store(monotonic_time_nanos() as u32, Ordering::Release);
            let _ = note.notify(NotifyAction::SetValueWithOverwrite((i as u32) + 1));
        }
        nw.join().expect("join b-ipc-nt");
        let mut vals: Vec<u32> = n_samples
            .iter()
            .map(|v| v.load(Ordering::Acquire))
            .collect();
        let (mn, p50, p99, mx) = bench_stats(&mut vals);
        kprintln!("BENCH_IPC_NOTIFY n={ITERS} min_ns={mn} p50_ns={p50} p99_ns={p99} max_ns={mx}");
        yield_to_reaper();

        let eg = Arc::new(EventGroup::with_order(WaitOrder::Priority));
        let ts_e = Arc::new(AtomicU32::new(0));
        let e_samples = Arc::new((0..ITERS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>());
        let ew = {
            let eg = Arc::clone(&eg);
            let ts_e = Arc::clone(&ts_e);
            let out = Arc::clone(&e_samples);
            ThreadBuilder::new(String::from("b-ipc-eg"))
                .stack_size(TEST_STACK_SIZE)
                .policy(SchedulePolicy::fifo(RtPriority::new(70).unwrap()))
                .spawn(move || {
                    for i in 0..ITERS {
                        let _ =
                            eg.wait_bits_until(0x1, WaitMode::Any, true, deadline_after_ms(500));
                        let dt = (monotonic_time_nanos() as u32)
                            .wrapping_sub(ts_e.load(Ordering::Acquire));
                        out[i].store(dt, Ordering::Release);
                    }
                })
                .expect("spawn b-ipc-eg")
        };
        for _ in 0..ITERS {
            sleep(Duration::from_millis(2));
            ts_e.store(monotonic_time_nanos() as u32, Ordering::Release);
            let _ = eg.set_bits(0x1);
        }
        ew.join().expect("join b-ipc-eg");
        let mut vals: Vec<u32> = e_samples
            .iter()
            .map(|v| v.load(Ordering::Acquire))
            .collect();
        let (mn, p50, p99, mx) = bench_stats(&mut vals);
        kprintln!("BENCH_IPC_EG n={ITERS} min_ns={mn} p50_ns={p50} p99_ns={p99} max_ns={mx}");
        yield_to_reaper();

        let mq = Arc::new(MessageQueue::<u32>::with_order(4, WaitOrder::Priority).expect("mq"));
        let ts_m = Arc::new(AtomicU32::new(0));
        let m_samples = Arc::new((0..ITERS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>());
        let mw = {
            let mq = Arc::clone(&mq);
            let ts_m = Arc::clone(&ts_m);
            let out = Arc::clone(&m_samples);
            ThreadBuilder::new(String::from("b-ipc-mq"))
                .stack_size(TEST_STACK_SIZE)
                .policy(SchedulePolicy::fifo(RtPriority::new(70).unwrap()))
                .spawn(move || {
                    for i in 0..ITERS {
                        let _ = mq.recv_until(deadline_after_ms(500));
                        let dt = (monotonic_time_nanos() as u32)
                            .wrapping_sub(ts_m.load(Ordering::Acquire));
                        out[i].store(dt, Ordering::Release);
                    }
                })
                .expect("spawn b-ipc-mq")
        };
        for i in 0..ITERS {
            sleep(Duration::from_millis(2));
            ts_m.store(monotonic_time_nanos() as u32, Ordering::Release);
            let _ = mq.send((i as u32) + 1);
        }
        mw.join().expect("join b-ipc-mq");
        let mut vals: Vec<u32> = m_samples
            .iter()
            .map(|v| v.load(Ordering::Acquire))
            .collect();
        let (mn, p50, p99, mx) = bench_stats(&mut vals);
        kprintln!("BENCH_IPC_MQ n={ITERS} min_ns={mn} p50_ns={p50} p99_ns={p99} max_ns={mx}");
        yield_to_reaper();
    }

    me.set_policy(SchedulePolicy::fair(Nice::ZERO, FairMode::Normal))
        .expect("restore Fair policy");
    sleep(Duration::from_millis(5));
    let alloc = ax_alloc::global_allocator();
    kprintln!(
        "HEAP_AVAIL avail={} used={}",
        alloc.available_bytes(),
        alloc.used_bytes()
    );
    if let Some((rearm, rst, ch_en, bad)) = axplat_esp32p4::display::dma_status() {
        kprintln!("LCD_DMA rearm={rearm} rst={rst} ch={ch_en:#x} bad={bad}");
    }
    kprintln!("ARCEOS_ESP32P4_BENCH_DONE");
}

fn run_all_tests(heap_sum: u32, timer_dt_ms: u64) -> TestSummary {
    let (fifo_ok, fifo_high, fifo_low) = test_fifo_preemption();
    let (rr_ok, rr_switches, rr_irqs) = test_rr_timeslice();
    let (dl_ok, dl_adm, dl_early, dl_late, dl_fifo_preempted, cbs_base_us, cbs_dt_us, cbs_hits) =
        test_deadline_edf_and_cbs();
    #[cfg(feature = "rtos-ipc-tests")]
    let (mq_ok, mq_first_woke, eg_ok, eg_irq_bits, nt_ok, nt_recv) = {
        let (mq_ok, mq_first_woke) = test_message_queue();
        let (eg_ok, eg_irq_bits) = test_event_group();
        let (nt_ok, nt_recv) = test_task_notification();
        (
            Some(mq_ok),
            mq_first_woke,
            Some(eg_ok),
            eg_irq_bits,
            Some(nt_ok),
            nt_recv,
        )
    };
    #[cfg(not(feature = "rtos-ipc-tests"))]
    let (mq_ok, mq_first_woke, eg_ok, eg_irq_bits, nt_ok, nt_recv) = (None, 0, None, 0, None, 0);

    let summary = TestSummary {
        heap_sum,
        timer_dt_ms,
        fifo_ok,
        fifo_high,
        fifo_low,
        rr_ok,
        rr_switches,
        rr_irqs,
        dl_ok,
        dl_adm,
        dl_early,
        dl_late,
        dl_fifo_preempted,
        cbs_base_us,
        cbs_dt_us,
        cbs_hits,
        mq_ok,
        mq_first_woke,
        eg_ok,
        eg_irq_bits,
        nt_ok,
        nt_recv,
    };
    let alloc = ax_alloc::global_allocator();
    kprintln!(
        "HEAP_AVAIL avail={} used={}",
        alloc.available_bytes(),
        alloc.used_bytes()
    );
    if let Some((rearm, rst, ch_en, bad)) = axplat_esp32p4::display::dma_status() {
        kprintln!("LCD_DMA rearm={rearm} rst={rst} ch={ch_en:#x} bad={bad}");
    }
    if summary.all_pass() {
        kprintln!("ARCEOS_ESP32P4_ALL_TESTS_PASS");
    } else {
        kprintln!(
            "ARCEOS_ESP32P4_TESTS_FAIL fifo={fifo_ok} rr={rr_ok} dl={dl_ok} mq={mq_ok:?} \
             eg={eg_ok:?} nt={nt_ok:?}"
        );
    }
    summary
}

fn test_fifo_preemption() -> (bool, u32, u32) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let order = Arc::new(AtomicU32::new(0));
    let low_seq = Arc::new(AtomicU32::new(0));
    let high_seq = Arc::new(AtomicU32::new(0));

    let low = {
        let order = Arc::clone(&order);
        let low_seq = Arc::clone(&low_seq);
        ThreadBuilder::new(String::from("fifo-low"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(20).unwrap()))
            .spawn(move || {
                spin_ms(5);
                low_seq.store(order.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Release);
            })
            .expect("spawn fifo-low")
    };

    let high = {
        let order = Arc::clone(&order);
        let high_seq = Arc::clone(&high_seq);
        ThreadBuilder::new(String::from("fifo-high"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(60).unwrap()))
            .spawn(move || {
                spin_ms(5);
                high_seq.store(order.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Release);
            })
            .expect("spawn fifo-high")
    };

    sleep(Duration::from_millis(30));
    high.join().expect("join fifo-high");
    low.join().expect("join fifo-low");

    let h = high_seq.load(Ordering::Acquire);
    let l = low_seq.load(Ordering::Acquire);
    let ok = h == 1 && l == 2;
    kprintln!(
        "DIR1_FIFO_{} high_seq={h} low_seq={l}",
        if ok { "OK" } else { "FAIL" }
    );
    yield_to_reaper();
    (ok, h, l)
}

fn test_rr_timeslice() -> (bool, u32, u64) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let last = Arc::new(AtomicU32::new(0));
    let switches = Arc::new(AtomicU32::new(0));
    let gate = Arc::new(StartGate::new());
    let done_a = Arc::new(AtomicBool::new(false));
    let done_b = Arc::new(AtomicBool::new(false));
    let prio = RtPriority::new(40).unwrap();
    let rr = SchedulePolicy::round_robin_with_quantum(prio, 10 * MS).unwrap();
    let irqs_before = ax_runtime::diagnostics::timer_irq_count();

    let spawn_worker = |name: &str, id: u32, my_done: Arc<AtomicBool>| {
        let last = Arc::clone(&last);
        let switches = Arc::clone(&switches);
        let gate = Arc::clone(&gate);
        ThreadBuilder::new(String::from(name))
            .stack_size(TEST_STACK_SIZE)
            .policy(rr)
            .spawn(move || {
                let _ = gate.wait(deadline_after_ms(500));
                for _ in 0..800 {
                    burn_work_unit();
                    let prev = last.swap(id, Ordering::AcqRel);
                    if prev != 0 && prev != id {
                        switches.fetch_add(1, Ordering::AcqRel);
                    }
                }
                my_done.store(true, Ordering::Release);
            })
            .expect("spawn rr worker")
    };

    let a = spawn_worker("rr-a", 1, Arc::clone(&done_a));
    let b = spawn_worker("rr-b", 2, Arc::clone(&done_b));

    sleep(Duration::from_millis(15));
    let t0 = monotonic_time_nanos();
    gate.open();
    sleep(Duration::from_millis(500));
    let dt_ms = monotonic_time_nanos().saturating_sub(t0) / MS;
    let irqs_after = ax_runtime::diagnostics::timer_irq_count();
    a.join().expect("join rr-a");
    b.join().expect("join rr-b");

    let sw = switches.load(Ordering::Acquire);
    let irqs = irqs_after.saturating_sub(irqs_before);
    let ok = done_a.load(Ordering::Acquire) && done_b.load(Ordering::Acquire) && sw >= 4;
    kprintln!(
        "DIR1_RR_{} switches={sw} irqs={irqs} dt_ms={dt_ms}",
        if ok { "OK" } else { "FAIL" },
    );
    yield_to_reaper();
    (ok, sw, irqs)
}

fn test_deadline_edf_and_cbs() -> (bool, bool, u32, u32, bool, u32, u32, u32) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let no_flags = DeadlineFlags::from_bits(0).unwrap();

    // 1. Admission control: 99% exceeds default 95% cap.
    let over = DeadlinePolicy::new(99 * MS, 100 * MS, 100 * MS, no_flags).unwrap();
    let adm_rejected = ThreadBuilder::new(String::from("dl-over"))
        .stack_size(TEST_STACK_SIZE)
        .policy(SchedulePolicy::deadline(over))
        .spawn(|| {})
        .is_err();

    // 2. Priority-ordered simultaneous EDF release + preemption over FIFO 80 canary.
    let edf_gate = Arc::new(StartGate::with_order(WaitOrder::Priority));
    let seq = Arc::new(AtomicU32::new(0));
    let early_seq = Arc::new(AtomicU32::new(0));
    let late_seq = Arc::new(AtomicU32::new(0));
    let fifo_ran_during_dl = Arc::new(AtomicBool::new(false));
    let stop_canary = Arc::new(AtomicBool::new(false));

    // Use implicit-deadline reservations (D == P) so CBS grants full 15 ms budget
    // to both tasks on simultaneous wakeup without constrained-deadline shrinking.
    let dl_late = DeadlinePolicy::new(15 * MS, 90 * MS, 90 * MS, no_flags).unwrap();
    let dl_early = DeadlinePolicy::new(15 * MS, 40 * MS, 40 * MS, no_flags).unwrap();

    let t_late = {
        let edf_gate = Arc::clone(&edf_gate);
        let seq = Arc::clone(&seq);
        let late_seq = Arc::clone(&late_seq);
        ThreadBuilder::new(String::from("dl-late"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::deadline(dl_late))
            .spawn(move || {
                let _ = edf_gate.wait(deadline_after_ms(500));
                spin_ms(5);
                late_seq.store(seq.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Release);
            })
            .expect("spawn dl-late")
    };
    let t_early = {
        let edf_gate = Arc::clone(&edf_gate);
        let seq = Arc::clone(&seq);
        let early_seq = Arc::clone(&early_seq);
        ThreadBuilder::new(String::from("dl-early"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::deadline(dl_early))
            .spawn(move || {
                let _ = edf_gate.wait(deadline_after_ms(500));
                spin_ms(5);
                early_seq.store(seq.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Release);
            })
            .expect("spawn dl-early")
    };
    let t_fifo = {
        let edf_gate = Arc::clone(&edf_gate);
        let stop_canary = Arc::clone(&stop_canary);
        let fifo_ran_during_dl = Arc::clone(&fifo_ran_during_dl);
        let early_seq = Arc::clone(&early_seq);
        let late_seq = Arc::clone(&late_seq);
        ThreadBuilder::new(String::from("fifo-canary"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(80).unwrap()))
            .spawn(move || {
                let _ = edf_gate.wait(deadline_after_ms(500));
                while !stop_canary.load(Ordering::Acquire) {
                    if early_seq.load(Ordering::Acquire) == 0
                        || late_seq.load(Ordering::Acquire) == 0
                    {
                        fifo_ran_during_dl.store(true, Ordering::Release);
                    }
                    core::hint::spin_loop();
                }
            })
            .expect("spawn fifo-canary")
    };

    sleep(Duration::from_millis(15));
    {
        let _preempt = ax_task::sync::PreemptGuard::new();
        edf_gate.open();
    }
    sleep(Duration::from_millis(40));
    stop_canary.store(true, Ordering::Release);
    t_early.join().expect("join dl-early");
    t_late.join().expect("join dl-late");
    t_fifo.join().expect("join fifo-canary");
    yield_to_reaper();

    let es = early_seq.load(Ordering::Acquire);
    let ls = late_seq.load(Ordering::Acquire);
    let fifo_preempted = !fifo_ran_during_dl.load(Ordering::Acquire);

    // 3. CBS throttling & replenishment: 10 ms budget / 30 ms period (~56 ms CPU workload).
    let bt0 = monotonic_time_nanos();
    for _ in 0..200 {
        burn_work_unit();
    }
    let base_us = (monotonic_time_nanos().saturating_sub(bt0) / 1000) as u32;

    let cbs = DeadlinePolicy::new(10 * MS, 25 * MS, 30 * MS, no_flags).unwrap();
    let canary_hits = Arc::new(AtomicU32::new(0));
    let dl_done = Arc::new(AtomicBool::new(false));
    let dl_elapsed_us = Arc::new(AtomicU32::new(0));
    let cbs_gate = Arc::new(StartGate::new());

    let t_cbs = {
        let dl_done = Arc::clone(&dl_done);
        let dl_elapsed_us = Arc::clone(&dl_elapsed_us);
        let cbs_gate = Arc::clone(&cbs_gate);
        ThreadBuilder::new(String::from("dl-cbs"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::deadline(cbs))
            .spawn(move || {
                let _ = cbs_gate.wait(deadline_after_ms(500));
                let start = monotonic_time_nanos();
                for _ in 0..200 {
                    burn_work_unit();
                }
                let dt_us = (monotonic_time_nanos().saturating_sub(start) / 1000) as u32;
                dl_elapsed_us.store(dt_us, Ordering::Release);
                dl_done.store(true, Ordering::Release);
            })
            .expect("spawn dl-cbs")
    };

    let t_low = {
        let dl_done = Arc::clone(&dl_done);
        let canary_hits = Arc::clone(&canary_hits);
        let cbs_gate = Arc::clone(&cbs_gate);
        ThreadBuilder::new(String::from("cbs-canary"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(20).unwrap()))
            .spawn(move || {
                let _ = cbs_gate.wait(deadline_after_ms(500));
                while !dl_done.load(Ordering::Acquire) {
                    canary_hits.fetch_add(1, Ordering::AcqRel);
                    spin_ms(1);
                }
            })
            .expect("spawn cbs-canary")
    };

    sleep(Duration::from_millis(15));
    cbs_gate.open();
    sleep(Duration::from_millis(250));
    t_cbs.join().expect("join dl-cbs");
    t_low.join().expect("join cbs-canary");

    let hits = canary_hits.load(Ordering::Acquire);
    let dt_us = dl_elapsed_us.load(Ordering::Acquire);
    let cbs_throttled = dt_us > base_us.saturating_mul(2) && hits >= 20;
    let ok = adm_rejected
        && es == 1
        && ls == 2
        && fifo_preempted
        && dl_done.load(Ordering::Acquire)
        && cbs_throttled;
    kprintln!(
        "DIR1_DEADLINE_{} adm_rejected={adm_rejected} early_seq={es} late_seq={ls} \
         fifo_preempted={fifo_preempted} base_us={base_us} cbs_dt_us={dt_us} \
         cbs_canary_hits={hits}",
        if ok { "OK" } else { "FAIL" }
    );

    me.set_policy(SchedulePolicy::fair(Nice::ZERO, FairMode::Normal))
        .expect("restore Fair policy");
    sleep(Duration::from_millis(5));
    (
        ok,
        adm_rejected,
        es,
        ls,
        fifo_preempted,
        base_us,
        dt_us,
        hits,
    )
}

#[cfg(feature = "rtos-ipc-tests")]
fn test_message_queue() -> (bool, u32) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let q = MessageQueue::<u32>::new(4).expect("create q");
    for v in 1..=4 {
        q.try_send(v).expect("fill q");
    }
    let full_ok = q.try_send(5).unwrap_err().into_parts().1 == QueueError::Full;
    let r1 = q.try_recv().unwrap();
    let r2 = q.try_recv().unwrap();
    q.try_send(5).expect("wrap send 5");
    q.try_send(6).expect("wrap send 6");
    let drained = [
        q.try_recv().unwrap(),
        q.try_recv().unwrap(),
        q.try_recv().unwrap(),
        q.try_recv().unwrap(),
    ];
    let wrap_ok = r1 == Some(1) && r2 == Some(2) && drained == [Some(3), Some(4), Some(5), Some(6)];
    q.try_send(42).expect("pre-close send");
    q.close().expect("close q");
    let close_ok =
        q.try_recv().unwrap() == Some(42) && q.try_recv().unwrap_err() == QueueError::Closed;

    let pq = Arc::new(MessageQueue::<u32>::with_order(2, WaitOrder::Priority).expect("create pq"));
    let first_woke = Arc::new(AtomicU32::new(0));
    let got_hi = Arc::new(AtomicU32::new(0));

    let low = {
        let pq = Arc::clone(&pq);
        let first_woke = Arc::clone(&first_woke);
        ThreadBuilder::new(String::from("mq-low"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(20).unwrap()))
            .spawn(move || {
                let _ = pq.recv_until(deadline_after_ms(200));
                let _ = first_woke.compare_exchange(0, 20, Ordering::AcqRel, Ordering::Acquire);
            })
            .expect("spawn mq-low")
    };
    let high = {
        let pq = Arc::clone(&pq);
        let first_woke = Arc::clone(&first_woke);
        let got_hi = Arc::clone(&got_hi);
        ThreadBuilder::new(String::from("mq-high"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(60).unwrap()))
            .spawn(move || {
                let val = pq.recv_until(deadline_after_ms(200)).expect("hi recv");
                got_hi.store(val, Ordering::Release);
                let _ = first_woke.compare_exchange(0, 60, Ordering::AcqRel, Ordering::Acquire);
            })
            .expect("spawn mq-high")
    };

    sleep(Duration::from_millis(15));
    pq.send(0xCAFE).expect("send to high");
    sleep(Duration::from_millis(15));
    pq.send(0xBEEF).expect("send to low");
    high.join().expect("join mq-high");
    low.join().expect("join mq-low");

    let fw = first_woke.load(Ordering::Acquire);
    let hi = got_hi.load(Ordering::Acquire);
    let ok = full_ok && wrap_ok && close_ok && fw == 60 && hi == 0xCAFE;
    kprintln!(
        "DIR2_MQ_{} full={full_ok} wrap={wrap_ok} close={close_ok} first_woke={fw} hi_val={hi:#x}",
        if ok { "OK" } else { "FAIL" }
    );
    yield_to_reaper();
    (ok, fw)
}

#[cfg(feature = "rtos-ipc-tests")]
fn test_event_group() -> (bool, u32) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let eg = Arc::new(EventGroup::with_order(WaitOrder::Priority));
    let snap_any = Arc::new(AtomicU32::new(0));
    let snap_all = Arc::new(AtomicU32::new(0));

    let w_any = {
        let eg = Arc::clone(&eg);
        let snap_any = Arc::clone(&snap_any);
        ThreadBuilder::new(String::from("eg-any"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(30).unwrap()))
            .spawn(move || {
                let s = eg
                    .wait_bits_until(0x1, WaitMode::Any, true, deadline_after_ms(200))
                    .expect("wait any");
                snap_any.store(s, Ordering::Release);
            })
            .expect("spawn eg-any")
    };
    let w_all = {
        let eg = Arc::clone(&eg);
        let snap_all = Arc::clone(&snap_all);
        ThreadBuilder::new(String::from("eg-all"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(50).unwrap()))
            .spawn(move || {
                let s = eg
                    .wait_bits_until(0x3, WaitMode::All, true, deadline_after_ms(200))
                    .expect("wait all");
                snap_all.store(s, Ordering::Release);
            })
            .expect("spawn eg-all")
    };

    sleep(Duration::from_millis(15));
    eg.set_bits(0x3).expect("broadcast 0x3");
    w_any.join().expect("join eg-any");
    w_all.join().expect("join eg-all");

    let sa = snap_any.load(Ordering::Acquire);
    let sl = snap_all.load(Ordering::Acquire);
    let after = eg.get_bits();

    let iq = EventGroupIrqQueue::new(Arc::clone(&eg), 2).expect("create irq queue");
    iq.try_set_bits_from_isr(0x10).expect("push 0x10");
    iq.try_set_bits_from_isr(0x20).expect("push 0x20");
    let full_ok = iq.try_set_bits_from_isr(0x40) == Err(EventGroupIrqError::QueueFull);
    let drained = iq.drain_pending().expect("drain");
    let bits = eg.get_bits();

    let ok = sa == 0x3 && sl == 0x3 && after == 0 && full_ok && drained == 2 && bits == 0x30;
    kprintln!(
        "DIR2_EG_{} snap_any={sa:#x} snap_all={sl:#x} after={after:#x} irq_drained={drained} \
         irq_bits={bits:#x}",
        if ok { "OK" } else { "FAIL" }
    );
    yield_to_reaper();
    (ok, bits)
}

#[cfg(feature = "rtos-ipc-tests")]
fn test_task_notification() -> (bool, u32) {
    let me = current_thread_handle().expect("current thread");
    me.set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
        .expect("set main FIFO 90");

    let note = Arc::new(TaskNotification::new());

    let zero_ok = note.try_wait(0, 0).unwrap().is_none()
        && {
            note.notify(NotifyAction::SetValueWithOverwrite(0)).unwrap();
            note.try_wait(0, 0).unwrap() == Some(0)
        }
        && note.try_wait(0, 0).unwrap().is_none();

    note.notify(NotifyAction::Increment).unwrap();
    note.notify(NotifyAction::Increment).unwrap();
    let overwrite_err = note.notify(NotifyAction::SetValueWithoutOverwrite(99))
        == Err(NotificationError::AlreadyPending);
    let take_ok = note.try_take(false).unwrap() == Some(2)
        && note.try_take(true).unwrap() == Some(1)
        && note.try_take(true).unwrap().is_none();

    let recv_val = Arc::new(AtomicU32::new(0));
    let waiter = {
        let note = Arc::clone(&note);
        let recv_val = Arc::clone(&recv_val);
        ThreadBuilder::new(String::from("note-wait"))
            .stack_size(TEST_STACK_SIZE)
            .policy(SchedulePolicy::fifo(RtPriority::new(50).unwrap()))
            .spawn(move || {
                let v = note
                    .wait_until(0, u32::MAX, deadline_after_ms(200))
                    .expect("wait notification");
                recv_val.store(v, Ordering::Release);
            })
            .expect("spawn note-wait")
    };

    sleep(Duration::from_millis(15));
    note.notify(NotifyAction::SetBits(0xA5))
        .expect("notify 0xA5");
    waiter.join().expect("join note-wait");

    let rv = recv_val.load(Ordering::Acquire);
    let cleared = note.peek_value() == 0;
    let ok = zero_ok && overwrite_err && take_ok && rv == 0xA5 && cleared;
    kprintln!(
        "DIR2_NOTIFY_{} zero={zero_ok} no_overwrite={overwrite_err} take={take_ok} recv={rv:#x} \
         cleared={cleared}",
        if ok { "OK" } else { "FAIL" }
    );
    yield_to_reaper();
    (ok, rv)
}

#[unsafe(no_mangle)]
pub extern "C" fn main() {
    let boot_ns = monotonic_time_nanos();
    kprintln!("ARCEOS_ESP32P4_MAIN_ENTER");

    let mut vals = Vec::new();
    for i in 0u32..32 {
        vals.push(i.wrapping_mul(i));
    }
    let sum: u32 = vals.iter().sum();
    let alloc = ax_alloc::global_allocator();
    kprintln!(
        "HEAP_OK len={} sum={} avail={} used={}",
        vals.len(),
        sum,
        alloc.available_bytes(),
        alloc.used_bytes()
    );

    let t0 = monotonic_time_nanos();
    let c0 = current_ticks();
    while monotonic_time_nanos().saturating_sub(t0) < 50_000_000 {
        ax_hal::cpu::interrupt::wait_for_irqs();
    }
    let t1 = monotonic_time_nanos();
    let c1 = current_ticks();
    let timer_dt_ms = t1.saturating_sub(t0) / MS;
    kprintln!(
        "TIMER_OK dt_ns={} dt_ticks={} irq_enabled={}",
        t1.saturating_sub(t0),
        c1.saturating_sub(c0),
        ax_hal::cpu::interrupt::irqs_enabled(),
    );

    let mut summary = run_all_tests(sum, timer_dt_ms);
    let (fb_bytes, lli_bytes) = axplat_esp32p4::display::required_buffer_bytes();
    assert_eq!(fb_bytes, core::mem::size_of::<[u16; 1024 * 60]>());
    assert_eq!(lli_bytes, core::mem::size_of::<[u8; 600 * 64]>());
    let dma_ptr = DISPLAY_DMA_BUFFERS.0.get().cast::<DisplayDmaBuffers>();
    let fb_ptr = unsafe { (&raw mut (*dma_ptr).fb).cast::<u16>() };
    let lli_ptr = unsafe { (&raw mut (*dma_ptr).lli).cast::<u8>() };
    let make_stats = |s: &TestSummary, f: u64| axplat_esp32p4::display::DisplayStats {
        all_pass: s.all_pass(),
        fifo_ok: s.fifo_ok,
        rr_ok: s.rr_ok,
        dl_ok: s.dl_ok,
        mq_ok: s.mq_ok,
        eg_ok: s.eg_ok,
        nt_ok: s.nt_ok,
        uptime_ms: monotonic_time_nanos().saturating_sub(boot_ns) / MS,
        irqs: ax_runtime::diagnostics::timer_irq_count(),
        frame: f,
        heap_sum: s.heap_sum,
        rr_switches: s.rr_switches,
        cbs_hits: s.cbs_hits,
    };
    let init_stats = make_stats(&summary, 0);
    let st = axplat_esp32p4::display::init_ek79007_fb(fb_ptr, lli_ptr, &init_stats);
    kprintln!(
        "LCD_DPI_STATUS phy={:#x}->{:#x} int0={:#x} int1={:#x} ch_en={:#x} \
         sar={:#x}->{:#x}->{:#x} int={:#x}->{:#x} rearm={} rst={}",
        st.phy_status,
        st.phy_after,
        st.host_int0,
        st.host_int1,
        st.gdma_ch_en,
        st.gdma_sar_cur,
        st.gdma_sar_next,
        st.gdma_sar_later,
        st.gdma_int_stat,
        st.gdma_int_after,
        st.rearm_nodes,
        st.rearm_restarts,
    );
    let mut frame = 0u64;
    let mut rx = [0u8; 16];
    loop {
        render_dashboard(&summary, boot_ns, frame);
        axplat_esp32p4::display::draw_ui(&make_stats(&summary, frame));
        frame = frame.wrapping_add(1);
        for _ in 0..10 {
            let n = ax_hal::console::read_bytes(&mut rx);
            if rx[..n].iter().any(|&b| b == b'r' || b == b'R') {
                summary = run_all_tests(sum, timer_dt_ms);
                break;
            }
            if rx[..n].iter().any(|&b| b == b'b' || b == b'B') {
                run_rt_benchmarks();
                break;
            }
            sleep(Duration::from_millis(100));
        }
    }
}
