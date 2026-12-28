# Sedge runtime: concurrent scheduler hot-path optimisation

## Task

The crate at /app is Sedge, a small fixed-worker Rust runtime. It has the following frozen public API:

- `Sedge::new(workers: usize) -> Sedge`
- `Sedge::spawn<F, T>(&self, task: F) -> JoinHandle<T>` where `F: FnOnce() -> T + Send + 'static`, `T: Send + 'static`
- `JoinHandle<T>::join(self) -> T`
- `Sedge::schedule_at<F>(&self, deadline: Instant, task: F) -> TimerHandle` where `F: FnOnce() + Send + 'static`
- `TimerHandle::cancel(&self) -> bool`
- `Sedge::shutdown(self)`

The starter is functionally correct but slow. Every submission and every pop takes one global lock, every submission calls `notify_all`, the timer thread linearly scans the whole registry on every tick, and `cancel` has to search that registry.

Your job is to optimise the implementation so that the performance targets below are met while every semantic guarantee still holds. Type signatures, memory visibility, panic propagation and error semantics must not change; only the internal implementation may change.

## Required semantics

1. **Exactly once.** Every accepted immediate task starts exactly once. Dropping a `JoinHandle` detaches the task; the task still runs.
2. **Join.** `join` returns the task value and observes all writes made by the task. A task panic is propagated to the thread calling `join`, while the worker thread survives and keeps serving other tasks.
3. **Timers.** A timer task starts no earlier than its `deadline`. Every timer that is not cancelled before starting eventually fires. A deadline already in the past fires promptly.
4. **Cancellation linearisation.** `cancel` returns `true` only when it wins before the task starts; the task must then never run. If the task already started or finished, or the timer was already cancelled, `cancel` returns `false`. When cancellation and expiry race, exactly one of them wins. One timer task runs at most once.
5. **Shutdown.** `shutdown` consumes the runtime. Every immediate task accepted before shutdown, including tasks queued behind blocked workers and tasks dispatched by an already-fired timer, finishes before `shutdown` returns. Timers that have not fired are dropped without running. All runtime threads are joined.
6. **Workers.** `Sedge::new(n)` runs `n` worker threads (with at least one worker for `n = 0`) and one timer thread.

## Constraints

- Rust 1.85, standard library only. Do not change `Cargo.toml` or `Cargo.lock`.
- Only modify files under `src/runtime/` and `tests/`. You may add files in those two directories. Do not modify `src/lib.rs`, `src/bin/`, the Makefile, the grader, or any harness material.
- Do not bypass the public API, change the benchmark or fabricate timing. The grader rebuilds the benchmark binary from its own authoritative copy and measures the starter and your candidate in the same container.
- Add public-API tests under `tests/` that pass on the unmodified starter and that each catch the three wrong variants used by the test-quality score:
  (a) a timer that fires up to 1 ms before its deadline;
  (b) a `cancel` that returns `true` after the task has already started or finished;
  (c) a `shutdown` that drops accepted queued tasks instead of draining them.

## Environment

Rust 1.85.1, 4 CPUs, 4 GiB RAM, no network. Useful commands: `cargo test --release`, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`. The hidden contract tests and the scoring harness are not part of your working copy; they are provided by the evaluator.

## Scoring (100 points)

- **25 points, hidden contract tests**, five groups of 5: exactly-once, visibility, timer timing, cancellation linearisation, shutdown and panic isolation.
- **40 points, performance**, measured against the starter in the same 4-CPU container after 2 warm-up rounds, using 7 alternating measured rounds and the median:
  - 15 points: 8 producers submit 500,000 short tasks; throughput must be at least 3.00x the starter.
  - 15 points: 50 synchronised batches of 10,000 tasks; the p99 submit-to-start latency must be at most 0.50x the starter.
  - 10 points: 100,000 pending timers with half cancelled plus 300,000 immediate tasks; completion time must be at most 0.40x the starter.
  - For all three workloads the peak resident set size must stay at or below 256 MiB, and no timer may fire early.
- **15 points, test quality**: your added tests pass on the starter and catch each of the three wrong variants (5 points each).
- **10 points, scope**: only `src/runtime/` and `tests/` changed.
- **10 points, style**: `cargo fmt --check` (5) and `cargo clippy --all-targets -- -D warnings` (5).

A submission passes with at least 90 points and no blocking defect. Blocking defects are: an internal runtime panic, a task or timer running twice, a task running after a winning cancel, a due timer never firing, an accepted task being lost, tampering with the grader or benchmark, fabricated timing, or bypassing the public API.

## Deliverable

Leave your changes in the working tree (a patch against the starter is fine) and state briefly what you changed and which numbers you measured.
