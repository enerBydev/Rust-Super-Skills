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
agent non-interactively and scores the transcript by **activation evidence**,
strongest first:

| Level | Evidence | Source |
|---|---|---|
| 3 `attach` | the host attached a skill, or the agent called the `skill` tool with an expected id | trace, or `.probe/activations.jsonl` sentinel |
| 2 `mcp` | the agent called the MCP tools `get_skill` / `route_and_load` | trace or sentinel |
| 1 `rule` | the routing rule for the expected skill is present in the sandbox context | installed adapter files, never the answer |
| 0 `mention` | the expected terms only appear in the answer text | answer |
| -1 `none` | nothing found | |

Evidence is read only from structural sources: a JSON tool-call event in the
agent trace before the answer's `## Routing` marker (a tool-event marker, a
`skill`/`get_skill`/`route_and_load` tool name and the id in its argument
payload) or the sentinel file. With `jq` installed the trace line is parsed as
JSON, so Codex-style string-encoded arguments are decoded and ids are matched
as whole tokens (`rust-webassembly` does not evidence `rust-web`); without
`jq` only flat object arguments are read. Text-output CLIs emit no JSON
events, so they cannot evidence attach/mcp without a sentinel. Free text from the
model - "I loaded rust-async", `[skill] rust-async`, "I will NOT call
`get_skill`" - never counts, even when it sits inside a JSON text event. The
sentinel is a plain-text file with one record per line:

```text
attach skill <skill-id>
mcp <tool> <skill-id>
```

Hooks and MCP stubs can append to it. The stock OpenCode plugin does not write
it, so the `hook` arm is only deterministic when the trace exposes the tool
call or when the hook writes the sentinel.

A positive probe passes only with evidence >= 2: the skill must actually have
been loaded. Mentioning a skill in the answer is never success. `expect` terms
that name an installed skill are the ids that must be evidenced; every
`expect` term must still appear in the answer, no `forbid` term may appear in
the answer, and the answer must contain a `## Routing` section. `forbid` is
checked from `## Routing` onward, so a skill merely listed in the agent trace
does not trip it.

A probe with an empty `expect` list is a **negative probe**: it passes only
when no skill was attached at all (0 attachments), e.g. the non-Rust
`no-match-python` probe.

```bash
scripts/probe-agents.sh --dry-run                 # print commands only
scripts/probe-agents.sh --dry-run --agent all     # the whole matrix (antigravity only when installed)
scripts/probe-agents.sh --self-test               # fixtures, no agents
scripts/probe-agents.sh --e2e                     # stub end-to-end, no agent
scripts/probe-agents.sh --agent codex --probe async-tokio-select
scripts/probe-agents.sh --agent claude --keep     # keep sandboxes for inspection
scripts/probe-agents.sh --repeat 3                # n, median, range, Wilson 95%
scripts/probe-agents.sh --isolation bwrap         # run the agent in a sandbox
```

Supported agents: `opencode`, `codex`, `claude`, `gemini`, `cursor`,
`copilot`, `zed`, `windsurf`, `continue`, `aider`, `amp`, plus `antigravity`
only when its CLI exists on `PATH`. The invocations for the CLIs that do not
ship a stable non-interactive contract (zed, windsurf, continue, aider, amp)
are best effort: `agent_command` in the script is the single place to adjust
them. Real runs need the CLI on `PATH` plus credentials; when a CLI is missing
the harness stops with an actionable message and never installs a CLI or
performs a login. The opencode model defaults to
`opencode/subq-savant-1.4-free`; override it with `PROBE_MODEL`.

### Arms

`--arm <baseline|hook|mcp|rule>` (repeatable) selects what is installed in the
sandbox:

- `baseline`: skills only; adapter rules, the router skill and host hooks are
  removed.
- `rule` (default): adapter rules kept, host hook removed.
- `hook`: the OpenCode plugin hook kept, adapter rules removed (only
  `opencode` supports this arm).
- `mcp`: an MCP server configured, adapter rules and host hooks removed. The
  harness writes a stub MCP server (`.probe/mcp-stub.sh`) that exposes
  `get_skill`/`route_and_load` and records calls in
  `.probe/activations.jsonl`. Supported for `opencode`, `claude`, `codex`,
  `gemini` and `cursor`.

Every arm is scored the same way, so `--arm baseline --arm hook` is a paired
experiment: for each probe and repeat the harness compares the two arms and
runs an exact McNemar test on the discordant pairs: five printed decimals and
an exact 0.05 decision up to 60 discordant pairs; above that the harness uses
awk doubles when available and reports the p-value as unavailable otherwise
(never a misleading `1.000`/`0.000`).

### Statistics and reports

`--repeat N` (decimal, `008` is 8, capped at 100000) runs every probe N times
per arm and writes one transcript per run (`<agent>-<probe>-<arm>-runN.md`). For every probe/arm the report includes
`n`, the number of passes, the median, the range and the 95% Wilson score
interval, computed with integer fixed-point arithmetic so the harness keeps no
new dependency. Bounds are floored to three decimals on both ends (e.g.
1500/3000 -> `0.482 0.517`) and the square root is scaled adaptively, so large
n cannot overflow int64 up to n ~ 245000 (the intermediate B is still formed
in int64); aggregate more runs in ruststack if you need more. With an even number of runs a tie is a `0.5` median and counts
as FAIL (no strict majority). `summary.md` and `summary.json` (agent, CLI
version, model, arms, per-probe stats, totals, McNemar comparisons and the
negative-probe attachment counts) are written to
`reports/probes/<timestamp>/`; `--json` prints the same JSON to stdout.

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
- budget: each probe is one install plus one model call per run (seconds to
  minutes), and a real run costs tokens.

```bash
scripts/probe-agents.sh --self-test                          # fixtures, no agent
scripts/probe-agents.sh --agent claude --probe async-tokio-select
scripts/probe-agents.sh --repeat 3 --agent codex --probe cross-domain-dioxus-axum --keep
scripts/probe-agents.sh --arm baseline --arm hook --repeat 3  # paired comparison
```

Because answers are non-deterministic:

- use `--repeat N` and keep the median verdict (see above);
- record the CLI version and the model (`PROBE_MODEL`), both included in
  `summary.json`;
- keep the transcripts (`reports/probes/<timestamp>/`) when a run fails;
- never mark a backlog item done from a single lucky run;
- a `forbid` hit is a routing bug even when every `expect` term passes;
- an `attach` hit for the wrong skill is a routing bug too.
