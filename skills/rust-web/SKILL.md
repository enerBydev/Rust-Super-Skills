---
name: rust-web
description: Production Rust web backends with Axum, Tower, SQLx and Serde: routing, extractors, state, middleware, error mapping, auth, graceful shutdown and testing. Use for HTTP APIs, services and deployment design.
version: 0.1.0
domain: web
triggers: [axum, http, api, rest, router, handler, extractor, middleware, tower, sqlx, serde, json, auth, authentication, authorization, session, graceful shutdown, hyper, openapi]
requires: [rust-core, rust-async]
related: [rust-data, dioxus]
sources: [axum, axum-crate, serde, sqlx]
---

# Rust Web (backend)

Use this skill to design and review Axum services.

## Golden path: Axum service

```rust
use axum::{Router, routing::get, extract::State, Json};
use std::sync::Arc;

#[derive(Clone)]
struct AppState { db: sqlx::PgPool }

async fn health(State(_): State<AppState>) -> Json<&'static str> {
    Json("ok")
}

let app = Router::new()
    .route("/health", get(health))
    .with_state(AppState { db });
```

Layering rules:
- `main.rs`: config, tracing, pool, router, listener, graceful shutdown.
- `routes/`: HTTP adapters (parse, validate, map errors).
- `domain/`: pure business logic, no Axum types.
- `db/`: queries and repositories.
- State is `Clone + Send + Sync`: wrap pools/clients in `Arc`, keep it cheap.

## Extractors (order matters)

Body-consuming extractors (`Json<T>`, `Form<T>`) must be **last** in the
handler signature. Validate at the boundary with typed structs + `serde`:

```rust
#[derive(serde::Deserialize)]
struct CreateUser { email: String, name: String }
```

Use `axum::extract::State`, `Path`, `Query`, `HeaderMap`, and custom
extractors for auth (`FromRequestParts`). Reject early with `StatusCode` or a
typed `ApiError`.

## Error mapping

Implement `IntoResponse` on one `ApiError` enum:

```rust
#[derive(Debug, thiserror::Error)]
enum ApiError {
    #[error("not found")] NotFound,
    #[error("invalid input: {0}")] Validation(String),
    #[error(transparent)] Db(#[from] sqlx::Error),
}
```

Log 5xx with `tracing::error!` including the request id; return a stable JSON
shape (`{ "error": { "code": "...", "message": "..." } }`). Never leak SQL or
internal errors to clients.

## Middleware (Tower)

- `tower_http::trace::TraceLayer` for spans; `CompressionLayer`, `TimeoutLayer`.
- Auth in middleware, not in every handler: validate token, insert `User` into
  request extensions.
- CORS: explicit origins, never `*` with credentials.
- Body limit: `DefaultBodyLimit::max(2 * 1024 * 1024)`.
- Rate limit at the edge (proxy) or with a tower limit layer.

## Database rules

- One `PgPool` in state; connections are precious. Never hold a connection
  across a long computation.
- `sqlx::query!`/`query_as!` (compile-time checked) for hot paths;
  `query_as` for dynamic SQL with bound parameters only.
- Transactions for multi-write invariants: `let mut tx = pool.begin().await?;`.
- Migrations in `migrations/` with `sqlx migrate`. Never edit applied ones.

## Graceful shutdown

```rust
let listener = tokio::net::TcpListener::bind(addr).await?;
axum::serve(listener, app)
    .with_graceful_shutdown(async { tokio::signal::ctrl_c().await.ok(); })
    .await?;
```

## Testing

- Unit: handlers with `tower::ServiceExt::oneshot`, no real socket needed.
- Integration: `sqlx::test` with a real database (Postgres via testcontainers or CI service).
- Contract: assert status codes and JSON bodies; test auth failures too.

## Production checklist

- Config via env (`figment`/`config`), secrets never in git.
- Structured logs (`tracing` + JSON) with request ids; `/health` and `/ready`.
- Metrics endpoint (`prometheus` via `metrics-exporter-prometheus`).
- Timeouts on outbound calls; retries only idempotent operations.
- Docker multi-stage build, non-root user, `cargo build --release` with
  `lto = "thin"`.

## References

`references/web/axum`, `serde`; `references/data/sqlx`; `references/meta/axum-crate`
for the current version.
