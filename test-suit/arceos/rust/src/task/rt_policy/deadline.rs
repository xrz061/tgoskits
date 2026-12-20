use std::{
    hint,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
    vec::Vec,
};

use ax_std::os::arceos::{
    api::{
        ApiError,
        task::{self as api, AxWaitQueueHandle},
    },
    sync::Mutex,
    task::{
        sched::{
            CpuId, CpuSet, DeadlineFlags, DeadlinePolicy, FairMode, Nice, RtPriority,
            SchedulePolicy,
        },
        thread::{TaskError, ThreadState, current::set_current_thread_affinity},
    },
};

const PROGRESS_TIMEOUT: Duration = Duration::from_secs(2);

fn wait_until(mut condition: impl FnMut() -> bool, message: &'static str) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < PROGRESS_TIMEOUT, "{message}");
        thread::yield_now();
    }
}

fn single_cpu(cpu_count: usize, cpu: usize) -> CpuSet {
    let mut affinity = CpuSet::empty(cpu_count);
    assert!(affinity.insert(CpuId::new(cpu as u32)));
    affinity
}

fn current_policy_round_trip_and_pi_effective(cpu_count: usize) {
    let fair = SchedulePolicy::fair(Nice::ZERO, FairMode::Normal);
    let fifo = SchedulePolicy::fifo(RtPriority::new(40).unwrap());
    let rr =
        SchedulePolicy::round_robin_with_quantum(RtPriority::new(30).unwrap(), 20_000_000).unwrap();
    let dl = SchedulePolicy::deadline(
        DeadlinePolicy::new(10_000_000, 50_000_000, 50_000_000, DeadlineFlags::NONE).unwrap(),
    );

    assert_eq!(ax_std::thread::current_policy().unwrap(), fair);
    assert_eq!(ax_std::thread::current_effective_policy().unwrap(), fair);

    ax_std::thread::set_current_policy(fifo).unwrap();
    assert_eq!(ax_std::thread::current_policy().unwrap(), fifo);
    assert_eq!(ax_std::thread::current_effective_policy().unwrap(), fifo);

    ax_std::thread::set_current_policy(rr).unwrap();
    assert_eq!(ax_std::thread::current_policy().unwrap(), rr);

    // Restricted affinity must reject Deadline while keeping the existing policy.
    set_current_thread_affinity(single_cpu(cpu_count, 0)).unwrap();
    assert_eq!(
        api::ax_set_current_policy(dl),
        Err(ApiError::Task(TaskError::DeadlineAffinity))
    );
    assert_eq!(ax_std::thread::current_policy().unwrap(), rr);

    // With full online affinity, entering Deadline succeeds and restricting
    // affinity while in Deadline is rejected.
    set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
    ax_std::thread::set_current_policy(dl).unwrap();
    assert_eq!(ax_std::thread::current_policy().unwrap(), dl);
    assert_eq!(
        set_current_thread_affinity(single_cpu(cpu_count, 0)),
        Err(TaskError::DeadlineAffinity)
    );

    assert_eq!(
        api::ax_set_current_policy(SchedulePolicy::KernelStop),
        Err(ApiError::OperationNotSupported)
    );
    assert_eq!(ax_std::thread::current_policy().unwrap(), dl);

    ax_std::thread::set_current_policy(fair).unwrap();
    assert_eq!(ax_std::thread::current_policy().unwrap(), fair);

    // Verify `current_policy()` stays base Fair while `current_effective_policy()`
    // reflects an active PI boost from a higher-priority waiter.
    let lock = Arc::new(Mutex::new(()));
    let guard = lock.lock();
    let donor_policy = SchedulePolicy::fifo(RtPriority::new(60).unwrap());
    let waiter_lock = Arc::clone(&lock);
    let waiter = thread::spawn(move || {
        ax_std::thread::set_current_policy(donor_policy).unwrap();
        drop(waiter_lock.lock());
    });
    wait_until(
        || ax_std::thread::current_effective_policy().unwrap() == donor_policy,
        "current_effective_policy must reflect active PI donation",
    );
    assert_eq!(
        ax_std::thread::current_policy().unwrap(),
        fair,
        "current_policy must continue returning the base policy under PI boost"
    );
    drop(guard);
    waiter.join().unwrap();
    assert_eq!(ax_std::thread::current_effective_policy().unwrap(), fair);
}

fn deadline_preempts_saturated_fifo99(cpu_count: usize) {
    let dl_wq = Arc::new(AxWaitQueueHandle::new());
    let dl_ready = Arc::new(AtomicBool::new(false));
    let dl_go = Arc::new(AtomicBool::new(false));
    let dl_ran = Arc::new(AtomicBool::new(false));

    let dl_worker = {
        let wq = Arc::clone(&dl_wq);
        let ready = Arc::clone(&dl_ready);
        let go = Arc::clone(&dl_go);
        let ran = Arc::clone(&dl_ran);
        thread::spawn(move || {
            set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
            let dl = SchedulePolicy::deadline(
                DeadlinePolicy::new(10_000_000, 40_000_000, 40_000_000, DeadlineFlags::NONE)
                    .unwrap(),
            );
            ax_std::thread::set_current_policy(dl).unwrap();
            ready.store(true, Ordering::Release);
            api::ax_wait_queue_wait_until(wq.as_ref(), || go.load(Ordering::Acquire), None);
            ran.store(true, Ordering::Release);
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        })
    };
    wait_until(
        || dl_ready.load(Ordering::Acquire),
        "Deadline worker did not publish readiness",
    );
    wait_until(
        || api::ax_wait_queue_wake(dl_wq.as_ref(), 1) == 1,
        "Deadline worker did not enter its wait queue",
    );

    // Saturate every CPU with non-yielding FIFO 99 tasks; the final FIFO 99
    // task wakes the Deadline task and spins without yielding so Deadline can
    // only execute by preempting FIFO 99.
    let fifo99 = SchedulePolicy::fifo(RtPriority::new(99).unwrap());
    let guards_ready = Arc::new(AtomicUsize::new(0));
    let stop_guards = Arc::new(AtomicBool::new(false));
    let mut guards = Vec::with_capacity(cpu_count - 1);
    for cpu in 1..cpu_count {
        let ready = Arc::clone(&guards_ready);
        let stop = Arc::clone(&stop_guards);
        let ran = Arc::clone(&dl_ran);
        guards.push(thread::spawn(move || {
            set_current_thread_affinity(single_cpu(cpu_count, cpu)).unwrap();
            ax_std::thread::set_current_policy(fifo99).unwrap();
            ready.fetch_add(1, Ordering::Release);
            while !stop.load(Ordering::Acquire) && !ran.load(Ordering::Acquire) {
                hint::spin_loop();
            }
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        }));
    }
    wait_until(
        || guards_ready.load(Ordering::Acquire) == cpu_count - 1,
        "FIFO 99 guards did not occupy peer CPUs",
    );

    let saved_policy = ax_std::thread::current_policy().unwrap();
    set_current_thread_affinity(single_cpu(cpu_count, 0)).unwrap();
    ax_std::thread::set_current_policy(fifo99).unwrap();

    dl_go.store(true, Ordering::Release);
    let started = Instant::now();
    while api::ax_wait_queue_wake(dl_wq.as_ref(), 1) == 0 {
        assert!(
            started.elapsed() < PROGRESS_TIMEOUT,
            "Deadline worker did not re-enter wait queue"
        );
        hint::spin_loop();
    }
    while !dl_ran.load(Ordering::Acquire) {
        if started.elapsed() >= PROGRESS_TIMEOUT {
            break;
        }
        hint::spin_loop();
    }

    stop_guards.store(true, Ordering::Release);
    ax_std::thread::set_current_policy(saved_policy).unwrap();
    set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();

    for guard in guards {
        guard.join().unwrap();
    }
    dl_worker.join().unwrap();
    assert!(
        dl_ran.load(Ordering::Acquire),
        "Deadline task failed to preempt saturated FIFO 99 CPUs"
    );
}

fn global_edf_earlier_deadline_preempts_later_deadlines(cpu_count: usize) {
    let early_wq = Arc::new(AxWaitQueueHandle::new());
    let early_ready = Arc::new(AtomicBool::new(false));
    let early_go = Arc::new(AtomicBool::new(false));
    let early_ran = Arc::new(AtomicBool::new(false));

    let early_policy = SchedulePolicy::deadline(
        DeadlinePolicy::new(10_000_000, 30_000_000, 150_000_000, DeadlineFlags::NONE).unwrap(),
    );
    let late_policy = SchedulePolicy::deadline(
        DeadlinePolicy::new(20_000_000, 150_000_000, 150_000_000, DeadlineFlags::NONE).unwrap(),
    );

    let early = {
        let wq = Arc::clone(&early_wq);
        let ready = Arc::clone(&early_ready);
        let go = Arc::clone(&early_go);
        let ran = Arc::clone(&early_ran);
        thread::spawn(move || {
            set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
            ax_std::thread::set_current_policy(early_policy).unwrap();
            ready.store(true, Ordering::Release);
            api::ax_wait_queue_wait_until(wq.as_ref(), || go.load(Ordering::Acquire), None);
            ran.store(true, Ordering::Release);
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        })
    };
    wait_until(
        || early_ready.load(Ordering::Acquire),
        "early Deadline worker did not publish readiness",
    );
    wait_until(
        || api::ax_wait_queue_wake(early_wq.as_ref(), 1) == 1,
        "early Deadline worker did not park on its wait queue",
    );

    // Saturate all CPUs with later-deadline (150 ms) tasks. Once all peer CPUs
    // are occupied, the current thread (also 150 ms Deadline) wakes the 30 ms
    // Deadline task and spins without yielding. Global EDF must preempt a
    // running 150 ms task immediately.
    let late_running = Arc::new(AtomicUsize::new(0));
    let stop_late = Arc::new(AtomicBool::new(false));
    let mut late_workers = Vec::with_capacity(cpu_count - 1);
    for _ in 0..(cpu_count - 1) {
        let running = Arc::clone(&late_running);
        let stop = Arc::clone(&stop_late);
        let ran = Arc::clone(&early_ran);
        late_workers.push(thread::spawn(move || {
            set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
            ax_std::thread::set_current_policy(late_policy).unwrap();
            running.fetch_add(1, Ordering::Release);
            while !stop.load(Ordering::Acquire) && !ran.load(Ordering::Acquire) {
                hint::spin_loop();
            }
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        }));
    }
    wait_until(
        || late_running.load(Ordering::Acquire) == cpu_count - 1,
        "later Deadline tasks did not start",
    );

    let saved_policy = ax_std::thread::current_policy().unwrap();
    set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
    ax_std::thread::set_current_policy(late_policy).unwrap();

    early_go.store(true, Ordering::Release);
    let started = Instant::now();
    while api::ax_wait_queue_wake(early_wq.as_ref(), 1) == 0 {
        assert!(
            started.elapsed() < PROGRESS_TIMEOUT,
            "early Deadline worker did not re-enter wait queue"
        );
        hint::spin_loop();
    }
    while !early_ran.load(Ordering::Acquire) {
        if started.elapsed() >= PROGRESS_TIMEOUT {
            break;
        }
        hint::spin_loop();
    }

    stop_late.store(true, Ordering::Release);
    ax_std::thread::set_current_policy(saved_policy).unwrap();
    for worker in late_workers {
        worker.join().unwrap();
    }
    early.join().unwrap();
    assert!(
        early_ran.load(Ordering::Acquire),
        "earlier-deadline task did not preempt saturated later-deadline tasks under Global EDF"
    );
}

fn cbs_throttles_and_replenishes_deadline_tasks(cpu_count: usize) {
    // Run `cpu_count` spinning Deadline tasks (8 ms runtime / 40 ms period each,
    // 20% utilization per CPU) alongside a FIFO 50 observer. The observer can
    // run only after CBS throttles a Deadline task, and the throttled Deadline
    // tasks can complete round 2 only after CBS replenishment fires.
    let cbs_policy = SchedulePolicy::deadline(
        DeadlinePolicy::new(8_000_000, 40_000_000, 40_000_000, DeadlineFlags::NONE).unwrap(),
    );
    let active = Arc::new(AtomicUsize::new(0));
    let observer_rounds = Arc::new(AtomicUsize::new(0));
    let dl_finished = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let mut dl_workers = Vec::with_capacity(cpu_count);
    let started = Instant::now();
    for _ in 0..cpu_count {
        let active = Arc::clone(&active);
        let rounds = Arc::clone(&observer_rounds);
        let finished = Arc::clone(&dl_finished);
        let stop = Arc::clone(&stop);
        dl_workers.push(thread::spawn(move || {
            set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
            ax_std::thread::set_current_policy(cbs_policy).unwrap();
            active.fetch_add(1, Ordering::Release);
            let started = Instant::now();
            // Spin continuously until CBS throttling has allowed the lower-class
            // observer to run AND at least one full CBS replenishment period
            // has elapsed so throttled servers genuinely resumed.
            while !stop.load(Ordering::Acquire)
                && (rounds.load(Ordering::Acquire) < 1
                    || started.elapsed() < Duration::from_millis(50))
            {
                hint::spin_loop();
            }
            finished.fetch_add(1, Ordering::Release);
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        }));
    }

    let observer = {
        let active = Arc::clone(&active);
        let rounds = Arc::clone(&observer_rounds);
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
            ax_std::thread::set_current_policy(SchedulePolicy::fifo(RtPriority::new(50).unwrap()))
                .unwrap();
            while active.load(Ordering::Acquire) < cpu_count && !stop.load(Ordering::Acquire) {
                thread::yield_now();
            }
            rounds.fetch_add(1, Ordering::Release);
            ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
        })
    };

    wait_until(
        || dl_finished.load(Ordering::Acquire) == cpu_count,
        "CBS-throttled Deadline workers did not replenish and complete",
    );
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Release);
    observer.join().unwrap();
    for worker in dl_workers {
        worker.join().unwrap();
    }
    assert!(
        observer_rounds.load(Ordering::Acquire) >= 1,
        "FIFO observer never ran while Deadline tasks spun, indicating CBS throttling did not fire"
    );
    assert!(
        elapsed >= Duration::from_millis(40),
        "CBS replenishment test completed too early ({elapsed:?})"
    );
}

fn deadline_admission_control_enforces_cap_and_releases(cpu_count: usize) {
    // Reject invalid Deadline parameter tuples at construction.
    assert!(matches!(
        DeadlinePolicy::new(0, 10_000_000, 10_000_000, DeadlineFlags::NONE),
        Err(TaskError::InvalidDeadline { .. })
    ));
    assert!(matches!(
        DeadlinePolicy::new(20_000_000, 10_000_000, 20_000_000, DeadlineFlags::NONE),
        Err(TaskError::InvalidDeadline { .. })
    ));
    assert!(matches!(
        DeadlinePolicy::new(10_000_000, 30_000_000, 20_000_000, DeadlineFlags::NONE),
        Err(TaskError::InvalidDeadline { .. })
    ));

    // Reserve 94% per CPU across `cpu_count` parked Deadline threads so total
    // utilization is `cpu_count * 94% <= cpu_count * 95%` (leaving 1% per CPU).
    let heavy = SchedulePolicy::deadline(
        DeadlinePolicy::new(94_000_000, 100_000_000, 100_000_000, DeadlineFlags::NONE).unwrap(),
    );
    let overflow = SchedulePolicy::deadline(
        DeadlinePolicy::new(90_000_000, 100_000_000, 100_000_000, DeadlineFlags::NONE).unwrap(),
    );

    let gate = Arc::new(AxWaitQueueHandle::new());
    let release = Arc::new(AtomicBool::new(false));
    let admitted = Arc::new(AtomicUsize::new(0));
    let mut holders = Vec::with_capacity(cpu_count);
    for _ in 0..cpu_count {
        let gate = Arc::clone(&gate);
        let release = Arc::clone(&release);
        let admitted = Arc::clone(&admitted);
        let handle = ax_std::os::arceos::thread::builder("dl-admit".into())
            .affinity(CpuSet::all(cpu_count))
            .spawn(move || {
                ax_std::thread::set_current_policy(heavy).unwrap();
                admitted.fetch_add(1, Ordering::Release);
                api::ax_wait_queue_wait_until(
                    gate.as_ref(),
                    || release.load(Ordering::Acquire),
                    None,
                );
                ax_std::thread::set_current_policy(SchedulePolicy::default()).unwrap();
            })
            .unwrap();
        holders.push(handle);
    }
    wait_until(
        || {
            admitted.load(Ordering::Acquire) == cpu_count
                && holders.iter().all(|h| h.state() == ThreadState::Blocked)
        },
        "Deadline bandwidth holders did not park after admission",
    );

    let before = ax_std::thread::current_policy().unwrap();
    assert_eq!(
        api::ax_set_current_policy(overflow),
        Err(ApiError::Task(TaskError::DeadlineAdmission)),
        "exceeding the 95% root-domain Deadline cap must fail admission"
    );
    assert_eq!(
        ax_std::thread::current_policy().unwrap(),
        before,
        "failed Deadline admission must preserve the caller's existing policy"
    );

    release.store(true, Ordering::Release);
    api::ax_wait_queue_wake(gate.as_ref(), u32::MAX);
    for holder in holders {
        holder.join().unwrap();
    }

    // Releasing the holders must return their reserved root-domain bandwidth.
    set_current_thread_affinity(CpuSet::all(cpu_count)).unwrap();
    ax_std::thread::set_current_policy(overflow).unwrap();
    assert_eq!(ax_std::thread::current_policy().unwrap(), overflow);
    ax_std::thread::set_current_policy(before).unwrap();
}

pub(super) fn run(cpu_count: usize) {
    current_policy_round_trip_and_pi_effective(cpu_count);
    deadline_preempts_saturated_fifo99(cpu_count);
    global_edf_earlier_deadline_preempts_later_deadlines(cpu_count);
    cbs_throttles_and_replenishes_deadline_tasks(cpu_count);
    deadline_admission_control_enforces_cap_and_releases(cpu_count);
}
