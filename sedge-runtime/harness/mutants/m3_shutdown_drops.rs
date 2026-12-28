//! Starter implementation of the Sedge runtime.
//!
//! It is functionally correct and deliberately unoptimised: every submission
//! and every pop takes one global lock, every submission broadcasts on one
//! condition variable, the timer thread scans the whole registry on every
//! tick, and cancellation has to search the registry vector.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle as ThreadHandle};
use std::time::{Duration, Instant};

const PENDING: u8 = 0;
const FIRED: u8 = 1;
const CANCELLED: u8 = 2;
const TICK: Duration = Duration::from_millis(1);

type Task = Box<dyn FnOnce() + Send + 'static>;

struct Shared {
    queue: Mutex<VecDeque<Task>>,
    ready: Condvar,
    stopping: AtomicBool,
    outstanding: AtomicUsize,
    timers: Mutex<TimerRegistry>,
    timer_wake: Condvar,
}

struct TimerRegistry {
    entries: Vec<Arc<TimerEntry>>,
    stopping: bool,
}

struct TimerEntry {
    state: AtomicU8,
    deadline: Instant,
    task: Mutex<Option<Task>>,
}

impl Shared {
    fn finish_one(&self) {
        if self.outstanding.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _guard = self.queue.lock().unwrap();
            self.ready.notify_all();
        }
    }
}

struct JoinState<T> {
    slot: Mutex<Option<thread::Result<T>>>,
    ready: Condvar,
}

impl<T> JoinState<T> {
    fn complete(&self, result: thread::Result<T>) {
        let mut slot = self.slot.lock().unwrap();
        *slot = Some(result);
        self.ready.notify_all();
    }
}

/// A handle returned by Sedge::spawn. Dropping the handle detaches the task.
pub struct JoinHandle<T> {
    state: Arc<JoinState<T>>,
}

impl<T> JoinHandle<T> {
    /// Waits for the task and returns its value, propagating a task panic to
    /// the caller exactly like a standard thread join.
    pub fn join(self) -> T {
        let mut slot = self.state.slot.lock().unwrap();
        loop {
            if let Some(result) = slot.take() {
                return match result {
                    Ok(value) => value,
                    Err(payload) => std::panic::resume_unwind(payload),
                };
            }
            slot = self.state.ready.wait(slot).unwrap();
        }
    }
}

/// A handle returned by Sedge::schedule_at.
pub struct TimerHandle {
    entry: Arc<TimerEntry>,
    shared: Arc<Shared>,
}

impl TimerHandle {
    /// Cancels the timer if its task has not started yet. Returns true only
    /// for the single successful cancellation; a timer that already fired, is
    /// running, or was already cancelled returns false.
    pub fn cancel(&self) -> bool {
        if self
            .entry
            .state
            .compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let mut registry = self.shared.timers.lock().unwrap();
        if let Some(pos) = registry
            .entries
            .iter()
            .position(|candidate| Arc::ptr_eq(candidate, &self.entry))
        {
            registry.entries.swap_remove(pos);
        }
        true
    }
}

/// A fixed-size multi-worker runtime with immediate and delayed tasks.
pub struct Sedge {
    shared: Arc<Shared>,
    workers: Vec<ThreadHandle<()>>,
    timer: Option<ThreadHandle<()>>,
    stopped: bool,
}

impl Sedge {
    /// Creates a runtime with the requested number of worker threads (at
    /// least one) and one timer thread.
    pub fn new(workers: usize) -> Self {
        let count = workers.max(1);
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            stopping: AtomicBool::new(false),
            outstanding: AtomicUsize::new(0),
            timers: Mutex::new(TimerRegistry {
                entries: Vec::new(),
                stopping: false,
            }),
            timer_wake: Condvar::new(),
        });
        let mut threads = Vec::with_capacity(count);
        for index in 0..count {
            let worker_shared = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name(format!("sedge-worker-{index}"))
                .spawn(move || worker_loop(worker_shared))
                .expect("failed to spawn a Sedge worker");
            threads.push(handle);
        }
        let timer_shared = Arc::clone(&shared);
        let timer = thread::Builder::new()
            .name("sedge-timer".to_string())
            .spawn(move || timer_loop(timer_shared))
            .expect("failed to spawn the Sedge timer thread");
        Sedge {
            shared,
            workers: threads,
            timer: Some(timer),
            stopped: false,
        }
    }

    /// Submits an immediate task. Dropping the returned handle detaches the
    /// task; it still runs. The task starts at most once and, once accepted,
    /// runs even if shutdown is called before it starts.
    pub fn spawn<F, T>(&self, task: F) -> JoinHandle<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let state = Arc::new(JoinState {
            slot: Mutex::new(None),
            ready: Condvar::new(),
        });
        let state_for_task = Arc::clone(&state);
        let shared = Arc::clone(&self.shared);
        self.shared.outstanding.fetch_add(1, Ordering::SeqCst);
        let wrapped: Task = Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(task));
            state_for_task.complete(result);
            shared.finish_one();
        });
        let mut queue = self.shared.queue.lock().unwrap();
        queue.push_back(wrapped);
        self.shared.ready.notify_all();
        JoinHandle { state }
    }

    /// Schedules a task to start no earlier than the deadline. If the runtime
    /// is shut down before the timer fires, the pending timer is dropped
    /// without running its task.
    pub fn schedule_at<F>(&self, deadline: Instant, task: F) -> TimerHandle
    where
        F: FnOnce() + Send + 'static,
    {
        let entry = Arc::new(TimerEntry {
            state: AtomicU8::new(PENDING),
            deadline,
            task: Mutex::new(Some(Box::new(task))),
        });
        let mut registry = self.shared.timers.lock().unwrap();
        registry.entries.push(Arc::clone(&entry));
        drop(registry);
        self.shared.timer_wake.notify_all();
        TimerHandle {
            entry,
            shared: Arc::clone(&self.shared),
        }
    }

    /// Stops accepting work, drops timers that have not fired, waits until
    /// every accepted immediate task (including already-fired timer tasks) has
    /// finished, and joins all runtime threads.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.shared.stopping.store(true, Ordering::SeqCst);
        {
            // Wrong implementation: accepted queued tasks are dropped instead
            // of being drained before shutdown returns.
            let mut queue = self.shared.queue.lock().unwrap();
            let dropped = queue.len();
            queue.clear();
            self.shared.outstanding.fetch_sub(dropped, Ordering::SeqCst);
        }
        {
            let mut registry = self.shared.timers.lock().unwrap();
            registry.stopping = true;
        }
        self.shared.timer_wake.notify_all();
        self.shared.ready.notify_all();
        if let Some(timer) = self.timer.take() {
            let _ = timer.join();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for Sedge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let task = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if let Some(task) = queue.pop_front() {
                    break Some(task);
                }
                if shared.stopping.load(Ordering::SeqCst)
                    && shared.outstanding.load(Ordering::SeqCst) == 0
                {
                    break None;
                }
                queue = shared.ready.wait(queue).unwrap();
            }
        };
        match task {
            Some(task) => task(),
            None => return,
        }
    }
}

fn timer_loop(shared: Arc<Shared>) {
    loop {
        let fired = {
            let mut registry = shared.timers.lock().unwrap();
            if registry.stopping {
                return;
            }
            let now = Instant::now();
            let mut fired = Vec::new();
            let mut index = 0;
            while index < registry.entries.len() {
                if now >= registry.entries[index].deadline {
                    let entry = registry.entries.swap_remove(index);
                    if entry
                        .state
                        .compare_exchange(PENDING, FIRED, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        fired.push(entry);
                    }
                } else {
                    index += 1;
                }
            }
            fired
        };
        for entry in fired {
            let task = entry.task.lock().unwrap().take();
            if let Some(task) = task {
                let shared_timer = Arc::clone(&shared);
                shared.outstanding.fetch_add(1, Ordering::SeqCst);
                let wrapped: Task = Box::new(move || {
                    let _ = catch_unwind(AssertUnwindSafe(task));
                    shared_timer.finish_one();
                });
                let mut queue = shared.queue.lock().unwrap();
                queue.push_back(wrapped);
                shared.ready.notify_all();
            }
        }
        let registry = shared.timers.lock().unwrap();
        if registry.stopping {
            return;
        }
        let next = registry.entries.iter().map(|entry| entry.deadline).min();
        match next {
            Some(deadline) => {
                let now = Instant::now();
                if deadline <= now {
                    continue;
                }
                let wait = deadline.saturating_duration_since(now).min(TICK);
                drop(shared.timer_wake.wait_timeout(registry, wait).unwrap());
            }
            None => {
                drop(shared.timer_wake.wait(registry).unwrap());
            }
        }
    }
}