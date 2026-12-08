# Evaluations

`golden.toml` holds deterministic routing checks. They are not LLM
benchmarks: they assert that the skill selected for a prompt exists, that its
frontmatter advertises the expected triggers, and (when a knowledge snapshot is
present) that the expected terms appear in the matching references.

```bash
cargo run -p ruststack -- eval          # human report, exit 1 on failure
cargo run -p ruststack -- eval --json   # machine report
```

A case is reported as `skip` when `expect_reference_terms` is set but the
knowledge snapshot for that domain was not fetched yet. Extend `golden.toml`
whenever a new skill or routing rule is added.
