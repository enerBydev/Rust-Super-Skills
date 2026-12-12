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
Releases are cut by maintainers after merge: see [RELEASING.md](RELEASING.md)
for the version bump, tag, release notes and dissemination process.

## Documentation

The public docs live in the `docs/public` submodule
([Rust-Super-Skills-docs.public](https://github.com/enerBydev/Rust-Super-Skills-docs.public)),
a plain-Markdown repository with no site tooling or CI of its own. The
superproject owns the pipeline:

- `.github/workflows/docs.yml` lints the docs Markdown with `ruststack lint`
  (local links and code fences; external links are checked weekly by
  `link-check.yml`) and builds the GitHub Pages site with Jekyll on every docs
  change. Deployment only happens from `main`.
- `scripts/stage-docs-site.sh <dir>` copies `docs/public` into a staging tree
  and generates the Jekyll `_config.yml`. Nothing is committed to the docs
  repository: no config, theme or workflow is added there.
- The site is served at <https://enerbydev.github.io/Rust-Super-Skills/> once
  Pages is enabled with *Source: GitHub Actions*.

Local preview (requires Ruby + Jekyll):

```bash
git submodule update --init docs/public
scripts/stage-docs-site.sh target/docs-site
gem install jekyll jekyll-relative-links jekyll-readme-index \
  jekyll-optional-front-matter jekyll-titles-from-headings
jekyll serve --source target/docs-site
```

The README demo GIF is a maintainer-provided terminal recording: the README
keeps a placeholder comment until that asset exists, so do not fabricate or
generate a fake one.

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

## Coverage

CI enforces a line-coverage floor with
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) (see the `coverage`
job in `.github/workflows/ci.yml`). The threshold is **80% of lines**; the
measured baseline on 2026-12-11 was 91.88%. Run it locally:

```bash
rustup component add llvm-tools
cargo install cargo-llvm-cov --locked
cargo llvm-cov --workspace --fail-under-lines 80 --summary-only
```

The threshold is a floor, not a target: if a change drops coverage below it,
add tests rather than moving the number down.

## Fuzzing and property tests

`tools/ruststack/tests/fuzz_parsers.rs` feeds seeded, reproducible garbage to
the two parsers that read untrusted text: `SKILL.md` frontmatter and
`sources/sources.toml`. It needs no network, nightly toolchain or external
fuzzer and runs with the normal suite:

```bash
cargo test -p ruststack --test fuzz_parsers
```

The contract is: malformed input returns a descriptive error, never a panic.
A failure prints the seed and the exact input; pin that seed to replay it. Any
new parser of untrusted text should get the same treatment.

## Mutation testing (heavy, optional)

Mutation testing checks that the tests actually pin behavior: every mutant
(e.g. a flipped comparison) that survives means a missing assertion. It is
intentionally not in CI because each mutant rebuilds and reruns the tests.

```bash
cargo install cargo-mutants --locked
cargo mutants -p ruststack -f tools/ruststack/src/frontmatter.rs  # focused
cargo mutants -p ruststack                                       # full package (hours)
```

Configuration lives in `.cargo/mutants.toml`. Start with the trust boundary
(parsers, source registry, validation, verify); a surviving mutant there is a
test bug, not an acceptable result.

## JSON report schemas

Every `ruststack --json <command>` output carries a root `schema_version`
(see `tools/ruststack/src/schema.rs`). Object reports get the field injected;
array reports (the metrics aggregate) are wrapped as
`{ "schema_version": N, "data": [...] }`. The policy is additive: new optional
fields keep the version; renaming, removing or reinterpreting a field bumps it.
Consumers should ignore unknown fields. Metrics log lines written before
versioning deserialize with `schema_version: 0`, which means "treat as
version 1".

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
