# ClawHunt 23254 — Sedge concurrent-runtime performance-optimisation task

The complete Harbor-style task package lives in [`sedge-runtime/`](sedge-runtime/README.md).

- Task statement, frozen public API, semantics and scoring gates: `sedge-runtime/instruction.md`
- Starter crate / solver image: `sedge-runtime/environment/` and `sedge-runtime/src/`
- Reference solution (patch + extra tests): `sedge-runtime/solution/reference.patch`, `sedge-runtime/tests/contract_extra.rs` after patching
- Executable grader and 100-point rubric: `sedge-runtime/grader/`, `sedge-runtime/rubric/`
- Evidence: `sedge-runtime/evidence/` (starter/reference/candidate JSON, mutants, model trial, build log), `sedge-runtime/bench/rounds.csv`

Quick check (Docker, 4 CPUs / 4 GiB):

```bash
cd sedge-runtime
docker build -t sedge-task:1.85 .
docker run --rm --cpus=4 --memory=4g -v "$PWD":/task -w /task sedge-task:1.85 bash -c 'export PATH=/usr/local/cargo/bin:$PATH; make eval ARM=reference'
```

Code is MIT; task text, rubric and documentation are CC BY 4.0. See `sedge-runtime/licenses/SOURCES.md`.
