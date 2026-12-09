# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/) and the project adheres to
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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
