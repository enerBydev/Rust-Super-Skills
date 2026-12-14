# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/) and the project adheres to
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `hook <agent>`: one prompt hook for Claude Code, Codex, Gemini, Copilot
  and OpenCode that reuses the deterministic router (router plus at most one
  domain), fails open on any error and logs activations (prompt hash only) to
  `.rust-super-skills/activation.jsonl`.
- `install --hooks`: opt-in merge of the prompt hook into each CLI's settings
  file (Claude Code `UserPromptSubmit` in `.claude/settings.json`, Gemini CLI
  `BeforeAgent` in `.gemini/settings.json`, and their global equivalents).
  User keys and existing hook groups are preserved, a stale entry is replaced
  instead of duplicated, `--check` is idempotent and the capability matrix
  declares every verified hook (config, event, agent, doc URL). CLIs without a
  verified mechanism are reported as skipped. The installed command routes
  with `--skills-root` over the portable skills tree, so it injects context
  without a pack checkout or the references snapshot, and `--hooks` refuses to
  write a hook when neither `--with-cli` nor a `ruststack` on PATH could run
  it.
- MCP skill serving: `list_skills`, `get_skill` and `route_and_load` tools
  plus `skill://<name>/SKILL.md` resources over stdio, with a strict catalog
  allowlist and token-budget truncation.
- Shared routing parity corpus (`evals/routing-fixtures.json`, 27 cases)
  executed by both the Rust router test and the plugin's `node --test` suite.
- `lint` semantic compile for `rust,compile` fences: `rustc --emit=metadata`
  for self-contained snippets and a scratch Cargo crate (`cargo check
  --offline`) when `deps=` is declared; syntax checking is kept and both
  states are reported.
- `install --references-for <skill|domain>`: copies only the selected domains
  of the knowledge snapshot and regenerates `INDEX.md`, `llms.txt` and the
  per-domain summaries for that scope.
- `install`: native skills directories per CLI, declared in the capability
  matrix: `.agents/skills` (shared by Codex, Gemini CLI, Copilot CLI, Zed, Amp
  and OpenCode compatibility), `.github/skills` (Copilot), `.gemini/skills`,
  `.cursor/skills` and `.devin/skills` (Windsurf). Shared directories are
  written once. `--global` also writes `~/.agents/skills` (Codex),
  `~/.gemini/skills` and `~/.copilot/skills`.
- Aider always-on: `install --target aider` merges `read: CONVENTIONS.md` into
  `.aider.conf.yml` in place. Existing keys, comments and an existing `read`
  scalar, flow list (single or multi-line) or block list (any consistent
  indentation, including column 0) are preserved, a second run is a no-op and
  `--check` verifies the entry. Mappings, block scalars, anchors/tags and
  duplicate `read` keys fail with an actionable error instead of producing
  invalid YAML; the merged section is always re-parsed before writing.
- Knowledge sources for Bevy, Tauri, Embassy, Ratatui, Diesel, SeaORM and
  MoonZoon.
- Domain skills `rust-macros`, `rust-performance`, `rust-ffi`, `rust-security`,
  `rust-games`, `rust-embedded`, `rust-ml` and `rust-blockchain`, each with a
  golden routing case.
- Per-skill audit checklist template (`evals/skill-audit-checklist.md`), kept
  unsigned until a human review signs it.
- Spanish translation subset under `es/` (README + `rust-core` and
  `rust-async` skills); the rest is tracked as pending in `es/README.md`.
- Conditional GET for HTTP sources: `ETag`/`Last-Modified` are stored in the
  lockfile and a `304 Not Modified` reuses the snapshot without downloading the
  body again.
- Bounded parallel fetch (`fetch --jobs`, default 4) with deterministic report
  and lockfile ordering.
- Per-source failure issues in the knowledge sync (opened on first failure,
  updated on repeats, `needs-attention` after three, auto-closed on recovery).
- Sync PRs now carry a `knowledge-sync` label, the owner as reviewer and a
  review checklist; CODEOWNERS covers the synced paths.
- `install --link`: symlinked installs on Unix (stable absolute targets);
  `--check` reports valid, broken and wrong links, and the default stays copies.
- `install --global`: per-CLI global config roots (OpenCode, Claude Code, Codex,
  Gemini, Copilot), honoring `XDG_CONFIG_HOME`, `CLAUDE_CONFIG_DIR`,
  `CODEX_HOME` and `COPILOT_HOME`; adapter paths are rewritten to the root and
  each root gets its own manifest for `--check`. Cursor, Zed, Windsurf,
  Continue, Aider and Amp are skipped with an explicit message because they
  have no verified global instructions path.
- `install.sh` / `install.ps1`: build-or-reuse the CLI, verify its SHA-256
  (`--sha256`, case-insensitive), support `--dry-run` and forward every
  `install` flag.
- Docker image (runtime + `dev` stage; the default stage is the runnable
  runtime image), a devcontainer and a CI job that builds and smoke-tests it.
- `docs/installation.md` and the blocked binary-distribution plan
  (`docs/distribution.md`).
- Dioxus documentation sources auto-versioned from the crate line
  (`{line}`/`{version}` placeholders resolved from the lockfile or crates.io).
- `deny.toml` plus a CI job running `cargo deny check` and `cargo audit`.
- Multi-agent probe harness (`scripts/probe-agents.sh`) with expect/forbid
  scoring, `--dry-run`, `--keep` and `--self-test`.
- Per-domain `references/<domain>/SUMMARY.md` generated and verified by
  `ruststack index`.
- Automated submodule-policy test: public CI never needs the private docs repo.
- Weekly non-blocking online link check workflow.
- README badges and architecture diagram.
- `fetch --prune`: removes references trees and lock entries for undeclared or
  disabled sources.
- `install --with-cli`: ships the running `ruststack` binary inside the pack so
  `search`/`route` work for installed agents.
- Sparse checkout (`--filter=blob:none --sparse`) with exact matched paths for
  raw-git sources.
- Per-source `max_file_bytes` override, applied by fetch, search and scan.
- `scan` v2: severity levels, zero-width normalization and reviewed waivers
  (`security/scan-waivers.toml`).
- `route` matches triggers on word boundaries with plural tolerance.
- `eval` fails cases without expectations (blank strings included).
- `install --check` verifies the CLI executable bit.
- CI now runs on `develop` as well.
- CodeQL code scanning for Rust and GitHub Actions workflows.
- OpenSSF Scorecard workflow publishing results to the public API and code
  scanning.
- `ruststack-frontmatter`: the frontmatter parser is now a separate
  `no_std` + `alloc` crate, reusable by embedded consumers that cannot link
  the standard library.
- `scripts/bench-corpus.sh`: reproducible ~500 MB synthetic corpus benchmark
  for `index`, `validate`, `search` and `scan`.
- GitHub Pages docs workflow (`docs.yml`): lints the public docs submodule and
  builds it with Jekyll (`scripts/stage-docs-site.sh`).
- Release workflow that opens the GitHub Release from the `CHANGELOG.md`
  section of an existing tag (`scripts/release-notes.sh`).
- `RELEASING.md`: version sources, release notes template and dissemination
  checklist.

### Changed

- OpenCode plugin routing has a single source of truth: the plugin calls
  `ruststack route --json --stdin` instead of re-implementing trigger matching,
  weights and generic-word filtering in JavaScript. Prompts no longer appear in
  argv; the positional form is still bounded by the OS argument limit
  (roughly 128 KiB per argument on Linux, a 32 KiB command line on Windows).
  The Rust router honors the router's `related` list, and `--router <id>`
  disambiguates when several packs share one `skills/` directory (foreign
  routers are ignored). `route --skill <SKILL.md>` ranks explicit installed
  files without discovering a pack on disk; `--root` is ignored in that mode,
  while without `--skill` only the `skills/` tree (not the root router) is
  ranked. A CLI that rejects `--stdin` triggers a warned positional retry for
  prompts under 32 KiB.
- Probe harness v2 (`scripts/probe-agents.sh`): scores activation evidence
  (host attach/`skill` tool > MCP `get_skill`/`route_and_load` > routing rule in
  context > mention, which is never success), adds `--arm
  baseline|hook|mcp|rule`, Wilson 95% intervals, n/median/range, exact McNemar
  paired comparisons, `--json`/`summary.json` with CLI version and model, and
  extends the matrix to Zed, Windsurf, Continue, Aider, Amp and Antigravity
  (when its CLI exists). The negative non-Rust probe must run with zero skill
  attachments.
- `search` and `scan` avoid the per-line allocations that dominated large
  knowledge snapshots: `search` keeps lines as slices of the file, borrows
  already-lowercase tokens and skips the ASCII fast path for multiline
  needles (ranking is unchanged); `scan` matches each pattern once per file.
- `install --check` hints at `--with-references` / `--with-cli` when the
  manifest drifts.
- Canonical crates.io metadata (`id`, `max_stable_version`, `max_version`) so
  volatile counters no longer create sync PRs.
- `ruststack verify --digest <hex>` (or `RUSTSTACK_LOCK_DIGEST`) anchors the
  canonical lockfile digest to an external value; `verify` prints the digest.
- Seven official Rust documentation sources (Cargo, rustc, Clippy, Edition
  Guide, API Guidelines, Style Guide, Unsafe Code Guidelines): 30 sources,
  1058 files.
- MSRV 1.88 declared (`rust-version`) and checked in CI.
- Criterion benchmarks for frontmatter, routing, search and byte formatting.
- Bundle size budget for `install --with-references` (64 MiB default,
  `--max-bundle-bytes` override).
- Knowledge staleness monitor workflow, Dependabot for Cargo and Actions,
  issue/PR templates, CODEOWNERS and Code of Conduct.

### Fixed

- OpenCode plugin routing can no longer hang a prompt: the route call races a
  deadline, escalates `SIGTERM` to `SIGKILL` and cancels stdout. Malformed or
  foreign candidates are ignored, and a valid report missing the router fails
  open to the router for Rust-looking prompts.
- Offline crates.io fetches hash the cached bytes, so `verify` agrees with the
  recorded hash.
- An empty `--digest` no longer suppresses `RUSTSTACK_LOCK_DIGEST`.

### Added

- `fetch --prune`: after ingestion, removes `references/<domain>/<id>` trees
  and lockfile entries for sources that are no longer declared in
  `sources.toml` or are disabled. `--dry-run` reports what would be pruned
  without deleting anything; the fetch report gains a `pruned` list.

## [0.2.0] - 2026-12-08

### Added

- `ruststack search <query>`: full-text retrieval over the knowledge snapshot
  with domain/source filters.
- `ruststack route <query>`: deterministic skill ranking from trigger
  metadata (same decision as the router table).
- `ruststack scan [--strict]`: heuristic prompt-injection marker scan of
  fetched knowledge, wired into the CI gate.
- `ruststack verify`: re-hashes the snapshot against the lockfile to detect
  manual edits or corruption.
- `ruststack metrics`: per-command aggregates with p50/p95 latency.
- `ruststack lint [--online]`: Markdown link checker, code-fence validator and
  Rust snippet syntax validation (via `rustfmt`, parse-only).
- `ruststack version-drift --base <lock> [--fail-on-drift]`: SemVer
  compatibility-line drift, wired into the sync workflow as an automatic issue.
- `fetch --report <path>`: Markdown summary appended to `SYNC_LOG.md` (with
  before/after file counts) only when sources changed or failed.
- HTTP retries with exponential backoff and per-request timeouts.
- Install manifest `.rust-super-skills/manifest.json` (version, targets,
  references), verified by `install --check`.
- Portable `.rust-super-skills/skills/` tree installed for every target, so
  Codex/Gemini/Cursor/Copilot installs are self-sufficient.
- Dioxus full-text documentation source (`llms-full.txt`).
- `/rust-sync` command adapter for OpenCode and Claude Code.
- Context budget: `max_skill_lines` (default 500) enforced by `validate`.
- License column in `references/INDEX.md`.
- CI matrix across Linux, macOS and Windows, with LF normalization
  (`.gitattributes`).
- `cargo doc` with `-D warnings` in the quality gate.
- Multi-agent validation: OpenCode (5/5 probes routed correctly), Codex CLI
  (correct routing), prompt-injection probe rejected.

## [0.1.0] - 2026-12-08

### Added

- Initial portable skill router (`SKILL.md`) and six domain skills:
  `rust-core`, `rust-async`, `rust-web`, `dioxus`, `rust-data`, `rust-tooling`.
- `ruststack` CLI (Rust) with `validate`, `fetch`, `index`, `install`,
  `status`, `doctor`, `feedback` and `eval` commands.
- Canonical source registry (`sources/sources.toml`) with raw-git, HTTP and
  crates.io ingestion modes.
- Observability baseline: `tracing` spans, per-run JSONL metrics and
  `--json` reports.
- Hybrid documentation layout: `docs/public` and `docs/internal` submodules.
- CI quality gate and weekly knowledge-sync workflow.
