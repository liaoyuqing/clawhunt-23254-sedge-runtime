//! Hidden contract tests for the Sedge task. They use only the fixed public
//! API and are copied into the candidate crate by the grader. Tests print a
//! BLOCK:<kind> marker before panicking when they observe a blocking defect.

use sedge::Sedge;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn block(kind: &str, detail: String) -> ! {
    println!("BLOCK:{kind} {detail}");
    panic!("BLOCK:{kind} {detail}");
}

#[test]
fn exactly_once_concurrent_submit() {
    let total = 40_000usize;
    let producers = 8usize;
    let runtime = Arc::new(Sedge::new(4));
    let counts: Arc<Vec<AtomicUsize>> =
        Arc::new((0..total).map(|_| AtomicUsize::new(0)).collect());
    let barrier = Arc::new(Barrier::new(producers + 1));
    let mut threads = Vec::new();
    for producer in 0..producers {
        let runtime = Arc::clone(&runtime);
        let counts = Arc::clone(&counts);
        let barrier = Arc::clone(&barrier);
        threads.push(thread::spawn(move || {
            barrier.wait();
            for index in (producer..total).step_by(producers) {
                let counts = Arc::clone(&counts);
                drop(runtime.spawn(move || {
                    counts[index].fetch_add(1, Ordering::SeqCst);
                }));
            }
        }));
    }
    barrier.wait();
    for handle in threads {
        handle.join().expect("producer thread");
    }
    let runtime = Arc::try_unwrap(runtime).ok().expect("sole runtime owner");
    runtime.shutdown();
    let mut duplicated = 0usize;
    let mut missing = 0usize;
    for count in counts.iter() {
        let value = count.load(Ordering::SeqCst);
        if value > 1 {
            duplicated += 1;
        }
        if value == 0 {
            missing += 1;
        }
    }
    if duplicated > 0 {
        block(
            "double_execution",
            format!("{duplicated} of {total} tasks ran more than once"),
        );
    }
    if missing > 0 {
        block(
            "lost_task",
            format!("{missing} of {total} accepted tasks never ran"),
        );
    }
}

#[test]
fn exactly_once_dropped_handle_still_runs() {
    let total = 20_000usize;
    let runtime = Sedge::new(4);
    let counts: Arc<Vec<AtomicUsize>> =
        Arc::new((0..total).map(|_| AtomicUsize::new(0)).collect());
    for index in 0..total {
        let counts = Arc::clone(&counts);
        drop(runtime.spawn(move || {
            counts[index].fetch_add(1, Ordering::SeqCst);
        }));
    }
    runtime.shutdown();
    let mut duplicated = 0usize;
    let mut missing = 0usize;
    for count in counts.iter() {
        let value = count.load(Ordering::SeqCst);
        if value > 1 {
            duplicated += 1;
        }
        if value == 0 {
            missing += 1;
        }
    }
    if duplicated > 0 {
        block("double_execution", format!("{duplicated} detached tasks ran twice"));
    }
    if missing > 0 {
        block("lost_task", format!("{missing} detached tasks were dropped"));
    }
}

#[test]
fn visibility_join_returns_value() {
    let runtime = Sedge::new(4);
    let handles: Vec<_> = (0..2_000u64)
        .map(|index| runtime.spawn(move || index * index + 7))
        .collect();
    for (index, handle) in handles.into_iter().enumerate() {
        let expected = (index as u64) * (index as u64) + 7;
        let observed = handle.join();
        if observed != expected {
            block(
                "visibility",
                format!("handle {index} returned {observed}, expected {expected}"),
            );
        }
    }
    runtime.shutdown();
}

#[test]
fn visibility_cross_thread_data() {
    let runtime = Sedge::new(4);
    let shared = Arc::new(Mutex::new(Vec::new()));
    let mut handles = Vec::new();
    for index in 0..500usize {
        let shared = Arc::clone(&shared);
        handles.push(runtime.spawn(move || {
            let mut guard = shared.lock().unwrap();
            guard.push((index, index * 2));
        }));
    }
    for handle in handles {
        handle.join();
    }
    let guard = shared.lock().unwrap();
    if guard.len() != 500 {
        block("visibility", format!("expected 500 writes, saw {}", guard.len()));
    }
    for index in 0..500usize {
        if !guard.contains(&(index, index * 2)) {
            block("visibility", format!("write for task {index} not visible"));
        }
    }
    drop(guard);
    runtime.shutdown();
}

#[test]
fn timer_not_early_and_all_fire() {
    let runtime = Sedge::new(4);
    let count = 300usize;
    let base = Instant::now();
    let (sender, receiver) = mpsc::channel();
    let mut handles = Vec::with_capacity(count);
    for index in 0..count {
        let deadline = base + Duration::from_millis(20 + (index as u64 * 3) % 120);
        let sender = sender.clone();
        handles.push(runtime.schedule_at(deadline, move || {
            let _ = sender.send((index, Instant::now(), deadline));
        }));
    }
    drop(sender);
    let mut seen = vec![0u32; count];
    let mut received = 0usize;
    let mut early = 0usize;
    let started = Instant::now();
    while received < count && started.elapsed() < Duration::from_secs(15) {
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok((index, at, deadline)) => {
                received += 1;
                seen[index] += 1;
                if at < deadline {
                    early += 1;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if early > 0 {
        std::mem::forget(runtime);
        block("early_timer", format!("{early} timers fired before their deadline"));
    }
    if received < count {
        let missing = count - received;
        std::mem::forget(runtime);
        block("missed_timer", format!("{missing} timers never fired"));
    }
    if seen.iter().any(|&value| value > 1) {
        std::mem::forget(runtime);
        block("double_execution", "a timer task ran more than once".to_string());
    }
    drop(handles);
    runtime.shutdown();
}

#[test]
fn timer_past_deadline_fires() {
    let runtime = Sedge::new(4);
    let (sender, receiver) = mpsc::channel();
    let _handle = runtime.schedule_at(Instant::now() - Duration::from_millis(10), move || {
        let _ = sender.send(());
    });
    if receiver.recv_timeout(Duration::from_secs(5)).is_err() {
        std::mem::forget(runtime);
        block("missed_timer", "timer scheduled in the past did not fire".to_string());
    }
    runtime.shutdown();
}

#[test]
fn cancel_before_due_prevents_run() {
    let runtime = Sedge::new(4);
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_for_task = Arc::clone(&ran);
    let handle = runtime.schedule_at(Instant::now() + Duration::from_millis(60), move || {
        ran_for_task.fetch_add(1, Ordering::SeqCst);
    });
    if !handle.cancel() {
        std::mem::forget(runtime);
        block("cancel_failed", "cancel before the deadline returned false".to_string());
    }
    if handle.cancel() {
        std::mem::forget(runtime);
        block("cancel_twice_true", "second cancel returned true".to_string());
    }
    thread::sleep(Duration::from_millis(140));
    if ran.load(Ordering::SeqCst) != 0 {
        std::mem::forget(runtime);
        block("executed_after_cancel", "cancelled timer still executed".to_string());
    }
    runtime.shutdown();
}

#[test]
fn cancel_after_start_returns_false() {
    let runtime = Sedge::new(4);
    let (sender, receiver) = mpsc::channel();
    let handle = runtime.schedule_at(Instant::now() + Duration::from_millis(10), move || {
        let _ = sender.send(());
        thread::sleep(Duration::from_millis(30));
    });
    if receiver.recv_timeout(Duration::from_secs(5)).is_err() {
        std::mem::forget(runtime);
        block("missed_timer", "timer did not start for the cancel-after-start check".to_string());
    }
    if handle.cancel() {
        std::mem::forget(runtime);
        block("cancel_after_start_true", "cancel returned true after the task started".to_string());
    }
    runtime.shutdown();
}

#[test]
fn cancel_expiry_linearization() {
    let count = 4_000usize;
    let runtime = Sedge::new(4);
    let executed: Arc<Vec<AtomicUsize>> =
        Arc::new((0..count).map(|_| AtomicUsize::new(0)).collect());
    let cancel_true: Arc<Vec<AtomicUsize>> =
        Arc::new((0..count).map(|_| AtomicUsize::new(0)).collect());
    let base = Instant::now();
    let mut handles = Vec::with_capacity(count);
    for index in 0..count {
        let deadline = base + Duration::from_millis(5 + (index as u64 % 40));
        let executed = Arc::clone(&executed);
        handles.push(runtime.schedule_at(deadline, move || {
            executed[index].fetch_add(1, Ordering::SeqCst);
        }));
    }
    let cancel_true_for_thread = Arc::clone(&cancel_true);
    let canceller = thread::spawn(move || {
        for (index, handle) in handles.into_iter().enumerate() {
            if handle.cancel() {
                cancel_true_for_thread[index].fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    canceller.join().expect("canceller thread");
    let started = Instant::now();
    loop {
        let mut resolved = 0usize;
        for index in 0..count {
            if executed[index].load(Ordering::SeqCst) + cancel_true[index].load(Ordering::SeqCst) >= 1 {
                resolved += 1;
            }
        }
        if resolved == count {
            break;
        }
        if started.elapsed() > Duration::from_secs(15) {
            std::mem::forget(runtime);
            block("missed_timer", format!("only {resolved} of {count} timers resolved"));
        }
        thread::sleep(Duration::from_millis(2));
    }
    for index in 0..count {
        let ran = executed[index].load(Ordering::SeqCst);
        let cancelled = cancel_true[index].load(Ordering::SeqCst);
        if ran > 1 {
            std::mem::forget(runtime);
            block("double_execution", format!("timer {index} ran {ran} times"));
        }
        if ran >= 1 && cancelled >= 1 {
            std::mem::forget(runtime);
            block("cancel_race", format!("timer {index} ran and cancel returned true"));
        }
        if ran == 0 && cancelled == 0 {
            std::mem::forget(runtime);
            block("missed_timer", format!("timer {index} neither ran nor cancelled"));
        }
    }
    runtime.shutdown();
}

#[test]
fn shutdown_drains_accepted_work() {
    let total = 5_000usize;
    let runtime = Arc::new(Sedge::new(4));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let started = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        let gate = Arc::clone(&gate);
        let started = Arc::clone(&started);
        drop(runtime.spawn(move || {
            started.fetch_add(1, Ordering::SeqCst);
            let mut guard = gate.0.lock().unwrap();
            while !*guard {
                guard = gate.1.wait(guard).unwrap();
            }
        }));
    }
    let wait_started = Instant::now();
    while started.load(Ordering::SeqCst) < 4 && wait_started.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(2));
    }
    let all_started = started.load(Ordering::SeqCst) == 4;
    let counter = Arc::new(AtomicUsize::new(0));
    for _ in 0..total {
        let counter = Arc::clone(&counter);
        drop(runtime.spawn(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
    }
    let stopper_runtime = Arc::clone(&runtime);
    drop(runtime);
    let stopper = thread::spawn(move || {
        let owned = Arc::try_unwrap(stopper_runtime).ok().expect("sole runtime owner");
        owned.shutdown();
    });
    thread::sleep(Duration::from_millis(100));
    {
        let mut gate_state = gate.0.lock().unwrap();
        *gate_state = true;
        gate.1.notify_all();
    }
    stopper.join().expect("shutdown thread");
    if !all_started {
        block("lost_task", "blocker tasks did not all start before shutdown".to_string());
    }
    let done = counter.load(Ordering::SeqCst);
    if done != total {
        block("lost_task", format!("shutdown returned after only {done} of {total} queued tasks ran"));
    }
}

#[test]
fn panic_isolation_and_join_propagation() {
    let runtime = Sedge::new(4);
    for _ in 0..8 {
        let handle = runtime.spawn(|| -> u32 { panic!("deliberate task panic") });
        let joined = catch_unwind(AssertUnwindSafe(|| handle.join()));
        if joined.is_ok() {
            std::mem::forget(runtime);
            block("panic_not_propagated", "join returned normally for a panicking task".to_string());
        }
    }
    let (sender, receiver) = mpsc::channel();
    for index in 0..64usize {
        let sender = sender.clone();
        drop(runtime.spawn(move || {
            let _ = sender.send(index);
        }));
    }
    drop(sender);
    let mut received = 0usize;
    let started = Instant::now();
    while received < 64 && started.elapsed() < Duration::from_secs(5) {
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(_) => received += 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if received < 64 {
        std::mem::forget(runtime);
        block(
            "internal_panic",
            format!("only {received} of 64 tasks ran after eight panicking tasks"),
        );
    }
    runtime.shutdown();
}
