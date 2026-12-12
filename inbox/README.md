# inbox/

Agent feedback that feeds the knowledge loop. Append entries with:

```bash
cargo run -p ruststack -- feedback "axum middleware docs are outdated" --kind outdated
```

Entries are stored as JSONL in `feedback.jsonl` (git-ignored). A curator
triages them into issues, source updates or skill edits.

## Golden answers

The inbox is also the entry point for question → expected-answer pairs that
should become golden evals. There is no real corpus today: `feedback.jsonl` is
local and git-ignored, so nothing is pending import.

When a curated answer exists, append one JSON object per line:

```json
{"id":"axum-auth-middleware","prompt":"Add auth middleware to my axum API","skill":"rust-web","answer":"...","expect_triggers":["axum","middleware"],"expect_reference_terms":["axum"]}
```

Promotion into `evals/golden.toml` stays manual until real entries land: keep
only deterministic cases with at least one expectation, turn the curated
`answer` into `expect_triggers`/`expect_reference_terms` (the golden file
checks metadata, not prose) and rerun `cargo run -p ruststack -- eval`. Never
commit raw feedback; only curated cases belong in the golden file.
