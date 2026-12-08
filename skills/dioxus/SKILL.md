---
name: dioxus
description: Dioxus UI development in Rust: RSX, components and props, signals and reactivity, hooks and resources, router, server functions, fullstack with Axum, SSR/hydration, platforms and the dx CLI. Use for any Dioxus frontend, desktop or fullstack task.
version: 0.1.0
domain: ui
triggers: [dioxus, rsx, component, props, signal, use_signal, use_resource, dioxus router, server function, fullstack, ssr, hydration, dx cli, desktop, mobile, wasm]
requires: [rust-core]
related: [rust-web, rust-async]
sources: [dioxus-docs, dioxus-docs-full, dioxus-repo, dioxus-crate]
---

# Dioxus

Use this skill for building cross-platform UIs with Dioxus (web, desktop,
mobile, fullstack). Always check the pinned Dioxus version: APIs change
between minor releases (`references/meta/dioxus-crate` or `Cargo.lock`).

## Mental model

- **Components are functions** `fn App() -> Element` that re-run when their
  reactive dependencies change.
- **RSX** is the markup: `rsx! { div { class: "card", "hello" } }`.
- **Signals** are copyable reactive handles: `let mut count = use_signal(|| 0);`
  read `count()` (or `count.read()`), write `count.set(1)` / `count += 1`.
  Passing a signal into a child does not require props plumbing for updates.
- **Props** are typed structs deriving `Props` and `PartialEq`; they are
  memoization boundaries. Keep them cheap and comparable.
- Hooks (`use_signal`, `use_resource`, `use_effect`, `use_context`) must be
  called unconditionally at the top of the component, never in branches/loops.

## Golden path: fullstack app

```rust
use dioxus::prelude::*;

#[server]
async fn list_items() -> Result<Vec<String>, ServerFnError> {
    // runs on the server; use the DB pool here
    Ok(vec!["a".into()])
}

#[component]
fn App() -> Element {
    let items = use_resource(list_items);
    rsx! {
        for item in items.read().as_ref().and_then(|r| r.as_ref().ok()).into_iter().flatten() {
            p { "{item}" }
        }
    }
}
```

- `#[server]` functions are the RPC boundary: they run on the server and are
  callable from the client. Never trust client input inside them.
- Fullstack integrates with Axum: you can mount extra routes, middleware and
  state on the server.
- SSR renders on the server, hydration reuses the HTML on the client; the same
  RSX must render identically on both sides (no side effects during render).
- Platform-conditional code: `#[cfg(feature = "web")]`, `server`/`web`
  features via the `dx` CLI.

## Routing

```rust
#[derive(Routable, Clone, PartialEq)]
enum Route {
    #[route("/")]
    Home {},
    #[route("/items/:id")]
    Item { id: u32 },
}
```

Routes are type-checked at compile time; use `Link { to: Route::Home {} }`
and `use_navigator()` for programmatic navigation.

## dx CLI

- `dx serve` (hot reload via Subsecond), `dx build --platform web|desktop|android|ios`,
  `dx bundle --release` for distribution.
- `Dioxus.toml` configures app name, web assets and server settings.
- Assets: `asset!("/assets/logo.png")` with the `assets/` folder.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| UI does not update | value copied instead of signal read | read the signal inside RSX (`{count()}`), pass the signal handle |
| Infinite re-render | writing a signal during render | move writes to events/`use_effect` |
| Hook panic | hook inside `if`/loop | hoist hooks to the top |
| Server fn fails in build | missing `server` feature / `dx` build | use `dx serve`, check features |
| Hydration mismatch | non-deterministic render (time, random) | generate on server and pass as prop |
| Wasm size huge | debug build / no optimization | `dx bundle --release`, check `wasm-opt` |

## Testing

- Logic in plain Rust functions → ordinary `#[test]`.
- Components: prefer testing extracted pure functions; UI e2e via
  `dx serve` + Playwright/WebDriver for desktop.
- Server functions: test the underlying service functions with `sqlx::test`.

## References

`references/ui/dioxus-docs` (llms.txt index, official docs),
`references/ui/dioxus-repo`, and the crate version snapshot. The Dioxus docs
are the authority for API details; this skill encodes the workflow.
