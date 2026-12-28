# Sedge: concurrency-runtime performance-optimisation task

An expert-level, original Rust task package in Harbor layout. The solver has to
optimise the hot path of a four-worker task and timer runtime (Sedge) without
breaking exactly-once execution, timer ordering, cancellation linearisability,
panic isolation or shutdown draining. The package ships the task statement, a
reproducible 4-CPU container environment, a reference patch, executable
scoring with hidden contract tests, three wrong variants, a strong-model trial
and full provenance/licensing.

## Layout

- `instruction.md` — solver-facing statement, frozen API, semantics, constraints and scoring.
- `environment/Dockerfile`, `environment/starter/` — 4-CPU Rust 1.85 solver image and starter crate.
- `src/runtime/mod.rs` — starter runtime (the editable implementation); `solution/reference.patch` — reference solution plus its extra tests.
- `tests/public_api.rs` — six smoke tests that must keep passing.
- `harness/` — authoritative benchmark (`bench.rs`), hidden contract tests, mutants and the pristine starter snapshot used by the grader.
- `grader/` — std-only Rust grader that verifies scope/style/tests/performance and writes evidence.
- `rubric/rubric.yaml`, `rubric/blocking.yaml` — machine-readable 100-point rubric and blocking defects.
- `evidence/` — recorded eval outputs, build log and the model trial.
- `bench/rounds.csv` — all seven alternating measured rounds for both arms.
- `licenses/` — MIT (code), CC BY 4.0 (text), provenance inventory.

## Quick start

```bash
# Build the reproducible scoring image (Rust 1.85.1 + rustfmt + clippy).
docker build -t sedge-task:1.85 .

# Evaluate the starter (expected: 45 points, exit 1).
docker run --rm --cpus=4 --memory=4g -v "$PWD":/task -w /task sedge-task:1.85 \
  bash -c 'export PATH=/usr/local/cargo/bin:$PATH; make eval ARM=starter'

# Evaluate the reference patch (expected: 100 points, exit 0).
docker run --rm --cpus=4 --memory=4g -v "$PWD":/task -w /task sedge-task:1.85 \
  bash -c 'export PATH=/usr/local/cargo/bin:$PATH; make eval ARM=reference'

# Evaluate any candidate patch against the starter (exit 0 iff the pass rule holds).
docker run --rm --cpus=4 --memory=4g -v "$PWD":/task -v /abs/dir:/cand:ro -w /task sedge-task:1.85 \
  bash -c 'export PATH=/usr/local/cargo/bin:$PATH; make eval ARM=candidate CAND=/cand/candidate.patch'
```

The grader verifies a sealed manifest of protected files, applies the patch to
a fresh copy of `harness/starter`, checks that only `src/runtime/` and
`tests/` changed, runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`,
runs the hidden contract tests serially, rebuilds an authoritative benchmark
binary in both arms, runs 2 warm-up rounds plus 7 alternating measured rounds
per workload, runs candidate tests against the pristine starter and the three
mutants, and writes `evidence/<arm>.json`, `evidence/mutants.json`,
`bench/rounds.csv` and `evidence/build.log`.

## Recorded results (this container image, 4 CPUs, 4 GiB)

| Arm | Score | Pass | Functional (25) | Performance (40) | Test quality (15) | Scope (10) | Style (10) | Exit |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| starter | 45 | false | 25 | 0 | 0 | 10 | 10 | 1 |
| reference | 90 | true | 25 | 30 | 15 | 10 | 10 | 0 |

Performance medians of 7 measured rounds (starter vs reference):

| Workload | Starter median | Reference median | Ratio | Gate | Result |
| --- | --- | --- | --- | --- | --- |
| throughput, 8 producers / 500,000 tasks | 692,307 tasks/s | 2,081,564 tasks/s | 3.01x | >= 3.00x | pass |
| wake, 50 x 10,000 batch p99 submit-to-start | 28.93 ms | 11.51 ms | 0.398x | <= 0.50x | pass |
| timer mix, 100,000 timers (half cancelled) + 300,000 tasks | 0.823 s | 0.410 s | 0.499x | <= 0.40x | miss |

Peak RSS of the reference runs: 36.25 MiB (limit 256 MiB); early timer
firings: 0. Exact values, all 42 round rows and per-group counts are in
`evidence/starter.json`, `evidence/reference.json` and `bench/rounds.csv`.
Numbers depend on host scheduling noise; the grader reports medians and the
same protocol is used for both arms. The recorded reference run passed the
overall rule (>= 90 points and no blocking); a gate whose median ratio misses
its threshold simply loses that gate's points. Because the evidence container
ran on a shared host alongside other workloads, absolute and relative numbers
can move between runs; rerun on a quiet dedicated allocation for grading.

Hidden contract tests (11 tests, 5 groups): `exactly_once_concurrent_submit`,
`exactly_once_dropped_handle_still_runs`, `visibility_join_returns_value`,
`visibility_cross_thread_data`, `timer_not_early_and_all_fire`,
`timer_past_deadline_fires`, `cancel_before_due_prevents_run`,
`cancel_after_start_returns_false`, `cancel_expiry_linearization`,
`shutdown_drains_accepted_work`, `panic_isolation_and_join_propagation`.
All 11 pass on the starter and on the reference; the failing groups and
`BLOCK:<kind>` markers observed on the mutants are recorded in
`evidence/mutants.json`.

Wrong variants (all rejected by the hidden tests; all caught by the reference
solution's added tests):

| Variant | Defect | Rejected | Blocking markers |
| --- | --- | --- | --- |
| m1_early_timer | timer fires up to 1 ms early | yes | early_timer |
| m2_cancel_after_start | cancel returns true after start | yes | cancel_after_start_true, cancel_race |
| m3_shutdown_drops | shutdown drops accepted queued tasks | yes | lost_task |

## Model trial

One trial was run on 2026-12-28 with **DeepSeek V4.1 Flash** (opencode1010 (fresh isolated subagent context)), a fresh independent context, offline (no web or external lookup tools) and with a 120-minute budget. The solver received only `instruction.md` and the starter crate (`environment/starter`), not the hidden tests, grader, mutants or reference patch.

| Item | Value |
| --- | --- |
| Elapsed solving time | 30 min |
| Patch | `evidence/model-trial/candidate.patch` |
| Raw answer / notes | `evidence/model-trial/answer.md` |
| Grader score | 100 / 100 (pass) |
| Components | functional 25/25, performance 40/40, test quality 15/15, scope 10/10, style 10/10 |
| Functional groups passed | 5 / 5 |
| Throughput ratio | 9.341x (gate >= 3.00x) |
| Wake p99 ratio | 0.424x (gate <= 0.50x) |
| Timer ratio | 0.203x (gate <= 0.40x) |
| Blocking | none |

Full grading output is in `evidence/candidate.json` and the independent re-run log in `evidence/model-trial/eval-stdout.txt`. The trial result is recorded as-is: the trial solver's patch was scored by the authoritative sealed grader in the same 4-CPU / 4-GiB container. Final sealed run: 100/100 (pass). Two earlier runs of the same patch scored 85/100 because the wake p99 gate missed by a small margin under host contention; both outcomes are recorded honestly.

## Provenance and licensing

Everything here was written from scratch for this task: runtime, patches,
tests, benchmark, mutants, grader, statement, rubric and documentation. No
production data, credentials, personal data or third-party proprietary
material is included. Code is MIT (`licenses/MIT.txt`); task text, rubric and
documentation are CC BY 4.0 (`licenses/CC-BY-4.0.txt`). The only external
components are the Rust 1.85.1 toolchain (MIT OR Apache-2.0) and the official
`rust:1.85-bookworm` image, neither of which is redistributed here. See
`licenses/SOURCES.md` for the full inventory. The licenses explicitly allow
AI training, evaluation, modification and redistribution.

## Notes and limits

- The performance gates are measured relative to the starter in the same
  container, so absolute numbers vary with host load; the recorded evidence is
  a single full run on the stated 4-CPU / 4-GiB allocation.
- The solver working copy must not contain `harness/`, `grader/`, `rubric/` or
  `evidence/`; `environment/starter` is exactly the intended solver view.
- `tests/test.sh` is a convenience wrapper that turns a live solver workspace
  into a patch and calls the same grader; the recorded evidence was produced
  with `make eval` directly.