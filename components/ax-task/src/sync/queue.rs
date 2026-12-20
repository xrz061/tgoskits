//! Bounded typed message queue with ordered wait and direct slot/item reservation.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{fmt, mem::MaybeUninit};

use super::{
    RawSpinLock, WaitOrder,
    wait::{WaitRegistration, WaitSet},
};
use crate::{
    runtime::{context::runtime_task_system, task_runtime},
    thread::{
        TaskError, WaitWakeClaimState,
        current::{self, CurrentParkStart},
    },
    time::MonotonicDeadline,
};

/// Failure returned by [`MessageQueue`] operations.
#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
pub enum QueueError {
    /// Queue capacity must be at least one slot.
    #[error("message queue capacity must be non-zero")]
    InvalidCapacity,
    /// Nonblocking send observed no free slot.
    #[error("message queue is full")]
    Full,
    /// The queue has been closed and cannot accept new messages or has no more buffered items.
    #[error("message queue is closed")]
    Closed,
    /// The interruption predicate won cancellation before a slot or message was granted.
    #[error("message queue wait interrupted")]
    Interrupted,
    /// The absolute deadline expired before a slot or message was granted.
    #[error("message queue wait timed out")]
    TimedOut,
    /// The scheduler rejected the caller's context or park transaction.
    #[error(transparent)]
    Task(#[from] TaskError),
}

/// Failure returned by [`MessageQueue`] send operations, returning ownership of the unsent value.
pub struct QueueSendError<T> {
    value: T,
    kind: QueueError,
}

impl<T> QueueSendError<T> {
    const fn new(value: T, kind: QueueError) -> Self {
        Self { value, kind }
    }

    /// Returns the reason the send failed.
    pub const fn kind(&self) -> QueueError {
        self.kind
    }

    /// Recovers the unsent message value.
    pub fn into_inner(self) -> T {
        self.value
    }

    /// Splits this error into the unsent value and its failure kind.
    pub fn into_parts(self) -> (T, QueueError) {
        (self.value, self.kind)
    }
}

impl<T> fmt::Debug for QueueSendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueSendError")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl<T> fmt::Display for QueueSendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "message queue send failed: {}", self.kind)
    }
}

impl<T: PartialEq> PartialEq for QueueSendError<T> {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.value == other.value
    }
}

impl<T: Eq> Eq for QueueSendError<T> {}

impl<T> core::error::Error for QueueSendError<T> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        Some(&self.kind)
    }
}

/// A bounded, fixed-capacity typed message queue with explicit [`WaitOrder`].
///
/// Capacity storage is pre-allocated at creation so steady-state sends and receives
/// perform no ring-buffer allocations. Reserved send slots and reserved buffered
/// items cannot be stolen by newly arriving callers, preserving priority handoff.
///
/// FIFO nonblocking operations (`try_send`, `try_recv`, `try_peek`) are IRQ-safe.
/// Priority operations and [`Self::close`] require task context.
pub struct MessageQueue<T> {
    state: RawSpinLock<QueueState<T>>,
    send_waiters: WaitSet,
    recv_waiters: WaitSet,
}

struct QueueState<T> {
    slots: Box<[MaybeUninit<T>]>,
    head: usize,
    len: usize,
    // Invariants:
    //   len + reserved_sends <= slots.len()
    //   reserved_recvs <= len
    reserved_sends: usize,
    reserved_recvs: usize,
    send_queued: usize,
    recv_queued: usize,
    closed: bool,
}

impl<T> QueueState<T> {
    fn new(capacity: usize) -> Self {
        let mut slots = Vec::with_capacity(capacity);
        slots.resize_with(capacity, MaybeUninit::uninit);
        Self {
            slots: slots.into_boxed_slice(),
            head: 0,
            len: 0,
            reserved_sends: 0,
            reserved_recvs: 0,
            send_queued: 0,
            recv_queued: 0,
            closed: false,
        }
    }

    fn capacity(&self) -> usize {
        self.slots.len()
    }

    fn free_slots(&self) -> usize {
        self.capacity() - self.len - self.reserved_sends
    }

    fn available_items(&self) -> usize {
        self.len - self.reserved_recvs
    }

    fn push_back_unchecked(&mut self, value: T) {
        debug_assert!(self.len < self.slots.len());
        let tail = (self.head + self.len) % self.slots.len();
        self.slots[tail].write(value);
        self.len += 1;
    }

    fn pop_front_unchecked(&mut self) -> T {
        debug_assert!(self.len > 0);
        // SAFETY: `head` points to an initialized element whenever `len > 0`.
        let item = unsafe { self.slots[self.head].assume_init_read() };
        self.head = (self.head + 1) % self.slots.len();
        self.len -= 1;
        item
    }

    fn peek_front(&self) -> Option<T>
    where
        T: Copy,
    {
        if self.available_items() == 0 {
            return None;
        }
        // SAFETY: `available_items() > 0` guarantees `len > 0`, so `head` is initialized.
        Some(unsafe { self.slots[self.head].assume_init() })
    }

    fn assign_recv(&mut self, waiters: &WaitSet) -> Option<Arc<WaitRegistration>> {
        if self.recv_queued == 0 || self.available_items() == 0 {
            return None;
        }
        let selected = waiters.pop(None).expect("queued receive waiter");
        assert!(
            selected.claim.select(),
            "queued receive waiter must accept grant selection once"
        );
        self.recv_queued -= 1;
        self.reserved_recvs += 1;
        Some(selected)
    }

    fn assign_send(&mut self, waiters: &WaitSet) -> Option<Arc<WaitRegistration>> {
        if self.closed || self.send_queued == 0 || self.free_slots() == 0 {
            return None;
        }
        let selected = waiters.pop(None).expect("queued send waiter");
        assert!(
            selected.claim.select(),
            "queued send waiter must accept grant selection once"
        );
        self.send_queued -= 1;
        self.reserved_sends += 1;
        Some(selected)
    }

    fn cancel_send(&mut self, node: &Arc<WaitRegistration>) {
        node.unlink();
        self.send_queued -= 1;
    }

    fn cancel_recv(&mut self, node: &Arc<WaitRegistration>) {
        node.unlink();
        self.recv_queued -= 1;
    }
}

impl<T> Drop for QueueState<T> {
    fn drop(&mut self) {
        while self.len > 0 {
            let _ = self.pop_front_unchecked();
        }
    }
}

enum FastSend<T> {
    Sent(Option<Arc<WaitRegistration>>),
    Closed(T),
    Full(T),
}

impl<T> MessageQueue<T> {
    /// Creates a bounded FIFO message queue with `capacity` slots.
    pub fn new(capacity: usize) -> Result<Self, QueueError> {
        Self::with_order(capacity, WaitOrder::Fifo)
    }

    /// Creates a bounded message queue with an explicit waiter selection order.
    pub fn with_order(capacity: usize, order: WaitOrder) -> Result<Self, QueueError> {
        if capacity == 0 {
            return Err(QueueError::InvalidCapacity);
        }
        Ok(Self {
            state: RawSpinLock::new(QueueState::new(capacity)),
            send_waiters: WaitSet::new(order),
            recv_waiters: WaitSet::new(order),
        })
    }

    /// Returns the fixed slot capacity of this queue.
    pub fn capacity(&self) -> usize {
        self.state.lock_irqsave().capacity()
    }

    /// Returns the wait selection order configured for senders and receivers.
    pub fn order(&self) -> WaitOrder {
        self.send_waiters.order()
    }

    /// Returns the number of messages currently buffered in the queue.
    pub fn len(&self) -> usize {
        self.state.lock_irqsave().len
    }

    /// Returns whether no messages are currently buffered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns whether no unreserved send slots are currently available.
    pub fn is_full(&self) -> bool {
        self.state.lock_irqsave().free_slots() == 0
    }

    /// Returns whether [`Self::close`] has been called on this queue.
    pub fn is_closed(&self) -> bool {
        self.state.lock_irqsave().closed
    }

    fn check_nonblocking_context(&self) -> Result<(), QueueError> {
        if self.order() == WaitOrder::Priority {
            crate::runtime::context::validate_task_context()?;
        }
        Ok(())
    }

    fn try_send_fast(&self, value: T) -> FastSend<T> {
        let mut state = self.state.lock_irqsave();
        if state.closed {
            return FastSend::Closed(value);
        }
        if state.free_slots() == 0 {
            return FastSend::Full(value);
        }
        state.push_back_unchecked(value);
        FastSend::Sent(state.assign_recv(&self.recv_waiters))
    }

    /// Attempts to enqueue `value` without blocking.
    ///
    /// Fails with [`QueueError::Full`] when no unreserved slot is free, or
    /// [`QueueError::Closed`] after [`Self::close`].
    pub fn try_send(&self, value: T) -> Result<(), QueueSendError<T>> {
        if let Err(error) = self.check_nonblocking_context() {
            return Err(QueueSendError::new(value, error));
        }
        match self.try_send_fast(value) {
            FastSend::Sent(wake_recv) => {
                if let Some(node) = wake_recv {
                    deliver(node);
                }
                Ok(())
            }
            FastSend::Closed(value) => Err(QueueSendError::new(value, QueueError::Closed)),
            FastSend::Full(value) => Err(QueueSendError::new(value, QueueError::Full)),
        }
    }

    /// Enqueues `value`, blocking until a slot is granted or the queue closes.
    pub fn send(&self, value: T) -> Result<(), QueueSendError<T>> {
        self.send_inner(value, None, || false)
    }

    /// Enqueues `value`, blocking until a slot is granted, `deadline` expires, or the queue closes.
    pub fn send_until(
        &self,
        value: T,
        deadline: MonotonicDeadline,
    ) -> Result<(), QueueSendError<T>> {
        self.send_inner(value, Some(deadline), || false)
    }

    /// Enqueues `value` while honoring an interruption predicate whose publisher also wakes this task.
    pub fn send_interruptible(
        &self,
        value: T,
        interrupted: impl FnMut() -> bool,
    ) -> Result<(), QueueSendError<T>> {
        self.send_inner(value, None, interrupted)
    }

    /// Attempts to dequeue the front unreserved message without blocking.
    ///
    /// Returns `Ok(None)` when the queue is open and has no unreserved message, or
    /// `Err(QueueError::Closed)` once closed and empty.
    pub fn try_recv(&self) -> Result<Option<T>, QueueError> {
        self.check_nonblocking_context()?;
        let (result, wake_send) = {
            let mut state = self.state.lock_irqsave();
            if state.available_items() == 0 {
                if state.closed {
                    (Err(QueueError::Closed), None)
                } else {
                    (Ok(None), None)
                }
            } else {
                let item = state.pop_front_unchecked();
                let wake_send = state.assign_send(&self.send_waiters);
                (Ok(Some(item)), wake_send)
            }
        };
        if let Some(node) = wake_send {
            deliver(node);
        }
        result
    }

    /// Dequeues one message, blocking until one is granted or the closed queue is drained.
    pub fn recv(&self) -> Result<T, QueueError> {
        self.recv_inner(None, || false)
    }

    /// Dequeues one message before `deadline`, or returns [`QueueError::TimedOut`].
    pub fn recv_until(&self, deadline: MonotonicDeadline) -> Result<T, QueueError> {
        self.recv_inner(Some(deadline), || false)
    }

    /// Dequeues one message while honoring an interruption predicate whose publisher also wakes this task.
    pub fn recv_interruptible(&self, interrupted: impl FnMut() -> bool) -> Result<T, QueueError> {
        self.recv_inner(None, interrupted)
    }

    /// Copies the front unreserved message without removing it.
    pub fn try_peek(&self) -> Result<Option<T>, QueueError>
    where
        T: Copy,
    {
        self.check_nonblocking_context()?;
        let state = self.state.lock_irqsave();
        if let Some(item) = state.peek_front() {
            Ok(Some(item))
        } else if state.closed {
            Err(QueueError::Closed)
        } else {
            Ok(None)
        }
    }

    /// Closes the queue and wakes all currently waiting senders and receivers.
    ///
    /// Already buffered messages remain readable until drained.
    pub fn close(&self) -> Result<(), QueueError> {
        crate::runtime::context::validate_task_context()?;
        loop {
            let next = {
                let mut state = self.state.lock_irqsave();
                state.closed = true;
                if state.send_queued > 0 {
                    let node = self.send_waiters.pop(None).expect("queued send waiter");
                    state.send_queued -= 1;
                    Some(node)
                } else if state.recv_queued > 0 {
                    let node = self.recv_waiters.pop(None).expect("queued receive waiter");
                    state.recv_queued -= 1;
                    Some(node)
                } else {
                    None
                }
            };
            let Some(node) = next else {
                break;
            };
            deliver(node);
        }
        Ok(())
    }

    fn send_inner(
        &self,
        mut value: T,
        deadline: Option<MonotonicDeadline>,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), QueueSendError<T>> {
        if let Err(error) = current::validate_blocking_context() {
            return Err(QueueSendError::new(value, error.into()));
        }
        match self.try_send_fast(value) {
            FastSend::Sent(wake_recv) => {
                if let Some(node) = wake_recv {
                    deliver(node);
                }
                return Ok(());
            }
            FastSend::Closed(value) => return Err(QueueSendError::new(value, QueueError::Closed)),
            FastSend::Full(v) => value = v,
        }

        let wake = match current::current_thread_handle() {
            Ok(handle) => handle.into_wake_handle(),
            Err(error) => return Err(QueueSendError::new(value, error.into())),
        };
        let mut node = self.send_waiters.prepare(wake);
        let park = loop {
            if let Some(error) = cancellation(deadline, interrupted()) {
                return Err(QueueSendError::new(value, error));
            }
            match current::begin_current_park() {
                Ok(CurrentParkStart::Prepared(park)) => break park,
                Ok(CurrentParkStart::Notified) => match self.try_send_fast(value) {
                    FastSend::Sent(wake_recv) => {
                        if let Some(node) = wake_recv {
                            deliver(node);
                        }
                        return Ok(());
                    }
                    FastSend::Closed(value) => {
                        return Err(QueueSendError::new(value, QueueError::Closed));
                    }
                    FastSend::Full(v) => value = v,
                },
                Err(error) => return Err(QueueSendError::new(value, error.into())),
            }
        };

        node.start(&park);
        let queued = node.publish(&self.state, |state| {
            if state.closed {
                return false;
            }
            if state.free_slots() > 0 {
                state.reserved_sends += 1;
                assert!(
                    node.claim.select(),
                    "fresh send registration must accept pre-park reservation"
                );
                return false;
            }
            state.send_queued += 1;
            true
        });
        let queued = match queued {
            Ok(queued) => queued,
            Err(error) => {
                let error = park.cancel().err().unwrap_or(error);
                return Err(QueueSendError::new(value, error.into()));
            }
        };

        let mut registration = SendRegistration {
            queue: self,
            node,
            finished: false,
        };
        if !queued {
            if let Err(error) = park.cancel() {
                return Err(QueueSendError::new(value, error.into()));
            }
            return registration
                .finish(Some(value), None)
                .expect("pre-park send reservation or close must resolve");
        }
        registration.wait(value, park, deadline, interrupted)
    }

    fn recv_inner(
        &self,
        deadline: Option<MonotonicDeadline>,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<T, QueueError> {
        current::validate_blocking_context()?;
        if let Some(item) = self.try_recv()? {
            return Ok(item);
        }

        let mut node = self
            .recv_waiters
            .prepare(current::current_thread_handle()?.into_wake_handle());
        let park = loop {
            if let Some(error) = cancellation(deadline, interrupted()) {
                return Err(error);
            }
            if let CurrentParkStart::Prepared(park) = current::begin_current_park()? {
                break park;
            }
            if let Some(item) = self.try_recv()? {
                return Ok(item);
            }
        };

        node.start(&park);
        let queued = node.publish(&self.state, |state| {
            if state.available_items() > 0 {
                state.reserved_recvs += 1;
                assert!(
                    node.claim.select(),
                    "fresh receive registration must accept pre-park reservation"
                );
                return false;
            }
            if state.closed {
                return false;
            }
            state.recv_queued += 1;
            true
        });
        let queued = match queued {
            Ok(queued) => queued,
            Err(error) => {
                let error = park.cancel().err().unwrap_or(error);
                return Err(error.into());
            }
        };

        let mut registration = RecvRegistration {
            queue: self,
            node,
            finished: false,
        };
        if !queued {
            park.cancel()?;
            return registration
                .finish(None)
                .expect("pre-park receive reservation or close must resolve");
        }
        registration.wait(park, deadline, interrupted)
    }
}

struct SendRegistration<'a, T> {
    queue: &'a MessageQueue<T>,
    node: Arc<WaitRegistration>,
    finished: bool,
}

impl<T> SendRegistration<'_, T> {
    fn wait(
        &mut self,
        mut value: T,
        mut park: current::PreparedCurrentPark,
        deadline: Option<MonotonicDeadline>,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), QueueSendError<T>> {
        loop {
            if let Some(end) = deadline
                && let Err(error) = park.arm_deadline(end)
            {
                let error = park.cancel().err().unwrap_or(error);
                return self
                    .finish(Some(value), Some(error.into()))
                    .expect("timer failure must resolve send wait");
            }
            let result = park.commit();
            let mut pending_value = Some(value);
            loop {
                let failure = match result {
                    Err(error) => Some(error.into()),
                    Ok(_) => cancellation(deadline, interrupted()),
                };
                if let Some(outcome) = self.finish_opt(&mut pending_value, failure) {
                    return outcome;
                }
                match current::begin_current_park() {
                    Ok(CurrentParkStart::Notified) => continue,
                    Ok(CurrentParkStart::Prepared(next)) => {
                        park = next;
                        break;
                    }
                    Err(error) => {
                        return self
                            .finish(pending_value, Some(error.into()))
                            .expect("park failure must resolve send wait");
                    }
                }
            }
            value = pending_value.expect("unsent value retained across unrelated wake");

            let queued = {
                let _state = self.queue.state.lock_irqsave();
                if self.node.queued() {
                    self.node.rearm(park.generation());
                    true
                } else {
                    false
                }
            };
            if !queued {
                if let Err(error) = park.cancel() {
                    return Err(QueueSendError::new(value, error.into()));
                }
                return self
                    .finish(Some(value), None)
                    .expect("selected or closed send must resolve");
            }
        }
    }

    fn finish(
        &mut self,
        mut value: Option<T>,
        failure: Option<QueueError>,
    ) -> Option<Result<(), QueueSendError<T>>> {
        self.finish_opt(&mut value, failure)
    }

    fn finish_opt(
        &mut self,
        value: &mut Option<T>,
        failure: Option<QueueError>,
    ) -> Option<Result<(), QueueSendError<T>>> {
        let (outcome, wake_recv) = {
            let mut state = self.queue.state.lock_irqsave();
            if self.node.queued() {
                let error = failure?;
                state.cancel_send(&self.node);
                self.finished = true;
                (
                    Err(QueueSendError::new(
                        value.take().expect("unsent value on cancel"),
                        error,
                    )),
                    None,
                )
            } else if self.node.claim.state() == WaitWakeClaimState::Selected {
                state.reserved_sends -= 1;
                self.finished = true;
                if state.closed {
                    (
                        Err(QueueSendError::new(
                            value.take().expect("unsent value on close"),
                            QueueError::Closed,
                        )),
                        None,
                    )
                } else {
                    state.push_back_unchecked(value.take().expect("unsent value on grant"));
                    (Ok(()), state.assign_recv(&self.queue.recv_waiters))
                }
            } else {
                self.finished = true;
                (
                    Err(QueueSendError::new(
                        value.take().expect("unsent value on close wake"),
                        QueueError::Closed,
                    )),
                    None,
                )
            }
        };
        if let Some(node) = wake_recv {
            deliver(node);
        }
        Some(outcome)
    }
}

impl<T> Drop for SendRegistration<'_, T> {
    fn drop(&mut self) {
        let mut transfer = None;
        if !self.finished {
            let mut state = self.queue.state.lock_irqsave();
            if self.node.queued() {
                state.cancel_send(&self.node);
            } else if self.node.claim.state() == WaitWakeClaimState::Selected {
                state.reserved_sends -= 1;
                transfer = state.assign_send(&self.queue.send_waiters);
            }
        }
        self.node.unbind();
        if let Some(next) = transfer {
            deliver(next);
        }
    }
}

struct RecvRegistration<'a, T> {
    queue: &'a MessageQueue<T>,
    node: Arc<WaitRegistration>,
    finished: bool,
}

impl<T> RecvRegistration<'_, T> {
    fn wait(
        &mut self,
        mut park: current::PreparedCurrentPark,
        deadline: Option<MonotonicDeadline>,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<T, QueueError> {
        loop {
            if let Some(end) = deadline
                && let Err(error) = park.arm_deadline(end)
            {
                let error = park.cancel().err().unwrap_or(error);
                return self
                    .finish(Some(error.into()))
                    .expect("timer failure must resolve receive wait");
            }
            let result = park.commit();
            loop {
                let failure = match result {
                    Err(error) => Some(error.into()),
                    Ok(_) => cancellation(deadline, interrupted()),
                };
                if let Some(outcome) = self.finish(failure) {
                    return outcome;
                }
                match current::begin_current_park() {
                    Ok(CurrentParkStart::Notified) => continue,
                    Ok(CurrentParkStart::Prepared(next)) => {
                        park = next;
                        break;
                    }
                    Err(error) => {
                        return self
                            .finish(Some(error.into()))
                            .expect("park failure must resolve receive wait");
                    }
                }
            }

            let queued = {
                let _state = self.queue.state.lock_irqsave();
                if self.node.queued() {
                    self.node.rearm(park.generation());
                    true
                } else {
                    false
                }
            };
            if !queued {
                park.cancel()?;
                return self
                    .finish(None)
                    .expect("selected or closed receive must resolve");
            }
        }
    }

    fn finish(&mut self, failure: Option<QueueError>) -> Option<Result<T, QueueError>> {
        let (outcome, wake_send) = {
            let mut state = self.queue.state.lock_irqsave();
            if self.node.queued() {
                let error = failure?;
                state.cancel_recv(&self.node);
                self.finished = true;
                (Err(error), None)
            } else if self.node.claim.state() == WaitWakeClaimState::Selected {
                state.reserved_recvs -= 1;
                let item = state.pop_front_unchecked();
                let wake_send = state.assign_send(&self.queue.send_waiters);
                self.finished = true;
                (Ok(item), wake_send)
            } else {
                self.finished = true;
                (Err(QueueError::Closed), None)
            }
        };
        if let Some(node) = wake_send {
            deliver(node);
        }
        Some(outcome)
    }
}

impl<T> Drop for RecvRegistration<'_, T> {
    fn drop(&mut self) {
        let mut transfer = None;
        if !self.finished {
            let mut state = self.queue.state.lock_irqsave();
            if self.node.queued() {
                state.cancel_recv(&self.node);
            } else if self.node.claim.state() == WaitWakeClaimState::Selected {
                state.reserved_recvs -= 1;
                transfer = state.assign_recv(&self.queue.recv_waiters);
            }
        }
        self.node.unbind();
        if let Some(next) = transfer {
            deliver(next);
        }
    }
}

fn cancellation(deadline: Option<MonotonicDeadline>, interrupted: bool) -> Option<QueueError> {
    if interrupted {
        Some(QueueError::Interrupted)
    } else if deadline.is_some_and(|end| task_runtime::monotonic_now().reached(end)) {
        Some(QueueError::TimedOut)
    } else {
        None
    }
}

fn deliver(node: Arc<WaitRegistration>) {
    let system = runtime_task_system().expect("registered queue waiter has a live scheduler");
    system.wake_park_generation(&node.wake.core, node.generation());
    if task_runtime::in_hard_irq() {
        system.retired_waiters.push(node);
        system.publish_resource_release_ready();
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn rejects_zero_capacity_and_tracks_ring_wraparound() {
        assert_eq!(
            MessageQueue::<u32>::new(0).err(),
            Some(QueueError::InvalidCapacity)
        );
        assert_eq!(
            MessageQueue::<u32>::with_order(0, WaitOrder::Priority).err(),
            Some(QueueError::InvalidCapacity)
        );

        let mut state = QueueState::<u32>::new(3);
        assert_eq!(state.capacity(), 3);
        assert_eq!(state.free_slots(), 3);
        assert_eq!(state.available_items(), 0);
        assert_eq!(state.peek_front(), None);

        for round in 0..4u32 {
            let base = round * 10;
            state.push_back_unchecked(base + 1);
            state.push_back_unchecked(base + 2);
            assert_eq!(state.peek_front(), Some(base + 1));
            assert_eq!(state.pop_front_unchecked(), base + 1);
            state.push_back_unchecked(base + 3);
            state.push_back_unchecked(base + 4);
            assert_eq!(state.free_slots(), 0);
            assert_eq!(state.available_items(), 3);

            assert_eq!(state.pop_front_unchecked(), base + 2);
            assert_eq!(state.pop_front_unchecked(), base + 3);
            assert_eq!(state.pop_front_unchecked(), base + 4);
            assert_eq!(state.available_items(), 0);
            assert_eq!(state.free_slots(), 3);
        }
    }

    #[test]
    fn drop_releases_only_initialized_buffered_items() {
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        {
            let mut state = QueueState::new(4);
            state.push_back_unchecked(DropCounter(drops.clone()));
            state.push_back_unchecked(DropCounter(drops.clone()));
            state.push_back_unchecked(DropCounter(drops.clone()));
            let first = state.pop_front_unchecked();
            assert_eq!(drops.load(Ordering::Relaxed), 0);
            drop(first);
            assert_eq!(drops.load(Ordering::Relaxed), 1);
            state.push_back_unchecked(DropCounter(drops.clone()));
            state.push_back_unchecked(DropCounter(drops.clone()));
            assert_eq!(state.len, 4);
        }
        assert_eq!(drops.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn reserved_slots_and_items_exclude_unreserved_callers() {
        let mut state = QueueState::<u32>::new(2);
        state.push_back_unchecked(10);
        state.reserved_recvs = 1;
        state.reserved_sends = 1;

        assert_eq!(state.free_slots(), 0);
        assert_eq!(state.available_items(), 0);
        assert_eq!(state.peek_front(), None);

        state.reserved_recvs = 0;
        state.reserved_sends = 0;
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.available_items(), 1);
        assert_eq!(state.peek_front(), Some(10));
        state.push_back_unchecked(20);
        assert_eq!(state.pop_front_unchecked(), 10);
        assert_eq!(state.pop_front_unchecked(), 20);
    }
}
