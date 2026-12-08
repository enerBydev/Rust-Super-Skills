---
name: rust-tooling
description: Rust project tooling and quality: Cargo workspaces, rustfmt, Clippy, testing pyramid, nextest, proptest, criterion, Miri, rust-analyzer, release profiles and CI. Use when setting up, debugging builds or hardening a Rust project.
version: 0.1.0
domain: tooling
triggers: [cargo, workspace, clippy, rustfmt, nextest, proptest, criterion, benchmark, miri, rust-analyzer, ci, github actions, release profile, lto, feature flags, dependency]
requires: [rust-core]
related: [rust-async, rust-web]
sources: [clap]
---

# Rust Tooling

Use this skill to bootstrap, harden and ship Rust repositories.

## Workspace layout

```toml
[workspace]
members = ["crates/core", "crates/cli"]
resolver = "2"

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "MIT OR Apache-2.0"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
```

Rules: shared deps in `[workspace.dependencies]`; each crate uses
`serde.workspace = true`; keep binaries thin and libraries testable.

## Quality gate (run before every push)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Optional but recommended: `cargo nextest run` (faster, better output),
`cargo audit` / `cargo deny check` for dependencies.

## Testing pyramid

1. **Unit** (`#[test]`): pure logic, parsers, edge cases.
2. **Integration** (`tests/`): public API, CLI with `assert_cmd`.
3. **Property** (`proptest`): invariants (roundtrip, no panics).
4. **Snapshot** (`insta`): serialized output that should be reviewed.
5. **Bench** (`criterion`): track regressions; never in CI blocking unless budgeted.
6. **UB detection** (`cargo +nightly miri test`): unsafe/FFI code.

## Clippy policy

Fix lints instead of allowing them. If an allow is unavoidable, scope it to the
item and add a reason:

```rust
#[allow(clippy::too_many_arguments, reason = "builder is generated API")]
fn generated_builder(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8) {
    let _ = (a, b, c, d, e, f, g, h);
}
```

## Release profile

```toml
[profile.release]
lto = "thin"
codegen-units = 1
panic = "abort"      # binaries only; keep unwind for libraries
strip = true
```

Measure before optimizing (`criterion`, `hyperfine`, `samply` for profiles).

## Dependencies

- Add with `cargo add`, remove with `cargo rm`; review `cargo tree -d` for
  duplicates.
- Pin by minor version; commit `Cargo.lock` for binaries, not necessarily for
  libraries.
- Feature flags: default = least; document each feature in `Cargo.toml`.
- Prefer `std` over a crate unless the crate is clearly better maintained.

## CI (GitHub Actions)

Typical matrix: `stable` + `MSRV`; steps: checkout → toolchain → cache
(`Swatinem/rust-cache`) → fmt → clippy → test → doc test. Add `cargo doc
--no-deps` with `RUSTDOCFLAGS="-D warnings"` for public APIs.

## rust-analyzer

`rust-analyzer.toml` or `.vscode/settings.json`: enable `checkOnSave` with
Clippy, set `cargo.allFeatures = true` for workspaces, and configure
`linkedProjects` in large monorepos.

## Common pitfalls

| Symptom | Cause | Fix |
|---|---|---|
| Slow incremental build | many features / huge deps | `cargo tree -e features`, trim features |
| CI passes, release panics | `debug_assert!` semantics | test with `--release` |
| Miri too slow | full suite | run on unsafe modules only |
| Clippy differs CI/local | toolchain drift | pin `rust-toolchain.toml` |
| Duplicate crate versions | transitive semver mismatch | `cargo tree -d`, unify |
