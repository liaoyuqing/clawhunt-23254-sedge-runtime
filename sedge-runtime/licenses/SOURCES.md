# Sources, provenance and licensing

All task material in this repository was written from scratch for the Sedge
performance-optimisation task. No customer, production, personal or
third-party proprietary data is included.

## Original material (authored for this task)

| Material | Location | License |
| --- | --- | --- |
| Starter runtime implementation | `src/runtime/mod.rs`, `harness/starter/` | MIT |
| Reference implementation and patch | `solution/reference.patch`, `harness/starter/` after patching | MIT |
| Public API tests and reference tests | `tests/public_api.rs`, `tests/contract_extra.rs` | MIT |
| Hidden contract tests | `harness/hidden_tests/hidden_contracts.rs` | MIT |
| Three defective variants | `harness/mutants/` | MIT |
| Benchmark harness | `harness/bench.rs`, `src/bin/sedge-bench.rs` | MIT |
| Grader | `grader/` | MIT |
| Task statement, rubric, blocking criteria, README | `instruction.md`, `rubric/`, `README.md` | CC BY 4.0 |

The MIT license text is in `licenses/MIT.txt`. The CC BY 4.0 legal code is in
`licenses/CC-BY-4.0.txt` (or, if that file is a summary, the canonical legal
code at https://creativecommons.org/licenses/by/4.0/legalcode applies).

## Permissions granted to the client

The author grants permission to use, reproduce, modify, adapt, redistribute
and sublicense the material for AI model training, evaluation, benchmarking
and further modification, including commercial use, under the licenses above.
Attribution for CC BY 4.0 material: "Sedge runtime performance-optimisation
task, IronForge, 2026".

## Tooling (not bundled)

- Rust 1.85.1 toolchain, licensed MIT OR Apache-2.0.
- Docker image `rust:1.85-bookworm` (official Rust image on Debian bookworm).
- `cargo fmt` (rustfmt) and `cargo clippy`, distributed with the Rust toolchain.

No paid assets, stock data, customer code or network services are required.
The task builds and runs offline; only the standard library is used.
