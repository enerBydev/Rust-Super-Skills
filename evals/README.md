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

`routing-fixtures.json` is the shared parity corpus between the Rust router
(`tools/ruststack/src/route.rs`) and the OpenCode plugin
(`adapters/opencode/plugins/rust-super-skills`). Each case carries a `prompt`
and an `expect` value: a winner skill id, `tie` (two domains share the top
score, so only the router is attached), `router` (router only) or `none` (the
query is not a Rust task, so nothing is attached). The Rust test runs it against
the real skills and the plugin test runs the same cases end-to-end through
`ruststack route --json`.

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
scripts/probe-agents.sh --repeat 3                # median verdict per probe
scripts/probe-agents.sh --isolation bwrap         # run the agent in a sandbox
```

Real runs need the agent CLI on `PATH` plus credentials (`opencode auth login`,
`codex login`, a Claude login/`ANTHROPIC_API_KEY`, the Gemini CLI, `cursor-agent`
or the GitHub Copilot CLI). When a CLI is missing the harness stops with an
actionable message; it never installs a CLI or performs a login. The opencode
model defaults to `opencode/subq-savant-1.4-free`; override it with
`PROBE_MODEL`.

`--repeat N` writes one transcript per run (`<agent>-<probe>-runN.md`), reports
the median verdict, lists runs that disagree with it and consolidates
everything in `summary.md`. With an even number of runs a tie is reported as a
`0.5` median and counts as FAIL (no strict majority).

`--isolation <none|bwrap|firejail|docker>` wraps each agent run in an OS
sandbox. `bwrap` is fully implemented: only the sandbox directory, the system
runtime, the agent binary and its credential directories are visible, and the
real `$HOME` is replaced by a tmpfs. `firejail` uses `--private` and `docker`
runs the agent inside `PROBE_ISOLATION_IMAGE` (default `rust-probe-runner`,
which must contain the agent CLI). A mode the host cannot provide fails with a
clear message instead of silently running unsandboxed. Limitations: network
stays available (the agent needs the LLM API), credentials are mounted
read-only, and the docker image is not built by this harness.

## Real-agent evals (external, non-deterministic)

Probes are the only evals that call a real agent, and they are deliberately
outside CI: they need credentials, network and a model that can change under
you. Treat them as a manual quality signal, never as a merge gate.

Preparation:

- one agent CLI on `PATH` with credentials (see above);
- the `ruststack` binary (the script builds and installs the pack itself);
- for reference-term cases, a fetched snapshot
  (`cargo run -p ruststack -- fetch --source <id>`);
- budget: each probe is one install plus one model call (seconds to minutes),
  and a real run costs tokens.

```bash
scripts/probe-agents.sh --self-test                          # fixtures, no agent
scripts/probe-agents.sh --agent claude --probe async-tokio-select
scripts/probe-agents.sh --repeat 3 --agent codex --probe cross-domain-dioxus-axum --keep
```

Scoring is fixed by the script: every `expect` term must appear, no `forbid`
term may appear, and the answer must contain a `## Routing` section. Because
answers are non-deterministic:

- use `--repeat N` and keep the median verdict (see above);
- record the CLI version and the model (`PROBE_MODEL`);
- keep the transcripts (`reports/probes/<timestamp>/`) when a run fails;
- never mark a backlog item done from a single lucky run;
- a `forbid` hit is a routing bug even when every `expect` term passes.
