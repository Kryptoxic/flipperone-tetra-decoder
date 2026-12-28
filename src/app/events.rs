//! The way from the threads to whoever watches.
//!
//! What a slow watcher may miss is overwritten: only the newest spectrum counts. Everything else is
//! kept. When too much is waiting, the sender waits too, and so the receiver loses samples in the end, which
//! is counted and shown. No event disappears silently, and memory stays bounded.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What can be sent.
pub trait Notice {
    /// Notices with the same number replace each other. `None` for those that must not be lost.
    fn replaces(&self) -> Option<u8>;
}

#[derive(Debug)]
struct State<T> {
    queue: VecDeque<T>,
    /// How many in the queue must not be lost.
    kept: usize,
    capacity: usize,
    /// The sender is gone.
    ended: bool,
    /// Nobody will read any more, or nobody should wait any more.
    released: bool,
}

#[derive(Debug)]
struct Shared<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn release(&self) {
        self.lock().released = true;
        self.changed.notify_all();
    }
}

/// What came of waiting for an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next<T> {
    /// This.
    Event(T),
    /// Nothing in that time.
    Nothing,
    /// Nothing, and nothing will ever come.
    Over,
}

/// The end that sends. When it is dropped, the watcher sees the end.
#[derive(Debug)]
pub struct Sender<T>(Arc<Shared<T>>);

/// The end that watches.
#[derive(Debug)]
pub struct Events<T>(Arc<Shared<T>>);

/// Lets a waiting sender go on.
#[derive(Debug)]
pub struct Release<T>(Arc<Shared<T>>);

/// Makes both ends. At most `capacity` events that must not be lost are waiting at a time.
#[must_use]
pub fn channel<T: Notice>(capacity: usize) -> (Sender<T>, Events<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            queue: VecDeque::new(),
            kept: 0,
            capacity: capacity.max(1),
            ended: false,
            released: false,
        }),
        changed: Condvar::new(),
    });
    (Sender(Arc::clone(&shared)), Events(shared))
}

impl<T: Notice> Sender<T> {
    /// Sends. Waits while too much is waiting, unless it was released or nobody watches: then the
    /// event is dropped.
    pub fn send(&self, event: T) {
        let mut state = self.0.lock();
        match event.replaces() {
            Some(kind) => state.queue.retain(|old| old.replaces() != Some(kind)),
            None => {
                while state.kept >= state.capacity && !state.released {
                    state = self
                        .0
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                if state.kept >= state.capacity {
                    return;
                }
                state.kept += 1;
            }
        }
        state.queue.push_back(event);
        drop(state);
        self.0.changed.notify_all();
    }

    /// Something that lets this sender go on when it waits.
    #[must_use]
    pub fn release(&self) -> Release<T> {
        Release(Arc::clone(&self.0))
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.0.lock().ended = true;
        self.0.changed.notify_all();
    }
}

impl<T> Release<T> {
    /// From now on the sender never waits.
    pub fn release(&self) {
        self.0.release();
    }
}

impl<T: Notice> Events<T> {
    /// Waits for the next event. `None` when nothing will ever come.
    #[must_use]
    pub fn recv(&self) -> Option<T> {
        match self.wait_until(None) {
            Next::Event(event) => Some(event),
            Next::Nothing | Next::Over => None,
        }
    }

    /// Waits for the next event, but not for longer than `limit`.
    #[must_use]
    pub fn recv_timeout(&self, limit: Duration) -> Next<T> {
        self.wait_until(Some(Instant::now() + limit))
    }

    /// The next event if there is one now.
    #[must_use]
    pub fn try_recv(&self) -> Next<T> {
        self.recv_timeout(Duration::ZERO)
    }

    fn wait_until(&self, limit: Option<Instant>) -> Next<T> {
        let mut state = self.0.lock();
        loop {
            if let Some(event) = state.queue.pop_front() {
                if event.replaces().is_none() {
                    state.kept -= 1;
                    drop(state);
                    self.0.changed.notify_all();
                }
                return Next::Event(event);
            }
            if state.ended {
                return Next::Over;
            }
            state = match limit {
                None => self
                    .0
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(limit) => {
                    let left = limit.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Next::Nothing;
                    }
                    let waited = self.0.changed.wait_timeout(state, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }
}

impl<T> Drop for Events<T> {
    fn drop(&mut self) {
        self.0.release();
    }
}
