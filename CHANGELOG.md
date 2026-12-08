# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/) and the project adheres to
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `ruststack search <query>`: full-text retrieval over the knowledge snapshot
  with domain/source filters.
- `ruststack route <query>`: deterministic skill ranking from trigger
  metadata (same decision as the router table).
- `ruststack scan [--strict]`: heuristic prompt-injection marker scan of
  fetched knowledge, wired into the CI gate.
- Rust snippet syntax validation in `lint` via `rustfmt` (parse-only).
- `ruststack lint [--online]`: local Markdown link checker and code-fence
  validator for authored content.
- `ruststack version-drift --base <lock> [--fail-on-drift]`: SemVer
  compatibility-line drift, wired into the sync workflow as an automatic issue.
- `fetch --report <path>`: Markdown summary appended to `SYNC_LOG.md` only when
  sources changed or failed.
- Context budget: `max_skill_lines` (default 500) enforced by `validate`.
- License column in `references/INDEX.md`.
- `/rust-sync` command adapter for OpenCode and Claude Code.
- Portable `.rust-super-skills/skills/` tree installed for every target, so
  Codex/Gemini/Cursor/Copilot installs are self-sufficient.
- Dioxus full-text documentation source (`llms-full.txt`) so agents do not need
  to leave the pack for server-function details.
- `cargo doc` with `-D warnings` in the quality gate.
- Full initial knowledge corpus: 22 sources, 655 files (5.3 MiB).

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
