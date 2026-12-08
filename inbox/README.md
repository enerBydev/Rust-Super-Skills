# inbox/

Agent feedback that feeds the knowledge loop. Append entries with:

```bash
cargo run -p ruststack -- feedback "axum middleware docs are outdated" --kind outdated
```

Entries are stored as JSONL in `feedback.jsonl` (git-ignored). A curator
triages them into issues, source updates or skill edits.
