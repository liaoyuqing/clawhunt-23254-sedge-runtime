//! Public-API smoke tests shipped with the starter. They must keep passing on
//! any correct implementation.

use sedge::Sedge;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn spawn_and_join_returns_values() {
    let runtime = Sedge::new(4);
    let handles: Vec<_> = (0..100u64).map(|i| runtime.spawn(move || i * 2)).collect();
    let mut sum = 0u64;
    for handle in handles {
        sum += handle.join();
    }
    assert_eq!(sum, (0..100u64).map(|i| i * 2).sum::<u64>());
    runtime.shutdown();
}

#[test]
fn detached_tasks_still_run_before_shutdown_returns() {
    let runtime = Sedge::new(4);
    let counter = Arc::new(AtomicUsize::new(0));
    for _ in 0..2_000 {
        let counter = Arc::clone(&counter);
        drop(runtime.spawn(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
    }
    runtime.shutdown();
    assert_eq!(counter.load(Ordering::SeqCst), 2_000);
}

#[test]
fn task_panic_propagates_on_join_and_runtime_survives() {
    let runtime = Sedge::new(4);
    let panicking = runtime.spawn(|| -> u32 {
        panic!("planned task panic");
    });
    let joined = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| panicking.join()));
    assert!(joined.is_err(), "join must propagate the task panic");
    let value = runtime.spawn(|| 7u32).join();
    assert_eq!(value, 7);
    runtime.shutdown();
}

#[test]
fn timer_fires_no_earlier_than_deadline() {
    let runtime = Sedge::new(4);
    let deadline = Instant::now() + Duration::from_millis(60);
    let started = Arc::new(Mutex::new(None));
    let started_for_task = Arc::clone(&started);
    let handle = runtime.schedule_at(deadline, move || {
        *started_for_task.lock().unwrap() = Some(Instant::now());
    });
    let started_wait = Arc::clone(&started);
    let joined = std::thread::spawn(move || {
        for _ in 0..400 {
            if started_wait.lock().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    })
    .join()
    .unwrap();
    assert!(joined, "timer did not fire");
    assert!(!handle.cancel(), "a fired timer cannot be cancelled");
    let fired_at = started.lock().unwrap().expect("fired timestamp");
    assert!(fired_at >= deadline, "timer fired before its deadline");
    runtime.shutdown();
}

#[test]
fn cancel_before_deadline_prevents_execution() {
    let runtime = Sedge::new(4);
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_for_task = Arc::clone(&ran);
    let handle = runtime.schedule_at(Instant::now() + Duration::from_millis(80), move || {
        ran_for_task.fetch_add(1, Ordering::SeqCst);
    });
    assert!(handle.cancel(), "first cancel before the deadline must win");
    assert!(!handle.cancel(), "second cancel must return false");
    std::thread::sleep(Duration::from_millis(140));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    runtime.shutdown();
}

#[test]
fn timer_in_the_past_fires_promptly() {
    let runtime = Sedge::new(4);
    let flag = Arc::new(AtomicUsize::new(0));
    let flag_for_task = Arc::clone(&flag);
    let _handle = runtime.schedule_at(Instant::now() - Duration::from_millis(5), move || {
        flag_for_task.store(1, Ordering::SeqCst);
    });
    for _ in 0..200 {
        if flag.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        flag.load(Ordering::SeqCst),
        1,
        "past-deadline timer did not fire"
    );
    runtime.shutdown();
}
