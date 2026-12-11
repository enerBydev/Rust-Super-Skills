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

## Agent routing probes

`probes/*.md` are end-to-end checks for real agent CLIs. Each probe carries
simple frontmatter and a prompt:

```markdown
---
expect: dioxus, rust-web
forbid: rust-data
---
<prompt>
```

`scripts/probe-agents.sh` installs the pack into a throwaway sandbox, runs the
agent non-interactively and scores the transcript: every `expect` term must
appear (case-insensitive), no `forbid` term may appear, and the answer must
contain a `## Routing` section. Transcripts land in
`reports/probes/<timestamp>/` (gitignored).

```bash
scripts/probe-agents.sh --dry-run                 # print commands only
scripts/probe-agents.sh --self-test               # fixtures, no agents
scripts/probe-agents.sh --agent codex --probe async-tokio-select
scripts/probe-agents.sh --agent claude --keep     # keep sandboxes for inspection
```

Real runs need the agent CLI on `PATH` plus credentials (`opencode auth login`,
`codex login`, or a Claude login/`ANTHROPIC_API_KEY`). The opencode model
defaults to `opencode/subq-savant-1.4-free`; override it with `PROBE_MODEL`.
