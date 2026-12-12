---
name: rust-ml
description: Machine learning in Rust: tensor shapes, inference vs training, ndarray/polars data prep, model loading, batching, numerics and reproducibility. Use when the task involves ML pipelines, embeddings, inference services, feature engineering or dataframe-to-model workflows.
version: 0.1.0
domain: data
triggers: [machine learning, ml, inference, tensor, candle, burn, linfa, ndarray, embeddings, model, training]
requires: [rust-core]
related: [rust-data, rust-performance]
sources: [polars, rust-book, cargo-book]
---

# Rust ML

Use this skill to keep shapes, data and numerics honest in Rust ML code.

## Mental model

1. **A model is a shape contract.** Every tensor has a dtype, shape and device;
   most bugs are a mismatch between them, not a bad algorithm.
2. **Inference and training are different products.** Inference optimizes
   latency and memory; training optimizes throughput and numerical stability.
3. **The dataframe is the source of truth** for features. Prepare with Polars,
   convert once, and keep column order stable.
4. **Determinism is a feature.** Seed RNGs, pin batch order, and record the
   model/version hash with each prediction.

## Golden path: feature prep with Polars

```rust
use polars::prelude::*;

fn features(df: &DataFrame) -> PolarsResult<DataFrame> {
    df.clone().lazy()
        .filter(col("amount").gt(lit(0)))
        .with_columns([
            (col("amount") / col("amount").mean()).alias("amount_norm"),
            col("user_id").cast(DataType::Categorical(Default::default(), Categories::Physical)).alias("user"),
        ])
        .select([col("user"), col("amount_norm"), col("label")])
        .collect()
}
```

Rules:
- Validate nulls, dtypes and ranges before converting to tensors.
- Keep a fixed column order and a schema version next to the model.
- Normalize using statistics computed on the **training** split only.

## Inference service

- Batch requests with a bounded queue; a single-sample forward pass wastes
  most hardware.
- Pin the model file by hash; refuse to load a mismatched version.
- Run inference on a blocking thread (`spawn_blocking`) or a dedicated pool;
  never block the async runtime with a long forward pass.
- Return probabilities with model metadata; log latency separately from
  payloads (no user data in logs).

## Numerics and correctness

- Prefer `f32` for inference, `f64` for accumulation and statistics.
- Watch catastrophic cancellation and `NaN` from division by zero.
- Clip logits before softmax; use log-sum-exp for probabilities.
- Test with a tiny deterministic fixture and hand-computed expected values.
- Compare against a reference implementation (Python/NumPy) on the same
  inputs, with a tolerance.

## Reproducibility checklist

- [ ] Seed every RNG (`rand::rngs::StdRng::seed_from_u64`).
- [ ] Record crate versions, model hash and dataset hash.
- [ ] Shuffle with a seeded permutation, not `sort` side effects.
- [ ] Same preprocessing at train and inference time (shared code).

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Wrong predictions | feature order changed | schema + column-order test |
| `NaN` loss | log(0), overflow | clip, log-sum-exp, stable ops |
| Slow inference | batch size 1, debug build | batching, `--release`, `spawn_blocking` |
| Different results each run | unseeded RNG / threads | seed + deterministic reduce order |
| Huge memory | f64 copies, unbounded batch | f32, chunking, `Arc` weights |
| Silent dtype coercion | mixed dtypes | assert dtype and shape at boundaries |

## References

`references/data/polars` (dataframes), `core/rust-book` (ownership for tensors
and buffers), `tooling/cargo-book` (features and profiles for CPU/GPU
backends). Model-specific crates (candle, burn, linfa) are not in the snapshot
yet: consult docs.rs for the pinned version.
