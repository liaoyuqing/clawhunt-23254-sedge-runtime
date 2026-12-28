# Sedge runtime 并发调度热路径优化 — 试做答案

- 模型：DeepSeek V4.1 Flash（opencode1010 provider）
- 起止时间：2026-12-28 22:51 — 2026-12-28 23:21（Asia/Shanghai）
- 工作区：`trial/starter`（题面 `trial/instruction.md`，离线、仅访问 `trial/`）
- 补丁：`trial/candidate.patch`（UTF-8、LF，`git apply --check --reverse` 通过）

## 思路与修改

仅修改了 `src/runtime/mod.rs`，新增 `tests/semantics.rs`；未改动 `Cargo.toml`、`Cargo.lock`、`src/lib.rs`、`src/bin/`。

1. **分片即时队列**：16 个 64 字节对齐的 shard，每个 producer 线程用 thread-local hint 固定到自己的 shard，避免 8 个 producer 争同一把全局锁。
2. **worker 批量取任务**：队列积压超过 `BATCH=64` 时一次取 64 个，减少 worker 的加锁次数；积压很短时一次只取 1 个，避免阻塞任务被单个 worker 囤在本地批次里（否则多 worker 阻塞场景会死锁）。
3. **消除每次提交的 `notify_all`**：加锁入队后仅用 `fence(SeqCst)` + 读 `sleepers` 判断是否有 worker 睡眠，只有确有睡眠者才加 park 锁并唤醒；worker 睡眠前在 park 锁内递增 `sleepers` 并重新扫描队列，无丢失唤醒。
4. **移除热路径全局原子计数**：原实现的 `outstanding` 每次 spawn/完成都做全局 `fetch_add/fetch_sub`，是全核缓存行竞争热点。改为 shutdown 时先 join timer 线程（此后不再有新任务入队），再由各 worker 通过阻塞式扫描所有 shard 确认彻底为空后退出；任务不会丢失。
5. **定时器最小堆 + 无锁取消**：`BinaryHeap` 按 deadline 排序；`TimerHandle::cancel` 只对 `state: AtomicU8` 做一次 `PENDING -> CANCELLED` CAS，O(1) 且不碰堆；被取消的条目由 timer 线程在到期时惰性跳过。`schedule_at` 仅在堆为空或新 deadline 更早时才唤醒 timer 线程。
6. **Join 路径轻量化**：任务包装闭包用 `Arc::strong_count > 1` 判断是否仍有 `JoinHandle`；已 detach 时完全跳过结果写入与锁。`JoinState` 的结果槽用 `UnsafeCell`，完成方只做一次 `done` 发布（等待者存在时才加锁/通知），`join` 通过 Condvar 等待。panic 仍由 `catch_unwind` 捕获并在 `join` 中 `resume_unwind`；timer 任务在 `schedule_at` 时即包装 `catch_unwind`。
7. **避免重复装箱**：timer 任务在创建时包装 panic 捕获，到期后直接入队，不再二次 `Box::new`。

## 测试结果

在 `sedge-rust:1.85` 容器中执行（`CARGO_TARGET_DIR` 指向工作区外的 target 目录）：

- `cargo test --release`：**16 passed, 0 failed**（starter 原有 `tests/public_api.rs` 6 个 + 新增 `tests/semantics.rs` 10 个）。
- `cargo fmt --check`：通过。
- `cargo clippy --all-targets -- -D warnings`：通过，无 warning。
- 新增测试包含三个针对错误变体的用例：
  - `timer_never_starts_before_deadline`（48 个不同 deadline 的定时器，断言开始时间均不早于 deadline；检测提前 ≤1ms 触发）
  - `cancel_after_timer_started_or_finished_returns_false`（分别在任务运行中、已完成时调用 cancel 均须返回 false）
  - `shutdown_drains_tasks_queued_behind_blocked_workers`（2 个 worker 被门闸阻塞，排队 20,000 个任务，shutdown 期间释放门闸，断言全部 20,000 个任务执行；检测 shutdown 丢弃排队任务）
  - 另有取消/到期竞态、未到期 timer 被 shutdown 丢弃、detach 任务 exactly-once、join 可见性、panic 传播、0 worker、重复 cancel 等用例。

## 基准（基线 / 候选同一容器：`--cpus=4 --memory=4g`，各 3 次，取中位数）

基线二进制与候选二进制均用 `cargo build --release --bin sedge-bench` 构建，每个 workload 在独立容器内连跑 3 次。

### throughput（8 producers × 500,000 tasks）

| 运行 | 基线 seconds | 候选 seconds |
|---|---:|---:|
| 1 | 0.893152685 | 0.077688272 |
| 2 | 0.851532259 | 0.154295793 |
| 3 | 0.833543810 | 0.109964896 |
| **中位数** | **0.851532259**（587,176.815 tasks/s） | **0.109964896**（4,546,905.587 tasks/s） |

- 相对基线：候选耗时 **0.129x**，吞吐 **7.74x**（目标 ≥3.00x，达标）。
- 候选 RSS：26.684 / 19.887 / 24.672 MiB（≤256 MiB）。

### wake（50 批 × 10,000 tasks，submit-to-start p99）

| 运行 | 基线 p99 (ns) | 候选 p99 (ns) |
|---|---:|---:|
| 1 | 39,840,320 | 2,499,303 |
| 2 | 42,716,789 | 2,719,484 |
| 3 | 44,004,704 | 3,075,961 |
| **中位数** | **42,716,789** | **2,719,484** |

- 相对基线：p99 **0.0637x**（降低约 15.7 倍；目标 ≤0.50x，达标）。
- 候选 RSS：11.219 / 11.332 / 11.469 MiB。

### timer（100,000 timers，一半取消 + 300,000 immediate tasks）

| 运行 | 基线 seconds（cancelled） | 候选 seconds（cancelled） |
|---|---:|---:|
| 1 | 0.952438982（3,666） | 0.312304843（50,000） |
| 2 | 0.963777172（8,071） | 0.253197491（50,000） |
| 3 | 0.884888541（12,069） | 0.199876875（50,000） |
| **中位数** | **0.952438982** | **0.253197491** |

- 相对基线：候选耗时 **0.266x**（约 3.76x 加速；目标 ≤0.40x，达标）。
- 候选 `early` 均为 0（没有定时器提前触发）；cancelled 稳定为 50,000。
- 候选 RSS：30.188 / 30.180 / 30.406 MiB。

## 未达标项

无。三项性能目标、RSS 上限、格式/clippy、公共 API 测试均达标。

说明：候选实现仍有可继续优化之处（例如 producer 分配/释放与 `sleepers` 共享行抖动），但在本次限时内已以实测结果为准收尾。
