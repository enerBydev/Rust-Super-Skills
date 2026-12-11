//! Versioning for the machine-readable reports emitted with `--json`.
//!
//! Every report carries a `schema_version` field. The policy is additive: a
//! new optional field keeps the version; renaming, removing or reinterpreting
//! a field bumps it. Consumers should ignore unknown fields and check the
//! version before depending on newer ones.
//!
//! | Report                  | Where                              | Version |
//! |-------------------------|------------------------------------|---------|
//! | validate                | `ruststack --json validate`        | 1       |
//! | lint                    | `ruststack --json lint`            | 1       |
//! | eval                    | `ruststack --json eval`            | 1       |
//! | metrics aggregate       | `ruststack --json metrics`         | 1       |
//! | metrics log line        | `.ruststack/metrics.jsonl`         | 1 (0 = written before versioning) |

/// Current report schema version.
pub const VERSION: u32 = 1;
