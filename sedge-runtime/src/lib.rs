//! Sedge: a small fixed-worker task and timer runtime.
//!
//! The crate exposes the runtime, a public-API smoke test suite and a benchmark
//! binary. The benchmark binary in `src/bin/` is part of the task harness and is
//! overwritten by the grader with the authoritative copy before measurement.

pub mod runtime;

pub use runtime::{JoinHandle, Sedge, TimerHandle};
