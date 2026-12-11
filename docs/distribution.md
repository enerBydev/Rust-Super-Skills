# Binary distribution (D3) — BLOCKED

Status: **blocked**. Nothing here may run until the maintainer unblocks it.
`cargo publish`, git tags, GitHub Releases and any upload are explicitly out of
scope for now.

## What is already possible

- Install from source: `cargo build --workspace` or the installer scripts
  (`install.sh` / `install.ps1`, see [installation](installation.md)).
- `install --with-cli` ships the running `ruststack` binary inside the pack at
  `.rust-super-skills/bin/`, so agents can use `search`/`route` without a
  global install.
- The installer scripts already verify a binary SHA-256 (`--sha256` /
  `RUSTSTACK_SHA256`), which is the check a downloaded release will need.

## Blockers

1. **crates.io token** — `CARGO_REGISTRY_TOKEN` (or a maintainer's local
   credential) is required for `cargo publish -p ruststack`. It does not exist
   in CI.
2. **Maintainer confirmation** — the release decision (version, timing,
   announcements) belongs to the maintainer.
3. **Release infrastructure** — tags, a release workflow with upload
   permissions and per-platform builds do not exist yet.

## The safe path once unblocked

1. Confirm the version in `VERSION` / `Cargo.toml` and update `CHANGELOG.md`.
2. `cargo publish -p ruststack --dry-run` locally, then `cargo publish` with
   the maintainer's token (never in CI logs).
3. Tag `v<version>` and create a GitHub Release with prebuilt binaries for
   `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
   `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`.
4. Add `[package.metadata.binstall]` to `tools/ruststack/Cargo.toml` so
   `cargo binstall ruststack` can resolve the release assets.
5. Publish a Homebrew tap formula that downloads the release artifact and
   verifies its SHA-256.
6. Point `install.sh` / `install.ps1` at the release artifact (they already
   support SHA-256 pinning) instead of building from source.

## Why it is blocked now

Publishing is irreversible for a given version and would put the pack's CLI on
a public registry under the maintainer's account. The repository can prepare
docs and hashes, but the token and the go-ahead are human decisions.
