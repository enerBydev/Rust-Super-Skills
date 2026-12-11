# Contributing

Thanks for improving Rust-Super-Skills. This repository is content-first:
changes usually touch Markdown, but the `ruststack` CLI is Rust and must stay
green.

## Workflow

1. Open an issue describing the gap (outdated knowledge, missing trigger,
   new source, adapter broken).
2. Create a branch: `git switch -c feat/<short-name>`.
3. Make the change. If you edited a skill, keep the YAML frontmatter contract:
   `name`, `description`, `version`, `domain`, `triggers`, `requires`,
   `related`, `sources`.
4. Run the quality gate:

   ```bash
   scripts/quality-gate.sh
   ```

5. Commit with [Conventional Commits](https://www.conventionalcommits.org/)
   (`feat:`, `fix:`, `docs:`, `chore:`).
6. Open a PR. Knowledge syncs from the automated pipeline are reviewed by a
   human before merge.

## Knowledge sync PRs

The weekly `knowledge-sync` workflow opens a PR against `main` when fetched
knowledge changes. Fetched content is untrusted data: review the diff, never
execute it. `.github/CODEOWNERS` assigns `references/`, `sources/`,
`.ruststack/`, the workflows and `scripts/` to the maintainer, and the workflow
requests that review explicitly (`--reviewer`) with a `knowledge-sync` label
and a review checklist. Enable "Require review from Code Owners" in branch
protection so the PR cannot merge without the owner's approval.

Per-source failures are tracked as GitHub issues by
`scripts/sync-failure-issues.sh`: the first failure opens one issue per source,
every repeat bumps a hidden counter in the issue body, the `needs-attention`
label is added after three consecutive failures, and the issue closes
automatically when the source fetches successfully again.

## Benchmarks

`ruststack` ships [criterion](https://bheisler.github.io/criterion.rs/book/)
benchmarks for its hot paths (frontmatter parsing, routing, search over a
snapshot, byte formatting) in `tools/ruststack/benches/core.rs`. They are a
local tool, not part of CI:

```bash
cargo bench -p ruststack
```

Use `cargo bench -p ruststack --bench core` to run only the criterion target.
The data is synthetic and local (temporary trees via `tempfile`); no network
is used. To only check that the benchmarks compile, run
`cargo bench --no-run`.

## Adding a knowledge source

Add an entry to `sources/sources.toml`:

```toml
[[source]]
id = "my-source"
name = "My Source"
kind = "docs"            # book | docs | blog | crate | repo
domain = "web"           # core | async | web | ui | data | tooling | meta
url = "https://example.com"
license = "MIT"
priority = 2
tags = ["topic"]
enabled = true
fetch = { mode = "http", url = "https://example.com/llms.txt", dest = "llms.txt" }
```

Then run `cargo run -p ruststack -- validate` and `fetch --source my-source`.

## Adding a skill

Create `skills/<name>/SKILL.md`, add it to the router `related` list and to
`evals/golden.toml`. Skills must answer: *when should an agent load this, and
what should it do next?* Rust code fences must parse (`lint` checks them with
rustfmt); mark pseudo-code as ```text.

Rust fences are syntax-checked by default. Tag a self-contained snippet with
`rust,compile` to also type-check it semantically (`rustc --emit=metadata`):

```rust,compile
let value: u32 = 1 + 1;
```

If the snippet needs crates, append `deps=` with the crate names separated by
`+` (for example the fence info string `rust,compile,deps=thiserror+anyhow`).
`lint` builds a scratch Cargo crate and runs `cargo check --offline` against
the local registry cache; when a dependency is not cached the snippet is
reported as skipped (a warning), never as a false failure.

Snippets that are fragments with undefined names stay as plain `rust` fences
(syntax only); pseudo-code goes in `text` fences.

## Code of conduct

Be respectful, assume good intent, and keep reviews about the work.
