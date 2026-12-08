---
name: rust-data
description: Data access and analytics in Rust: SQLx vs Diesel vs SeaORM, schema and migrations, transactions, type mapping, connection pools, and Polars for dataframes. Use for database, persistence and data-processing tasks.
version: 0.1.0
domain: data
triggers: [sqlx, diesel, seaorm, migration, transaction, postgres, sqlite, connection pool, query, polars, dataframe, csv, parquet, analytics]
requires: [rust-core]
related: [rust-web, rust-async]
sources: [sqlx, polars]
---

# Rust Data

Use this skill for persistence and data processing decisions.

## Choosing the layer

| Need | Choice | Why |
|---|---|---|
| Async service + raw SQL control | **SQLx** | async, compile-time checked queries, no DSL |
| Sync, heavy schema model, long-term app | **Diesel** | strong typed query builder, mature migrations |
| Async + entities/relations quickly | **SeaORM** | ActiveRecord-ish over SQLx |
| Analytics / ETL / CSVs | **Polars** | columnar, Arrow-backed, lazy plans |

Do not mix ORMs in one service. SQLx is the default for Axum services.

## SQLx golden path

```rust
let pool = sqlx::postgres::PgPoolOptions::new()
    .max_connections(10)
    .acquire_timeout(std::time::Duration::from_secs(3))
    .connect(&database_url).await?;

sqlx::migrate!("./migrations").run(&pool).await?;

let user = sqlx::query_as!(
    User, "SELECT id, email FROM users WHERE id = $1", id
).fetch_one(&pool).await?;
```

Rules:
- Bound parameters only (`$1`, `?`); never format SQL with user input.
- `query!` macros require `DATABASE_URL` or `.sqlx` offline cache at build
  time (`cargo sqlx prepare`) for CI.
- One pool per process; tune `max_connections` to the database limit.
- Transactions for invariants: `let mut tx = pool.begin().await?; ... tx.commit().await?;`
- Handle `RowNotFound` explicitly; map DB errors at the domain boundary.
- Migrations are append-only; test them on a scratch database.

## Type mapping

- Use domain newtypes (`UserId(i64)`) with `sqlx::Type`/`FromRow` derives.
- `chrono`/`time` for timestamps (pick one), `serde_json::Value` only for truly
  dynamic JSON, `uuid::Uuid` for ids when random ids are wanted.
- Money: `rust_decimal` or integer cents, never `f64`.

## Polars

```rust
use polars::prelude::*;
let df = LazyFrame::scan_parquet("data.parquet", ScanArgsParquet::default())?
    .filter(col("amount").gt(lit(0)))
    .group_by([col("user_id")])
    .agg([col("amount").sum()])
    .collect()?;
```

- Prefer lazy frames; `collect()` only at the end.
- Project columns early (`select`) to reduce memory.
- Streaming engine for larger-than-RAM workloads; chunk when needed.
- Export `parquet` for pipelines, `csv` only for humans.

## Testing data code

- `#[sqlx::test]` creates an isolated database per test with migrations.
- Seed minimal fixtures; assert on queried rows, not on SQL strings.
- For Polars, compare small expected DataFrames.

## References

`references/data/sqlx`, `references/data/polars`; version signals in
`references/meta` when available.
