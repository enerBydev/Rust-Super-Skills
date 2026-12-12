//! Versioning for the machine-readable reports emitted with `--json`.
//!
//! Every CLI `--json` output carries a root `schema_version` (added centrally
//! by `emit_json` in `main.rs`): object reports get the field injected and
//! array reports are wrapped as `{ "schema_version": N, "data": [...] }`.
//!
//! | Report            | Where                              | Version |
//! |-------------------|------------------------------------|---------|
//! | any command       | `ruststack --json <command>`       | 1       |
//! | metrics aggregate | `ruststack --json metrics`         | 1 (`{schema_version, data}`) |
//! | metrics log line  | `.ruststack/metrics.jsonl`         | 1 (0 = written before versioning) |

/// Current report schema version.
pub const VERSION: u32 = 1;
