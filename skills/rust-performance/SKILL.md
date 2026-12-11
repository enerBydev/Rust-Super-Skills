---
name: rust-performance
description: Measure and improve Rust performance: criterion benchmarks, profiling, allocation reduction, zero-copy, iterator vs loop tradeoffs, release profiles, async CPU offloading and cache-friendly data layouts. Use when the task is about speed, latency, throughput, memory use or benchmark results.
version: 0.1.0
domain: core
triggers: [performance, benchmark, criterion, profiling, flamegraph, allocation, latency, throughput, cache, zero-copy, SIMD, optimization]
requires: [rust-core]
related: [rust-tooling, rust-async]
sources: [rustc-book, cargo-book, clippy-book]
---

# Rust Performance

Use this skill when a program is correct but too slow, or before changing a
hot path "for speed".

## Mental model

1. **Measure first.** Without a benchmark and a profile you are guessing.
   Optimize the hot 3%, not the code that looks clever.
2. **Allocation and I/O dominate** most application profiles; algorithmic
   complexity dominates the rest. Fix complexity, then allocations, then
   micro-details.
3. **Debug builds lie.** Always benchmark with `--release` (and
   `[profile.release]` settings that match production).
4. **Optimization changes behavior.** Keep a correctness test suite and re-run
   it after every change.

## Golden path: benchmark before/after

```rust
// benches/parse.rs  (criterion)
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn bench_parse(c: &mut Criterion) {
    let input = "a,b,c\n1,2,3\n".repeat(1_000);
    c.bench_function("parse csv", |b| {
        b.iter(|| parse(black_box(&input)));
    });
}

fn parse(input: &str) -> usize {
    input.lines().map(|line| line.split(',').count()).sum()
}

criterion_group!(benches, bench_parse);
criterion_main!(benches);
```

Rules:
- `black_box` inputs and outputs so the optimizer cannot delete the work.
- Benchmark realistic data sizes; a 10-element case can have the opposite
  ranking from a 2 MB case.
- Compare against a baseline and keep the numbers in the PR description.

## Profiling

- `perf record -g ./target/release/app && perf report` (Linux) or
  `cargo flamegraph` for a visual hot path.
- `heaptrack` / DHAT for allocation counts and sizes.
- Async applications: check blocking-in-async first (`tokio::task::block_in_place`
  warnings, long poll times), then CPU cost.

## Typical wins, in order

| Symptom | Fix |
|---|---|
| Many small allocations in a loop | `Vec::with_capacity`, reuse buffers, `String::push_str` |
| Cloning to satisfy ownership | borrow, `Cow<'_, str>`, move instead of clone |
| `Box<dyn Trait>` in a hot loop | generics / enum dispatch |
| Hash lookups dominate | faster hasher (`rustc-hash`), avoid repeated lookups |
| Repeated parsing | parse once into a typed struct, cache it |
| Slow sorting | `sort_unstable_by_key` when stability is not needed |
| CPU work inside async | `spawn_blocking`, chunk with `yield_now` |
| Huge structs copied | `Arc<T>`, pass by reference |
| Cache misses | `Vec<T>` of hot fields, SoA layout, smaller enums |

## Release profile

```toml
[profile.release]
lto = "thin"        # try "fat" for final binaries
codegen-units = 1   # slower build, better code
panic = "abort"     # only when unwinding is not required
```

Measure the effect of each flag: build time and binary size are also costs.

## Common pitfalls

- Optimizing without a benchmark, or benchmarking a debug build.
- Micro-optimizing while an `O(n²)` loop remains.
- Forgetting that `clone()` in a hot path can be hidden by inlining.
- Using `unsafe` for speed without a proof and a fallback test.
- Ignoring memory: lower RSS can matter more than 5% CPU.
- Trusting one run: pin CPU frequency or take medians.

## References

`references/tooling/rustc-book` (codegen and profile flags),
`cargo-book` (profiles), `clippy-book` (performance lints such as
`needless_collect`, `redundant_clone`).
