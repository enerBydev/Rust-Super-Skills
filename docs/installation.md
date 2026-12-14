# Installation

Two things can be installed: the `ruststack` CLI and the knowledge pack (skills
plus adapters). `ruststack install` materializes the pack; it is idempotent,
verifiable (`--check`) and refuses to overwrite differences unless `--force` is
passed.

## From source

Building needs a C toolchain and CMake: `ureq` 3 uses rustls with the
`aws-lc-rs` backend, and its `aws-lc-sys` build script compiles C code.

```bash
cargo build --workspace
cargo run -p ruststack -- install --target all --dest /tmp/agents
```

## Installer scripts

`install.sh` (Unix) and `install.ps1` (Windows) wrap the whole flow: they build
the release binary (or reuse `--bin`), optionally verify its SHA-256, and run
`ruststack install` with the flags you pass.

```bash
# Unix: build, print the binary hash, install everything into ./agents
./install.sh --target all --dest ./agents

# Pin the binary hash (from a previous run or a release note)
./install.sh --bin target/release/ruststack --sha256 <hex> --target claude

# Show the commands without building or writing anything
./install.sh --dry-run --target opencode --global

# Verify an existing install (exit 1 on drift)
./install.sh --target all --dest ./agents --check
```

```powershell
./install.ps1 -Target all -Dest C:\tmp\agents
./install.ps1 -Bin target\debug\ruststack.exe -Sha256 <hex> -Check
./install.ps1 -DryRun
```

Both scripts accept `--target`, `--dest`, `--global`, `--link`,
`--with-references`, `--with-cli`, `--hooks`, `--max-bundle-bytes`, `--force`,
`--check`, `--bin`, `--sha256` and `--dry-run` (PowerShell: `-Target`,
`-Dest`, ...).
`RUSTSTACK_BIN` and `RUSTSTACK_SHA256` are the environment equivalents of
`--bin`/`--sha256`. Nothing is installed globally unless `--global` is passed,
and the binary is never put on `PATH`; use `--with-cli` to ship it inside the
pack at `.rust-super-skills/bin/`.

## Project-local layout

| Target | Native skill directories | Adapter |
|---|---|---|
| `opencode` | `.opencode/skills/`, `.agents/skills/` | `AGENTS.md` + `.opencode/command/rust-sync.md` + `.opencode/plugins/rust-super-skills/index.js` |
| `claude` | `.claude/skills/` | `CLAUDE.md` + `.claude/commands/rust-sync.md` |
| `codex` | `.agents/skills/` | `AGENTS.md` |
| `gemini` | `.gemini/skills/`, `.agents/skills/` | `GEMINI.md` |
| `cursor` | `.cursor/skills/` | `.cursor/rules/rust-super-skills.mdc` |
| `copilot` | `.github/skills/`, `.agents/skills/` | `.github/copilot-instructions.md` |
| `zed` | `.agents/skills/` | `.rules` |
| `windsurf` | `.devin/skills/` | `.windsurf/rules/rust-super-skills.md` |
| `continue` | – | `.continue/rules/rust-super-skills.md` |
| `aider` | – (always-on `.aider.conf.yml`) | `CONVENTIONS.md` |
| `amp` | `.agents/skills/` | `AGENTS.md` |

`.agents/skills/` is shared by Codex, Gemini CLI, Copilot CLI, Zed, Amp and
OpenCode compatibility; when several targets are installed it is written once
(the install plan de-duplicates by destination path).

The full per-CLI capability matrix (instructions file, native skills
directories, global root, hook mechanism, MCP configuration, verification date
and adapter templates) lives in `adapters/capabilities.toml` and is rendered to
[reference/agents.md](reference/agents.md). Regenerate it with
`ruststack capabilities`; CI runs `ruststack capabilities --check` and fails
when the document drifts from the matrix.

For a global install, adapter references are rewritten by replacing the first
component of the target's first `skills.project` entry (`.opencode`,
`.claude`, ...) with the resolved global root: keep the CLI's own namespace
first in that list.

Matrix paths are `/`-separated on every platform (backslashes are rejected)
and relative to their root unless they start with `~` or `/`. Validation
resolves global roots from the declarations, not from the process environment,
so `ruststack validate` and `ruststack capabilities --check` agree on every
machine; `install --global` still applies `XDG_CONFIG_HOME`,
`CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `COPILOT_HOME` at runtime.

Every install also writes the portable tree
`.rust-super-skills/skills/<skill>/SKILL.md` and
`.rust-super-skills/manifest.json` (pack version, selected targets, whether
references/CLI/link mode were used).

The OpenCode plugin is project-local at
`.opencode/plugins/rust-super-skills/index.js`. On Rust prompts it asks the
`ruststack` CLI (`route --json --stdin`) for the routing decision and attaches
the router plus at most one domain skill; the adapter owns no matching rules of
its own. The CLI is found through `RUSTSTACK_BIN`, `.rust-super-skills/bin`
(installed by `install --with-cli`) or `PATH`. The plugin never rewrites the
prompt and fails open: no attachments when the skill catalog is unavailable,
router only when the CLI is missing or its metadata is broken. Prompts travel
over stdin, and every routing call is bounded by a deadline that escalates
`SIGTERM` to `SIGKILL` and cancels stdout, so a stuck child cannot hang the
prompt.

`route --skill <SKILL.md>` ranks exactly the given documents and ignores
`--root` (no pack is discovered). When several packs share one `skills/`
directory, the plugin passes `--router <id>` so only its own router's
`related` list restricts the domains and foreign routers are ignored.
Without `--skill`, `route` ranks only the pack's `skills/` tree, which does
not contain the root router. The positional form `ruststack route "<query>"`
still puts the query in argv, subject to the OS argument limit (roughly
128 KiB per argument on Linux, a 32 KiB command line on Windows): use
`--stdin` for long prompts.

When the installed CLI predates `--stdin`, the plugin warns once and retries
the positional form for prompts under 32 KiB (the `--router` guard is not
available on such a CLI). Two limits are accepted: a timed-out call kills the
direct child, so grandchildren that inherited stdout are cut off from the pipe
but may outlive it (no portable process-group kill), and a child that exits
before reading stdin can raise `EPIPE`; synchronous write errors are absorbed,
asynchronous stream errors are left to the host.

The routing corpus in `evals/routing-fixtures.json` is shared by the Rust
router test and the plugin's `node --test` suite, so both sides must agree on
every winner, tie and abstention.

## Prompt hooks (`--hooks`)

`install --hooks` merges a prompt hook into each CLI's own settings file so the
agent attaches the router (and at most one domain skill) before answering a
Rust prompt. It is **opt-in**: a plain `install` never writes hook
configuration. The hook command is `ruststack hook <agent>`; it fails open and
never blocks a prompt.

| CLI | Settings file (project) | Settings file (`--global`) | Event |
|---|---|---|---|
| Claude Code | `.claude/settings.json` | `~/.claude/settings.json` | `UserPromptSubmit` |
| Gemini CLI | `.gemini/settings.json` | `~/.gemini/settings.json` | `BeforeAgent` |

Every other target is reported as `[skipped]`: Codex, Copilot, Cursor and the
remaining CLIs have no hook mechanism this pack verified, and OpenCode already
gets its hook from the installed plugin. Copilot's `userPromptSubmitted`
event exists, but command-hook output is dropped by the host, so installing
it would be a no-op. Nothing is guessed: an unverified CLI keeps its files
untouched.

The hook needs an executable `ruststack`: `install --hooks` fails with a
clear error unless `--with-cli` ships the binary
(`.rust-super-skills/bin/ruststack`) or `ruststack` is already on `PATH`.
Arguments are an argv list quoted per platform (POSIX single quotes,
CommandLineToArgvW rules on Windows), never concatenated raw. On Windows
`cmd` still expands `%VAR%` inside quotes; avoid `%` in the install path.

The command also passes `--skills-root <absolute>/.rust-super-skills/skills`,
so the hook routes over the installed skills tree instead of requiring a full
pack checkout (`SKILL.md` plus `sources/sources.toml`). It works from any
working directory and without the references snapshot: references stay
optional, and the router only mentions them conditionally.

Merging never overwrites the file: every user key, unrelated event and
pre-existing hook group is preserved, and a previous entry of ours is replaced
instead of duplicated (identified by `ruststack hook <agent>`, whatever binary
path it used). The JSON is re-serialized only when it changes, so formatting is
normalized but no key is lost, and large integers keep their exact value.
`--check` reports `[missing]` until the entry exists and is a no-op
afterwards. The manifest records `"hooks": true` only when a selected target
actually wired a hook, so checking without `--hooks` produces a hint instead
of a silent pass. To remove a hook, delete the group whose command is
`ruststack hook <agent>` from `hooks.<event>` (leave the rest of the file);
the next `--check` then reports it as missing.

```bash
ruststack install --target claude,gemini --dest /tmp/agents --hooks
ruststack install --target claude,gemini --dest /tmp/agents --hooks --check
```

## Global install (`--global`)

`--global` installs each target into the config directory its CLI loads from
every project. It cannot be combined with `--dest`.

| CLI | Global root | Skills | Instructions |
|---|---|---|---|
| OpenCode | `$XDG_CONFIG_HOME/opencode` (default `~/.config/opencode`) | `skills/` | `AGENTS.md` |
| Claude Code | `$CLAUDE_CONFIG_DIR` (default `~/.claude`) | `skills/` | `CLAUDE.md` |
| Codex | `$CODEX_HOME` (default `~/.codex`) | `~/.agents/skills/` | `AGENTS.md` |
| Gemini CLI | `~/.gemini` | `skills/` | `GEMINI.md` |
| Copilot CLI | `$COPILOT_HOME` (default `~/.copilot`) | `skills/` | `copilot-instructions.md` |
| Cursor | not supported | – | – |

Honest caveats:

- **Cursor** is skipped by `--global` (reported as `[skipped]`): its User Rules
  are edited in the app/account, and global `.mdc` files under `~/.cursor/rules`
  are not loaded. The adapters added for Zed, Windsurf, Continue, Aider and Amp
  are skipped too: their global instruction paths are not verified. Use the
  project-local install for all of them. A target with an unverified global
  root is skipped even when its skills directory is verified.
- The `/rust-sync` command stays project-local: it runs `cargo run -p ruststack`
  against a pack checkout, so it would fail in an unrelated project.
- **Gemini CLI** custom commands must be TOML, so even project installs only
  ship the Markdown command for OpenCode and Claude Code. Its global context
  file is `~/.gemini/GEMINI.md`.
- **Codex** reads user skills from `~/.agents/skills`, not `~/.codex/skills`;
  the global install ships `AGENTS.md` plus the portable tree under `~/.codex`
  and the native skills under `~/.agents/skills` (installed once, shared).
- **Gemini CLI** and **Copilot CLI** read native skills from `skills/` under
  their own global root (`~/.gemini/skills`, `~/.copilot/skills`).
- **Aider** has no skills directory: `install --target aider` merges
  `read: CONVENTIONS.md` into `.aider.conf.yml` so every session loads the
  conventions. An existing file is edited in place: other keys, comments, an
  existing `read` scalar or list are preserved, and a second run changes
  nothing. `--check` reports the file as `[missing]` until the entry exists.
  Aider reads `.aider.conf.yml` only: `.aider.conf.yaml` is not a supported
  config name and is left untouched.
- Each CLI global root gets its own `.rust-super-skills/` tree (portable
  skills, manifest, optional CLI and references), and adapter references are
  rewritten to absolute paths under that root so they resolve outside a project
  checkout. A shared native skills root (`~/.agents/skills`) gets only the
  skill files, so different target selections can share it without conflicting.
  `--with-references` and `--with-cli` therefore duplicate the snapshot/binary
  into every selected root.

```bash
ruststack install --target all --global
ruststack install --target all --global --check   # exit 0 when every root matches
```

## Link mode (`--link`, Unix only)

Instead of copying, `--link` creates symlinks from the destination to the
canonical source files in the pack (stable absolute targets). The default
remains copies.

```bash
ruststack install --target all --dest /tmp/agents --link --force
ruststack install --target all --dest /tmp/agents --link --check
```

`--check` distinguishes valid links (`ok`), broken links (`[conflict] ... (broken
link)`), links to another target (`link target differs`) and regular files
(`not a symlink`). The manifest records `"link": true`, so checking with the
wrong flag produces a hint. A broken link is healed by re-running without
`--force`; replacing a drifted file or a link to another target still needs it.
Windows is rejected up front: symlinks there need developer mode, so use the
default copy mode.

## Docker

```bash
docker build -t rust-super-skills .
docker run --rm rust-super-skills validate
docker run --rm -v "$PWD:/work" rust-super-skills install --target all --dest /work
```

The image bakes `ruststack` and the pack into `/opt/rust-super-skills`. The
default (last) stage is `runtime`; the `dev` stage used by
`.devcontainer/devcontainer.json` adds the Rust toolchain, rustfmt and clippy:

```bash
docker build --target dev -t rust-super-skills:dev .
```

## Verification recipe

```bash
ruststack install --target all --dest /tmp/agents --force
ruststack install --target all --dest /tmp/agents --check   # exit 0
printf 'drift' >> /tmp/agents/AGENTS.md
ruststack install --target all --dest /tmp/agents --check   # exit 1, [conflict] AGENTS.md
```
