use std::{
    println,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use ax_std::os::arceos::{
    api::time::ax_monotonic_time,
    task::{
        sched::{CpuId, CpuSet, RtPriority, SchedulePolicy},
        sync::{MessageQueue, PreemptGuard, QueueError, WaitOrder},
        thread::{TaskError, ThreadState, current},
        time::{
            MonotonicDeadline,
            hard_timer::{
                HardKernelTimerAction, HardKernelTimerCallback,
                register_hard_restartable_kernel_timer,
            },
        },
    },
};

const TEST_TIMEOUT: Duration = Duration::from_secs(2);

fn cpu_mask(cpu: u32) -> CpuSet {
    let mut mask = CpuSet::empty(ax_task::sched::cpu_topology_len().unwrap());
    assert!(mask.insert(CpuId::new(cpu)));
    mask
}

fn wait_until(condition: impl Fn() -> bool, message: &str) {
    let started = ax_monotonic_time();
    while !condition() {
        assert!(ax_monotonic_time() - started < TEST_TIMEOUT, "{message}");
        thread::yield_now();
    }
}

fn deadline_after(duration: Duration) -> MonotonicDeadline {
    MonotonicDeadline::from_duration(ax_monotonic_time() + duration)
}

pub fn run() {
    let original_affinity = current::current_thread_handle()
        .unwrap()
        .affinity()
        .unwrap();
    test_bounded_fifo_and_close_drains_buffered();
    test_dynamic_priority_recv_and_send_order();
    test_timed_and_interruptible_send_recv();
    test_hard_irq_fifo_and_priority_rejection();
    current::set_current_thread_affinity(original_affinity).unwrap();
    println!("task_wait_queue: message queue OK");
}

fn test_bounded_fifo_and_close_drains_buffered() {
    let queue = Arc::new(MessageQueue::new(2).unwrap());
    queue.try_send(101u32).unwrap();
    queue.try_send(202u32).unwrap();
    assert_eq!(queue.try_peek(), Ok(Some(101)));
    assert_eq!(queue.try_send(303).unwrap_err().kind(), QueueError::Full);

    // Park a sender while the queue is full, then close the queue.
    let sender_queue = Arc::clone(&queue);
    let sender = ax_std::os::arceos::thread::builder("mq-close-sender".into())
        .spawn(move || {
            let err = sender_queue.send(303).unwrap_err();
            assert_eq!(err.kind(), QueueError::Closed);
            assert_eq!(err.into_inner(), 303);
        })
        .unwrap();
    wait_until(
        || sender.state() == ThreadState::Blocked,
        "full queue sender did not block",
    );

    queue.close().unwrap();
    assert!(queue.is_closed());
    assert_eq!(sender.join().unwrap(), 0);
    assert_eq!(queue.try_send(404).unwrap_err().kind(), QueueError::Closed);

    // Buffered messages remain readable in FIFO order before Closed is observed.
    assert_eq!(queue.try_peek(), Ok(Some(101)));
    assert_eq!(queue.recv(), Ok(101));
    assert_eq!(queue.recv(), Ok(202));
    assert_eq!(queue.try_recv(), Err(QueueError::Closed));
    assert_eq!(queue.recv(), Err(QueueError::Closed));
    assert_eq!(queue.try_peek(), Err(QueueError::Closed));

    // Closing an empty queue wakes blocked receivers with Closed.
    let empty = Arc::new(MessageQueue::<u32>::with_order(2, WaitOrder::Priority).unwrap());
    let receiver_queue = Arc::clone(&empty);
    let receiver = ax_std::os::arceos::thread::builder("mq-close-recv".into())
        .spawn(move || {
            assert_eq!(receiver_queue.recv(), Err(QueueError::Closed));
        })
        .unwrap();
    wait_until(
        || receiver.state() == ThreadState::Blocked,
        "empty queue receiver did not block",
    );
    empty.close().unwrap();
    assert_eq!(receiver.join().unwrap(), 0);
}

fn test_dynamic_priority_recv_and_send_order() {
    current::set_current_thread_affinity(cpu_mask(0)).unwrap();

    // 1. Receiver selection: FIFO vs Priority with dynamic rekeying and non-stealable reservation.
    for (order, rekey, expected) in [
        (WaitOrder::Fifo, 0, 0),
        (WaitOrder::Priority, 0, 1),
        (WaitOrder::Priority, 80, 0),
        (WaitOrder::Priority, 60, 0),
        (WaitOrder::Priority, 20, 1),
    ] {
        let queue = Arc::new(MessageQueue::<usize>::with_order(1, order).unwrap());
        let winner = Arc::new(AtomicUsize::new(usize::MAX));
        let spawn_receiver = |id, policy| {
            let queue = Arc::clone(&queue);
            let winner = Arc::clone(&winner);
            let task = ax_std::os::arceos::thread::builder("mq-ordered-recv".into())
                .affinity(cpu_mask(0))
                .policy(policy)
                .spawn(move || {
                    let msg = queue.recv().unwrap();
                    if msg == 1 {
                        let _ = winner.compare_exchange(
                            usize::MAX,
                            id,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    }
                })
                .unwrap();
            wait_until(
                || task.state() == ThreadState::Blocked,
                "message queue receiver did not block",
            );
            task
        };

        let first = spawn_receiver(0, SchedulePolicy::default());
        let second = spawn_receiver(1, SchedulePolicy::round_robin(RtPriority::new(60).unwrap()));
        if rekey != 0 {
            first
                .set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
                .unwrap();
            first
                .set_policy(SchedulePolicy::fifo(RtPriority::new(rekey).unwrap()))
                .unwrap();
        }
        {
            let _guard = PreemptGuard::new();
            queue.try_send(1).unwrap();
            // Granted item is reserved for the selected waiter and cannot be stolen.
            assert_eq!(queue.try_recv(), Ok(None));
            assert_eq!(queue.try_send(99).unwrap_err().kind(), QueueError::Full);
        }
        wait_until(
            || winner.load(Ordering::Acquire) != usize::MAX,
            "selected receiver did not consume message",
        );
        assert_eq!(winner.load(Ordering::Acquire), expected);
        queue.send(2).unwrap();
        assert_eq!(first.join().unwrap(), 0);
        assert_eq!(second.join().unwrap(), 0);
    }

    // 2. Sender selection: Priority rekeying and non-stealable send-slot reservation.
    for (order, rekey, expected) in [
        (WaitOrder::Fifo, 0, 100),
        (WaitOrder::Priority, 0, 200),
        (WaitOrder::Priority, 80, 100),
        (WaitOrder::Priority, 60, 100),
        (WaitOrder::Priority, 20, 200),
    ] {
        let queue = Arc::new(MessageQueue::<usize>::with_order(1, order).unwrap());
        queue.try_send(0).unwrap();

        let spawn_sender = |payload, policy| {
            let queue = Arc::clone(&queue);
            let task = ax_std::os::arceos::thread::builder("mq-ordered-send".into())
                .affinity(cpu_mask(0))
                .policy(policy)
                .spawn(move || {
                    queue.send(payload).unwrap();
                })
                .unwrap();
            wait_until(
                || task.state() == ThreadState::Blocked,
                "message queue sender did not block",
            );
            task
        };

        let first = spawn_sender(100, SchedulePolicy::default());
        let second = spawn_sender(
            200,
            SchedulePolicy::round_robin(RtPriority::new(60).unwrap()),
        );
        if rekey != 0 {
            first
                .set_policy(SchedulePolicy::fifo(RtPriority::new(90).unwrap()))
                .unwrap();
            first
                .set_policy(SchedulePolicy::fifo(RtPriority::new(rekey).unwrap()))
                .unwrap();
        }
        {
            let _guard = PreemptGuard::new();
            assert_eq!(queue.try_recv(), Ok(Some(0)));
            // Freed slot is reserved for the selected sender and cannot be stolen.
            assert_eq!(queue.try_send(999).unwrap_err().kind(), QueueError::Full);
        }
        let first_delivered = queue.recv().unwrap();
        assert_eq!(first_delivered, expected);
        let second_delivered = queue.recv().unwrap();
        assert_eq!(first_delivered + second_delivered, 300);
        assert_eq!(first.join().unwrap(), 0);
        assert_eq!(second.join().unwrap(), 0);
    }
}

fn test_timed_and_interruptible_send_recv() {
    let queue = Arc::new(MessageQueue::<u64>::with_order(1, WaitOrder::Priority).unwrap());
    assert_eq!(
        queue.recv_until(deadline_after(Duration::from_millis(10))),
        Err(QueueError::TimedOut)
    );
    queue.try_send(42).unwrap();
    let timed_out = queue
        .send_until(77, deadline_after(Duration::from_millis(10)))
        .unwrap_err();
    assert_eq!(timed_out.kind(), QueueError::TimedOut);
    assert_eq!(timed_out.into_inner(), 77);

    // Interruptible send returns ownership when cancelled and preserves queue integrity.
    let interrupted = Arc::new(AtomicBool::new(false));
    let sender_flag = Arc::clone(&interrupted);
    let sender_queue = Arc::clone(&queue);
    let sender = ax_std::os::arceos::thread::builder("mq-interrupt-send".into())
        .spawn(move || {
            let err = sender_queue
                .send_interruptible(88, || sender_flag.load(Ordering::Acquire))
                .unwrap_err();
            assert_eq!(err.kind(), QueueError::Interrupted);
            assert_eq!(err.into_inner(), 88);
        })
        .unwrap();
    wait_until(
        || sender.state() == ThreadState::Blocked,
        "interruptible sender did not block",
    );
    interrupted.store(true, Ordering::Release);
    sender.wake_handle().wake();
    assert_eq!(sender.join().unwrap(), 0);

    // Original buffered item is untouched and new sends succeed.
    assert_eq!(queue.recv(), Ok(42));
    queue.send(99).unwrap();
    assert_eq!(queue.recv(), Ok(99));
}

fn test_hard_irq_fifo_and_priority_rejection() {
    let fifo = Arc::new(MessageQueue::<u32>::new(2).unwrap());
    let priority = Arc::new(MessageQueue::<u32>::with_order(1, WaitOrder::Priority).unwrap());
    priority.try_send(7).unwrap();

    let irq_fifo = Arc::clone(&fifo);
    let irq_priority = Arc::clone(&priority);
    let checks_ok = Arc::new(AtomicBool::new(false));
    let irq_checks_ok = Arc::clone(&checks_ok);

    // SAFETY: The callback performs only bounded nonblocking FIFO queue writes
    // and context-rejection checks. Timer service reclaims captured Arcs in task context.
    let callback = unsafe {
        HardKernelTimerCallback::new(std::boxed::Box::new(move |_| {
            let unsafe_ctx = QueueError::Task(TaskError::UnsafeContext);
            let prio_rejected = irq_priority.try_send(1).unwrap_err().kind() == unsafe_ctx
                && irq_priority.try_recv() == Err(unsafe_ctx)
                && irq_priority.try_peek() == Err(unsafe_ctx)
                && irq_priority.close() == Err(unsafe_ctx);
            let fifo_ok = irq_fifo.try_send(11).is_ok()
                && irq_fifo.try_send(22).is_ok()
                && irq_fifo.try_send(33).unwrap_err().kind() == QueueError::Full;
            irq_checks_ok.store(prio_rejected && fifo_ok, Ordering::Release);
            HardKernelTimerAction::Complete
        }))
    };

    let receiver_fifo = Arc::clone(&fifo);
    let receiver = ax_std::os::arceos::thread::builder("mq-irq-recv".into())
        .spawn(move || {
            let first = receiver_fifo
                .recv_until(deadline_after(TEST_TIMEOUT))
                .unwrap();
            let second = receiver_fifo
                .recv_until(deadline_after(TEST_TIMEOUT))
                .unwrap();
            assert_eq!((first, second), (11, 22));
        })
        .unwrap();
    wait_until(
        || receiver.state() == ThreadState::Blocked,
        "IRQ message receiver did not block",
    );

    register_hard_restartable_kernel_timer(deadline_after(Duration::from_millis(5)), callback)
        .unwrap();
    assert_eq!(receiver.join().unwrap(), 0);
    assert!(
        checks_ok.load(Ordering::Acquire),
        "hard IRQ FIFO send or Priority rejection failed"
    );
    assert_eq!(priority.try_recv(), Ok(Some(7)));
}
