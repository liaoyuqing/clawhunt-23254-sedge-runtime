//! Authoritative benchmark harness for the Sedge task. The grader overwrites
//! this file with its own copy before measuring, so editing it in a solution
//! does not affect scoring.
//!
//! Usage: sedge-bench <throughput|wake|timer> [--out PATH]

use sedge::Sedge;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PRODUCERS: usize = 8;
const THROUGHPUT_TASKS: usize = 500_000;
const WAKE_BATCHES: usize = 50;
const WAKE_BATCH: usize = 10_000;
const TIMER_COUNT: usize = 100_000;
const TIMER_IMMEDIATE: usize = 300_000;

fn rss_mib() -> f64 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                if let Some(kb) = rest.split_whitespace().next() {
                    if let Ok(kb) = kb.parse::<f64>() {
                        return kb / 1024.0;
                    }
                }
            }
        }
    }
    0.0
}

fn run_throughput() -> Result<String, String> {
    let counter = Arc::new(AtomicU64::new(0));
    let runtime = Arc::new(Sedge::new(4));
    let barrier = Arc::new(Barrier::new(PRODUCERS + 1));
    let mut producers = Vec::new();
    for _ in 0..PRODUCERS {
        let runtime = Arc::clone(&runtime);
        let counter = Arc::clone(&counter);
        let barrier = Arc::clone(&barrier);
        producers.push(thread::spawn(move || {
            barrier.wait();
            let per = THROUGHPUT_TASKS / PRODUCERS;
            for _ in 0..per {
                let counter = Arc::clone(&counter);
                drop(runtime.spawn(move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                }));
            }
        }));
    }
    barrier.wait();
    let started = Instant::now();
    for producer in producers {
        producer
            .join()
            .map_err(|_| "producer panicked".to_string())?;
    }
    let runtime = Arc::try_unwrap(runtime).map_err(|_| "runtime still shared".to_string())?;
    runtime.shutdown();
    let seconds = started.elapsed().as_secs_f64();
    let done = counter.load(Ordering::SeqCst);
    if done != THROUGHPUT_TASKS as u64 {
        return Err(format!(
            "expected {THROUGHPUT_TASKS} tasks, observed {done}"
        ));
    }
    Ok(format!(
        "{{\"workload\":\"throughput\",\"tasks\":{THROUGHPUT_TASKS},\"seconds\":{seconds:.9},\"tasks_per_sec\":{:.3},\"rss_mib\":{:.3},\"ok\":true}}",
        THROUGHPUT_TASKS as f64 / seconds,
        rss_mib()
    ))
}

fn run_wake() -> Result<String, String> {
    let total = WAKE_BATCHES * WAKE_BATCH;
    let latencies: Arc<Vec<AtomicU64>> = Arc::new((0..total).map(|_| AtomicU64::new(0)).collect());
    let done = Arc::new(AtomicU64::new(0));
    let gate = Arc::new((Mutex::new(()), Condvar::new()));
    let runtime = Arc::new(Sedge::new(4));
    let start_barrier = Arc::new(Barrier::new(PRODUCERS + 1));
    let batch_barrier = Arc::new(Barrier::new(PRODUCERS));
    let mut producers = Vec::new();
    for producer in 0..PRODUCERS {
        let runtime = Arc::clone(&runtime);
        let latencies = Arc::clone(&latencies);
        let done = Arc::clone(&done);
        let gate = Arc::clone(&gate);
        let start_barrier = Arc::clone(&start_barrier);
        let batch_barrier = Arc::clone(&batch_barrier);
        producers.push(thread::spawn(move || {
            start_barrier.wait();
            let per = WAKE_BATCH / PRODUCERS;
            for batch in 0..WAKE_BATCHES {
                batch_barrier.wait();
                let t0 = Instant::now();
                let target = ((batch + 1) * WAKE_BATCH) as u64;
                for offset in 0..per {
                    let id = batch * WAKE_BATCH + producer * per + offset;
                    let latencies = Arc::clone(&latencies);
                    let done = Arc::clone(&done);
                    let gate = Arc::clone(&gate);
                    drop(runtime.spawn(move || {
                        let elapsed = t0.elapsed().as_nanos() as u64;
                        latencies[id].store(elapsed, Ordering::Relaxed);
                        if done.fetch_add(1, Ordering::SeqCst) + 1 == target {
                            let _guard = gate.0.lock().unwrap();
                            gate.1.notify_all();
                        }
                    }));
                }
                let mut guard = gate.0.lock().unwrap();
                while done.load(Ordering::SeqCst) < target {
                    guard = gate.1.wait(guard).unwrap();
                }
            }
        }));
    }
    start_barrier.wait();
    let started = Instant::now();
    for producer in producers {
        producer
            .join()
            .map_err(|_| "producer panicked".to_string())?;
    }
    let runtime = Arc::try_unwrap(runtime).map_err(|_| "runtime still shared".to_string())?;
    runtime.shutdown();
    let seconds = started.elapsed().as_secs_f64();
    let mut samples: Vec<u64> = latencies
        .iter()
        .map(|cell| cell.load(Ordering::Relaxed))
        .collect();
    samples.sort_unstable();
    let p50 = samples[samples.len() / 2];
    let p99 = samples[(samples.len() * 99 / 100).min(samples.len() - 1)];
    let max = *samples.last().unwrap();
    Ok(format!(
        "{{\"workload\":\"wake\",\"batches\":{WAKE_BATCHES},\"batch_size\":{WAKE_BATCH},\"samples\":{total},\"seconds\":{seconds:.9},\"p50_ns\":{p50},\"p99_ns\":{p99},\"max_ns\":{max},\"rss_mib\":{:.3},\"ok\":true}}",
        rss_mib()
    ))
}

fn run_timer() -> Result<String, String> {
    let runtime = Arc::new(Sedge::new(4));
    let fired = Arc::new(AtomicU64::new(0));
    let early = Arc::new(AtomicU64::new(0));
    let immediate_done = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let base = Instant::now();
    let mut handles = Vec::with_capacity(TIMER_COUNT);
    for index in 0..TIMER_COUNT {
        let offset_ms = 80 + ((index * 7919) % 80) as u64;
        let deadline = base + Duration::from_millis(offset_ms);
        let fired = Arc::clone(&fired);
        let early = Arc::clone(&early);
        handles.push(runtime.schedule_at(deadline, move || {
            if Instant::now() < deadline {
                early.fetch_add(1, Ordering::SeqCst);
            }
            fired.fetch_add(1, Ordering::SeqCst);
        }));
    }
    let cancelled = Arc::new(AtomicU64::new(0));
    for (index, handle) in handles.iter().enumerate() {
        if index % 2 == 0 && handle.cancel() {
            cancelled.fetch_add(1, Ordering::SeqCst);
        }
    }
    drop(handles);
    let barrier = Arc::new(Barrier::new(PRODUCERS + 1));
    let mut producers = Vec::new();
    for _ in 0..PRODUCERS {
        let runtime = Arc::clone(&runtime);
        let immediate_done = Arc::clone(&immediate_done);
        let barrier = Arc::clone(&barrier);
        producers.push(thread::spawn(move || {
            barrier.wait();
            let per = TIMER_IMMEDIATE / PRODUCERS;
            for _ in 0..per {
                let immediate_done = Arc::clone(&immediate_done);
                drop(runtime.spawn(move || {
                    immediate_done.fetch_add(1, Ordering::Relaxed);
                }));
            }
        }));
    }
    barrier.wait();
    let wait_started = Instant::now();
    loop {
        let resolved = fired.load(Ordering::SeqCst) + cancelled.load(Ordering::SeqCst);
        let immediate = immediate_done.load(Ordering::SeqCst);
        if resolved == TIMER_COUNT as u64 && immediate == TIMER_IMMEDIATE as u64 {
            break;
        }
        if resolved > TIMER_COUNT as u64 {
            return Err(format!("timers resolved more than once: {resolved}"));
        }
        if wait_started.elapsed() > Duration::from_secs(60) {
            return Err(format!(
                "timeout: fired={} cancelled={} immediate={}",
                fired.load(Ordering::SeqCst),
                cancelled.load(Ordering::SeqCst),
                immediate
            ));
        }
        thread::sleep(Duration::from_millis(1));
    }
    for producer in producers {
        producer
            .join()
            .map_err(|_| "producer panicked".to_string())?;
    }
    let runtime = Arc::try_unwrap(runtime).map_err(|_| "runtime still shared".to_string())?;
    runtime.shutdown();
    let seconds = started.elapsed().as_secs_f64();
    if fired.load(Ordering::SeqCst) + cancelled.load(Ordering::SeqCst) != TIMER_COUNT as u64 {
        return Err("timer resolution count changed after completion".to_string());
    }
    Ok(format!(
        "{{\"workload\":\"timer\",\"timers\":{TIMER_COUNT},\"cancelled\":{},\"immediate\":{TIMER_IMMEDIATE},\"seconds\":{seconds:.9},\"early\":{},\"rss_mib\":{:.3},\"ok\":true}}",
        cancelled.load(Ordering::SeqCst),
        early.load(Ordering::SeqCst),
        rss_mib()
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let workload = args.get(1).map(String::as_str).unwrap_or("");
    let result = match workload {
        "throughput" => run_throughput(),
        "wake" => run_wake(),
        "timer" => run_timer(),
        other => Err(format!("unknown workload: {other}")),
    };
    match result {
        Ok(json) => {
            println!("{json}");
        }
        Err(error) => {
            eprintln!("BENCH_ERROR {error}");
            println!(
                "{{\"workload\":\"{workload}\",\"ok\":false,\"error\":\"{}\"}}",
                error.replace('"', "'")
            );
            std::process::exit(3);
        }
    }
}
