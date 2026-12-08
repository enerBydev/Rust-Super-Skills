---
name: rust-async
description: Async Rust with Tokio and futures: runtime selection, spawn, channels, select, cancellation safety, blocking work, shared state and streams. Use when the task involves async functions, Tokio, concurrency, races, deadlocks or backpressure.
version: 0.1.0
domain: async
triggers: [async, await, tokio, future, spawn, channel, mpsc, select, cancellation, join, mutex, rwlock, stream, backpressure, deadlock, Send, Sync]
requires: [rust-core]
related: [rust-web, rust-data]
sources: [async-book, tokio-tutorial, tokio-crate]
---

# Rust Async

Use this skill for concurrency design and debugging in async Rust.

## Mental model

- A `Future` is a lazy state machine: nothing runs until polled by an executor.
- `.await` yields the task; it does not block the thread.
- The runtime (Tokio) schedules many tasks over a small thread pool.
  **Never block a worker thread** (`std::thread::sleep`, sync I/O, CPU-heavy
  work): use `spawn_blocking` or `tokio::task::yield_now` + chunking.
- `Send + 'static` is the price of `tokio::spawn`. Borrowed work uses
  `scope` (Tokio) or structured concurrency.

## Golden path: Tokio application

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Job>(100);
    let worker = tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            process(job).await;
        }
    });
    tx.send(Job::default()).await?;
    drop(tx);              // close the channel so the worker ends
    worker.await?;
    Ok(())
}
```

Rules:
- Choose the runtime flavor explicitly: `#[tokio::main]` (multi-thread) for
  servers, `flavor = "current_thread"` for tests/deterministic CLIs.
- Hold locks across `.await`? `std::sync::Mutex` is fine only if no await
  happens while locked; otherwise use `tokio::sync::Mutex` and keep the guard
  short. Prefer message passing over shared locks.
- `select!` is **not cancellation-safe** unless every branch is. A branch is
  cancellation-safe if dropping its future loses no data (e.g.
  `mpsc::Receiver::recv`, `TcpStream::accept`). If not, wrap with
  `tokio::spawn` or use `join!`.
- Shutdown: use `CancellationToken` (tokio-util) or a broadcast channel, await
  all tasks, then drop the runtime. Never `abort()` arbitrary tasks holding
  write locks.
- Bound every queue (`mpsc::channel(capacity)`, `Semaphore`) to get
  backpressure; unbounded channels are a memory leak under load.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| `future cannot be sent between threads safely` | non-`Send` type held across `.await` | shorten scope, use `spawn_blocking`, choose `Send` types |
| Deadlock at shutdown | sender not dropped / worker never sees close | drop senders, use cancellation token |
| Task silently disappears | `JoinHandle` dropped without awaiting | keep handles, join or abort explicitly |
| Slow under load | blocking inside async | `spawn_blocking`, offload CPU |
| `select!` loses messages | not cancellation-safe branch | `spawn` the branch or use `join!` |

## Testing async

- `#[tokio::test]` for unit tests; `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` for races.
- Use `tokio::time::pause()` + `advance()` to test timeouts deterministically.
- Use `tokio::sync::oneshot` to await test results; avoid arbitrary sleeps.

## References

`references/async/async-book`, `tokio-tutorial`; pin versions with
`tokio-crate` metadata from crates.io.
