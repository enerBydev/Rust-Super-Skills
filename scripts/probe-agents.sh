#!/usr/bin/env bash
# Multi-agent probe harness.
#
# Installs the knowledge pack into a throwaway sandbox, runs one agent per
# probe and scores the transcript from the probe's frontmatter:
#   expect: comma-separated terms that must appear (case-insensitive)
#   forbid: comma-separated terms that must not appear
# A probe passes when every `expect` term is present, no `forbid` term is
# present and the transcript contains a `## Routing` section.
#
# `--repeat N` runs every probe N times and reports the median verdict plus the
# runs that disagree with it. `--isolation <mode>` wraps each agent run in an
# OS sandbox (bwrap, firejail or docker) when the host supports it.
#
# Known block (backlog A1): the hosted gateway currently maps every MODEL_MAP
# entry to end-of-life models, so an opencode probe can fail even when the pack
# and the harness are correct. That is an external gateway problem, not a bug
# to work around here.
#
# Real agent runs need the matching CLI on PATH and credentials:
#   opencode: `opencode auth login`   (model override: PROBE_MODEL=...)
#   codex:    `codex login`
#   claude:   `claude` login or ANTHROPIC_API_KEY
#   gemini:   Gemini CLI login (GEMINI.md adapter)
#   cursor:   Cursor CLI (`cursor-agent`) login (.cursor adapter)
#   copilot:  GitHub Copilot CLI (`copilot`) login (copilot adapter)
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "$0")/.." && pwd)
probes_dir="$repo_root/evals/probes"
reports_root="$repo_root/reports/probes"

agent="opencode"
probe_names=()
dry_run=0
keep=0
self_test=0
repeat=1
isolation="none"
current_sandbox=""
report_dir=""
summary_lines=()
failed_probes=0
self_test_failed=0

usage() {
    cat <<'EOF'
Usage: scripts/probe-agents.sh [options]

Install the knowledge pack into a temporary sandbox, run an agent on each
probe and score the transcript.

Options:
  --agent <name>   opencode (default), codex, claude, gemini, cursor or copilot
  --probe <name>   Probe to run (repeatable; default: all evals/probes/*.md)
  --repeat <n>     Run every probe n times and report the median verdict (default: 1)
  --isolation <m>  none (default), bwrap, firejail or docker. The agent then runs
                   inside that sandbox; unsupported modes fail with a clear message
  --dry-run        Print the commands without creating sandboxes or running agents
  --keep           Keep each sandbox after the probe finishes
  --self-test      Exercise frontmatter parsing, scoring, median and isolation
  -h, --help       Show this help

Environment:
  PROBE_MODEL      opencode model (default: opencode/subq-savant-1.4-free)
  PROBE_ISOLATION_IMAGE
                   docker image used by --isolation docker (default: rust-probe-runner)

Probe format (evals/probes/<name>.md):

  ---
  expect: dioxus, rust-web
  forbid: rust-data
  ---
  <prompt>

Transcripts are written to reports/probes/<timestamp>/<agent>-<probe>.md.

Examples:
  scripts/probe-agents.sh --dry-run
  scripts/probe-agents.sh --agent codex --probe cross-domain-dioxus-axum
  PROBE_MODEL=opencode/other-model scripts/probe-agents.sh --keep
EOF
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 2
}

cleanup() {
    if [ -n "$current_sandbox" ] && [ "$keep" -eq 0 ]; then
        rm -rf "$current_sandbox"
    fi
}
trap cleanup EXIT

trim() {
    local s=$1
    s=${s#"${s%%[![:space:]]*}"}
    s=${s%"${s##*[![:space:]]}"}
    printf '%s' "$s"
}

shell_quote() {
    local s=$1
    s=${s//\'/\'\\\'\'}
    printf "'%s'" "$s"
}

# Parse a probe file into PROBE_EXPECT, PROBE_FORBID and PROBE_PROMPT.
parse_probe() {
    local file=$1 line in_fm=0 fm_done=0
    PROBE_EXPECT=""
    PROBE_FORBID=""
    PROBE_PROMPT=""
    if [ "$(head -n 1 "$file")" != "---" ]; then
        die "$file: probe must start with a --- frontmatter block"
    fi
    while IFS= read -r line || [ -n "$line" ]; do
        if [ "$fm_done" -eq 0 ]; then
            if [ "$line" = "---" ]; then
                if [ "$in_fm" -eq 0 ]; then
                    in_fm=1
                else
                    fm_done=1
                fi
                continue
            fi
            if [ "$in_fm" -eq 1 ]; then
                case "$line" in
                    expect:*) PROBE_EXPECT=$(trim "${line#expect:}") ;;
                    forbid:*) PROBE_FORBID=$(trim "${line#forbid:}") ;;
                esac
            fi
        else
            PROBE_PROMPT="$PROBE_PROMPT$line
"
        fi
    done <"$file"
    if [ "$fm_done" -ne 1 ]; then
        die "$file: missing closing --- for the frontmatter block"
    fi
    PROBE_PROMPT=${PROBE_PROMPT%$'\n'}
}

# Score one transcript. Prints the failure reason and returns 1 on failure.
score_probe() {
    local transcript=$1 expect_raw=$2 forbid_raw=$3
    local term failure=""
    if ! grep -q -F -- '## Routing' "$transcript"; then
        failure="missing '## Routing'"
    fi
    while IFS= read -r term; do
        term=$(trim "$term")
        [ -n "$term" ] || continue
        if ! grep -qi -F -- "$term" "$transcript"; then
            failure="${failure:+$failure; }missing expect '$term'"
        fi
    done <<<"$(printf '%s' "$expect_raw" | tr ',' '\n')"
    while IFS= read -r term; do
        term=$(trim "$term")
        [ -n "$term" ] || continue
        if grep -qi -F -- "$term" "$transcript"; then
            failure="${failure:+$failure; }found forbid '$term'"
        fi
    done <<<"$(printf '%s' "$forbid_raw" | tr ',' '\n')"
    if [ -n "$failure" ]; then
        printf '%s' "$failure"
        return 1
    fi
    return 0
}

# Build the agent invocation for the selected agent in AGENT_CMD.
agent_command() {
    local prompt=$1 sandbox=$2
    case "$agent" in
        opencode)
            AGENT_CMD=(opencode run --model "${PROBE_MODEL:-opencode/subq-savant-1.4-free}" --auto "$prompt")
            ;;
        codex)
            AGENT_CMD=(codex exec -s read-only -C "$sandbox" --skip-git-repo-check "$prompt")
            ;;
        claude)
            AGENT_CMD=(claude -p "$prompt" --allowedTools "Read,Glob,Grep")
            ;;
        gemini)
            AGENT_CMD=(gemini -p "$prompt")
            ;;
        cursor)
            AGENT_CMD=(cursor-agent -p "$prompt")
            ;;
        copilot)
            AGENT_CMD=(copilot -p "$prompt")
            ;;
    esac
}

# Binary that provides the selected agent CLI (cursor ships `cursor-agent`).
agent_bin() {
    case "$agent" in
        cursor) printf 'cursor-agent' ;;
        *) printf '%s' "$agent" ;;
    esac
}

# Actionable hint shown when the selected agent CLI is not available.
agent_hint() {
    case "$agent" in
        opencode) printf 'install OpenCode and run opencode auth login' ;;
        codex) printf 'install the Codex CLI and run codex login' ;;
        claude) printf 'install Claude Code and log in, or set ANTHROPIC_API_KEY' ;;
        gemini) printf 'install the Gemini CLI and authenticate; this harness never installs or logs in for you' ;;
        cursor) printf 'install the Cursor CLI (cursor-agent) and authenticate; the IDE alone cannot run a probe' ;;
        copilot) printf 'install the GitHub Copilot CLI (copilot) and authenticate; this harness never installs or logs in for you' ;;
    esac
}

# Median of a list of numbers. For an even count of differing middle values it
# prints `<lower>.5` so the caller can report a split verdict honestly.
median_of() {
    local n a b
    local -a sorted
    [ $# -gt 0 ] || {
        printf '0'
        return
    }
    mapfile -t sorted < <(printf '%s\n' "$@" | sort -n)
    n=${#sorted[@]}
    if [ $((n % 2)) -eq 1 ]; then
        printf '%s' "${sorted[$((n / 2))]}"
        return
    fi
    a=${sorted[$((n / 2 - 1))]}
    b=${sorted[$((n / 2))]}
    if [ "$a" = "$b" ]; then
        printf '%s' "$a"
    else
        printf '%s.5' "$a"
    fi
}

# Median verdict of 1/0 run scores: PASS only with a strict majority.
median_verdict() {
    local passes=0 total=$#
    local score
    for score in "$@"; do
        passes=$((passes + score))
    done
    if [ $((passes * 2)) -gt "$total" ]; then
        printf 'PASS'
    else
        printf 'FAIL'
    fi
}

# Whether the host can provide the requested isolation mode.
isolation_available() {
    case "$1" in
        none) return 0 ;;
        bwrap) command -v bwrap >/dev/null 2>&1 ;;
        firejail) command -v firejail >/dev/null 2>&1 ;;
        docker) command -v docker >/dev/null 2>&1 ;;
        *) return 1 ;;
    esac
}

isolation_hint() {
    case "$1" in
        bwrap) printf "isolation 'bwrap' not supported here: install bubblewrap to use it" ;;
        firejail) printf "isolation 'firejail' not supported here: install firejail to use it" ;;
        docker) printf "isolation 'docker' not supported here: install Docker to use it" ;;
        *) printf "unknown isolation mode: %s (use: none, bwrap, firejail, docker)" "$1" ;;
    esac
}

# Bind the top-level directory under $HOME that owns a path (for example
# ~/.nvm for a node-installed CLI), read-only, unless it is already bound.
bwrap_bind_home_prefix() {
    local path=$1 rest prefix
    case "$path" in
        "$HOME"/*) ;;
        *) return ;;
    esac
    [ "$path" != "$HOME" ] || return
    rest=${path#"$HOME"/}
    prefix="$HOME/${rest%%/*}"
    [ -e "$prefix" ] || return
    if [[ " ${BWRAP_BOUND_DIRS[*]-} " != *" $prefix "* ]]; then
        BWRAP_ARGS+=(--ro-bind "$prefix" "$prefix")
        BWRAP_BOUND_DIRS+=("$prefix")
    fi
}

# Append read-only binds for the agent binary and credentials to BWRAP_ARGS so
# the sandbox can still authenticate without exposing the rest of $HOME.
bwrap_agent_binds() {
    local bin real rel
    local -a candidates=()
    bin=$(command -v "$(agent_bin)" 2>/dev/null || true)
    if [ -n "$bin" ]; then
        real=$(readlink -f "$bin")
        bwrap_bind_home_prefix "$bin"
        bwrap_bind_home_prefix "$real"
    fi
    case "$agent" in
        opencode) candidates=(.config/opencode .local/share/opencode .cache/opencode) ;;
        codex) candidates=(.codex) ;;
        claude) candidates=(.claude .config/claude) ;;
        gemini) candidates=(.gemini .config/gemini) ;;
        cursor) candidates=(.cursor .config/cursor) ;;
        copilot) candidates=(.copilot .config/github-copilot) ;;
        *) candidates=() ;;
    esac
    for rel in "${candidates[@]}"; do
        if [ -e "$HOME/$rel" ]; then
            BWRAP_ARGS+=(--ro-bind "$HOME/$rel" "$HOME/$rel")
        fi
    done
}

# Build the command that runs AGENT_CMD inside the selected isolation in
# RUN_CMD. `none` is a pass-through; unsupported modes are rejected by the
# caller before this point.
isolation_command() {
    local sandbox=$1 dir target
    case "$isolation" in
        none)
            RUN_CMD=("${AGENT_CMD[@]}")
            ;;
        bwrap)
            BWRAP_ARGS=(
                --ro-bind /usr /usr
                --ro-bind /etc /etc
                --proc /proc
                --dev /dev
                --tmpfs /tmp
                --tmpfs "$HOME"
                --bind "$sandbox" "$sandbox"
                --chdir "$sandbox"
                --unshare-pid
                --die-with-parent
                --new-session
            )
            BWRAP_BOUND_DIRS=()
            # Compatibility symlinks (/bin -> usr/bin, ...) or real directories.
            for dir in /bin /sbin /lib /lib32 /lib64; do
                [ -e "$dir" ] || continue
                if [ -L "$dir" ]; then
                    target=$(readlink "$dir")
                    BWRAP_ARGS+=(--symlink "$target" "$dir")
                else
                    BWRAP_ARGS+=(--ro-bind "$dir" "$dir")
                fi
            done
            # DNS may live behind /run (systemd-resolved); expose only that.
            if [ -e /run/systemd/resolve ]; then
                BWRAP_ARGS+=(--ro-bind /run/systemd/resolve /run/systemd/resolve)
            fi
            bwrap_agent_binds
            RUN_CMD=(bwrap "${BWRAP_ARGS[@]}" -- "${AGENT_CMD[@]}")
            ;;
        firejail)
            # --private replaces $HOME with a fresh directory, so the agent
            # cannot read the real home; the sandbox stays visible as the cwd.
            RUN_CMD=(firejail --quiet --private="$sandbox" -- "${AGENT_CMD[@]}")
            ;;
        docker)
            RUN_CMD=(docker run --rm --init -v "$sandbox:/work" -w /work
                "${PROBE_ISOLATION_IMAGE:-rust-probe-runner}" "${AGENT_CMD[@]}")
            ;;
    esac
}

render_command() {
    local word out=""
    for word in "${RUN_CMD[@]}"; do
        out="$out $(shell_quote "$word")"
    done
    printf '%s' "${out# }"
}

print_dry_run() {
    local file=$1 name=$2 run
    parse_probe "$file"
    printf '# probe: %s (agent: %s, repeat: %s, isolation: %s)\n' \
        "$name" "$agent" "$repeat" "$isolation"
    printf 'cargo run -q -p ruststack -- install --target all --dest %s --force --with-references\n' "$(shell_quote '<sandbox>')"
    agent_command "$PROBE_PROMPT" '<sandbox>'
    isolation_command '<sandbox>'
    for ((run = 1; run <= repeat; run++)); do
        printf '# run %s/%s\n' "$run" "$repeat"
        printf '(cd %s && %s)\n' "$(shell_quote '<sandbox>')" "$(render_command)"
    done
    printf '\n'
}

run_probe() {
    local file=$1 name=$2
    local sandbox transcript install_log rc=0 reason run suffix median verdict passes=0 score i
    local -a run_scores=() run_reasons=() discrepant=()
    parse_probe "$file"

    sandbox=$(mktemp -d "${TMPDIR:-/tmp}/rust-probe.XXXXXX")
    current_sandbox=$sandbox
    printf 'probe %s (%s): sandbox %s\n' "$name" "$agent" "$sandbox" >&2

    install_log="$sandbox/.install.log"
    if ! (cd "$repo_root" && cargo run -q -p ruststack -- install --target all --dest "$sandbox" --force --with-references) >"$install_log" 2>&1; then
        printf 'install failed for probe %s:\n' "$name" >&2
        cat "$install_log" >&2
        summary_lines+=("FAIL $name: install failed")
        failed_probes=$((failed_probes + 1))
        if [ "$keep" -eq 1 ]; then
            printf 'kept sandbox: %s\n' "$sandbox" >&2
        else
            rm -rf "$sandbox"
        fi
        current_sandbox=""
        return 0
    fi

    for ((run = 1; run <= repeat; run++)); do
        agent_command "$PROBE_PROMPT" "$sandbox"
        isolation_command "$sandbox"
        if [ "$repeat" -eq 1 ]; then
            suffix=""
        else
            suffix="-run$run"
        fi
        transcript="$report_dir/$agent-$name$suffix.md"
        if (cd "$sandbox" && "${RUN_CMD[@]}") >"$transcript" 2>&1; then
            rc=0
        else
            rc=$?
        fi
        printf '\n[exit code: %s]\n' "$rc" >>"$transcript"

        if reason=$(score_probe "$transcript" "$PROBE_EXPECT" "$PROBE_FORBID"); then
            run_scores+=(1)
            run_reasons+=("")
            printf 'run %s/%s PASS %s\n' "$run" "$repeat" "$name" >&2
        else
            run_scores+=(0)
            run_reasons+=("$reason")
            printf 'run %s/%s FAIL %s: %s\n' "$run" "$repeat" "$name" "$reason" >&2
        fi
        if [ "$rc" -ne 0 ]; then
            printf 'note: agent exited %s for probe %s run %s (transcript kept)\n' "$rc" "$name" "$run" >&2
        fi
    done

    median=$(median_of "${run_scores[@]}")
    verdict=$(median_verdict "${run_scores[@]}")
    for score in "${run_scores[@]}"; do
        passes=$((passes + score))
    done
    for ((i = 0; i < repeat; i++)); do
        if [ "$verdict" = PASS ] && [ "${run_scores[$i]}" -eq 0 ]; then
            discrepant+=("run $((i + 1)) FAIL (${run_reasons[$i]})")
        elif [ "$verdict" = FAIL ] && [ "${run_scores[$i]}" -eq 1 ]; then
            discrepant+=("run $((i + 1)) PASS")
        fi
    done

    if [ "$verdict" = PASS ]; then
        summary_lines+=("PASS $name: median $verdict ($passes/$repeat runs, score $median)")
        printf 'PASS %s: median %s (%s/%s runs)\n' "$name" "$verdict" "$passes" "$repeat" >&2
    else
        reason=""
        for i in "${run_reasons[@]}"; do
            if [ -n "$i" ]; then
                reason=$i
                break
            fi
        done
        summary_lines+=("FAIL $name: median $verdict ($passes/$repeat runs, score $median)${reason:+: $reason}")
        failed_probes=$((failed_probes + 1))
        printf 'FAIL %s: median %s (%s/%s runs)%s\n' "$name" "$verdict" "$passes" "$repeat" "${reason:+: $reason}" >&2
    fi
    if [ ${#discrepant[@]} -gt 0 ]; then
        summary_lines+=("discrepant $name: ${discrepant[*]}")
        printf 'discrepant %s: %s\n' "$name" "${discrepant[*]}" >&2
    fi

    if [ "$keep" -eq 1 ]; then
        printf 'kept sandbox: %s\n' "$sandbox" >&2
    else
        rm -rf "$sandbox"
    fi
    current_sandbox=""
}

check_score() {
    local desc=$1 want=$2 transcript=$3 expect_raw=$4 forbid_raw=$5 got reason
    if reason=$(score_probe "$transcript" "$expect_raw" "$forbid_raw"); then
        got=0
    else
        got=$?
    fi
    if [ "$got" -eq "$want" ]; then
        printf 'selftest ok: %s\n' "$desc"
    else
        printf 'selftest FAIL: %s (exit %s, want %s, reason: %s)\n' "$desc" "$got" "$want" "$reason" >&2
        self_test_failed=1
    fi
}

check_eq() {
    local desc=$1 got=$2 want=$3
    if [ "$got" = "$want" ]; then
        printf 'selftest ok: %s\n' "$desc"
    else
        printf 'selftest FAIL: %s (got %s, want %s)\n' "$desc" "$got" "$want" >&2
        self_test_failed=1
    fi
}

# Prove with the real bwrap wrapper that a process cannot read a file outside
# the sandbox. Skipped (not failed) when bubblewrap is unavailable.
run_isolation_self_test() {
    local tmp sandbox
    if ! isolation_available bwrap; then
        printf 'selftest skip: bwrap not available for the isolation check\n'
        return
    fi
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/probe-isolation.XXXXXX")
    sandbox="$tmp/sandbox"
    mkdir -p "$sandbox"
    printf 'inside\n' >"$sandbox/inside.txt"
    printf 'outside\n' >"$tmp/outside.txt"

    local saved_agent=$agent saved_isolation=$isolation
    cat >"$sandbox/probe.sh" <<'EOF'
#!/bin/sh
cat inside.txt || exit 1
if cat "$1" 2>/dev/null; then
    exit 1
fi
EOF
    agent=stub
    isolation=bwrap
    AGENT_CMD=(sh probe.sh "$tmp/outside.txt")
    isolation_command "$sandbox"
    if (cd "$sandbox" && "${RUN_CMD[@]}") >/dev/null 2>&1; then
        printf 'selftest ok: bwrap hides files outside the sandbox\n'
    else
        printf 'selftest FAIL: bwrap isolation could not hide the outside file\n' >&2
        self_test_failed=1
    fi
    agent=$saved_agent
    isolation=$saved_isolation
    rm -rf "$tmp"
}

run_self_test() {
    local tmp
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/probe-selftest.XXXXXX")

    cat >"$tmp/probe.md" <<'EOF'
---
expect: dioxus, rust-web
forbid: rust-data
---
Prompt body.
EOF
    parse_probe "$tmp/probe.md"
    check_eq "frontmatter expect" "$PROBE_EXPECT" "dioxus, rust-web"
    check_eq "frontmatter forbid" "$PROBE_FORBID" "rust-data"
    check_eq "frontmatter prompt" "$PROBE_PROMPT" "Prompt body."

    cat >"$tmp/pass.md" <<'EOF'
## Routing
Loaded dioxus and rust-web.
EOF
    cat >"$tmp/no-routing.md" <<'EOF'
Loaded dioxus and rust-web.
EOF

    check_score "all expect present, no forbid" 0 "$tmp/pass.md" "dioxus, rust-web" "rust-data"
    check_score "case-insensitive matching" 0 "$tmp/pass.md" "DIOXUS, Rust-Web" ""
    check_score "missing expect term" 1 "$tmp/pass.md" "dioxus, tokio" ""
    check_score "forbidden term present" 1 "$tmp/pass.md" "" "rust-web"
    check_score "missing Routing section" 1 "$tmp/no-routing.md" "" ""
    check_score "empty expect and forbid" 0 "$tmp/pass.md" "" ""
    check_score "empty lists still require Routing" 1 "$tmp/no-routing.md" "" ""

    check_eq "median odd majority" "$(median_of 0 1 1)" "1"
    check_eq "median odd unanimous" "$(median_of 1 1 1)" "1"
    check_eq "median even split" "$(median_of 1 0)" "0.5"
    check_eq "median even agreement" "$(median_of 1 1 0 0)" "0.5"
    check_eq "median verdict majority" "$(median_verdict 1 1 0)" "PASS"
    check_eq "median verdict tie fails" "$(median_verdict 1 0)" "FAIL"
    check_eq "median verdict minority" "$(median_verdict 1 0 0)" "FAIL"
    check_eq "isolation none always available" "$(isolation_available none && printf yes)" "yes"

    rm -rf "$tmp"
    run_isolation_self_test
    if [ "$self_test_failed" -ne 0 ]; then
        printf 'selftest: FAILED\n' >&2
        exit 1
    fi
    printf 'selftest: OK\n'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --agent)
            [ $# -ge 2 ] || die "--agent needs a value"
            agent=$2
            shift 2
            ;;
        --probe)
            [ $# -ge 2 ] || die "--probe needs a value"
            probe_names+=("$2")
            shift 2
            ;;
        --repeat)
            [ $# -ge 2 ] || die "--repeat needs a value"
            case "$2" in
                '' | *[!0-9]*) die "--repeat needs a positive integer, got: $2" ;;
            esac
            [ "$2" -ge 1 ] || die "--repeat needs a positive integer, got: $2"
            repeat=$2
            shift 2
            ;;
        --isolation)
            [ $# -ge 2 ] || die "--isolation needs a value"
            isolation=$2
            shift 2
            ;;
        --dry-run)
            dry_run=1
            shift
            ;;
        --keep)
            keep=1
            shift
            ;;
        --self-test)
            self_test=1
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (see --help)"
            ;;
    esac
done

case "$agent" in
    opencode | codex | claude | gemini | cursor | copilot) ;;
    *) die "unknown agent: $agent (use: opencode, codex, claude, gemini, cursor, copilot)" ;;
esac

case "$isolation" in
    none | bwrap | firejail | docker) ;;
    *) die "$(isolation_hint "$isolation")" ;;
esac
if ! isolation_available "$isolation"; then
    die "$(isolation_hint "$isolation")"
fi

if [ "$self_test" -eq 1 ]; then
    run_self_test
    exit 0
fi

shopt -s nullglob
if [ ${#probe_names[@]} -eq 0 ]; then
    probe_files=("$probes_dir"/*.md)
else
    probe_files=()
    for name in "${probe_names[@]}"; do
        case "$name" in
            *.md) probe_files+=("$probes_dir/$name") ;;
            *) probe_files+=("$probes_dir/$name.md") ;;
        esac
    done
fi
shopt -u nullglob

if [ ${#probe_files[@]} -eq 0 ]; then
    die "no probes found under $probes_dir"
fi
for file in "${probe_files[@]}"; do
    [ -f "$file" ] || die "probe not found: $file"
done

if [ "$dry_run" -eq 0 ]; then
    timestamp=$(date '+%Y%m%d-%H%M%S')
    report_dir="$reports_root/$timestamp"
    mkdir -p "$report_dir"
    bin=$(agent_bin)
    if ! command -v "$bin" >/dev/null 2>&1; then
        die "agent CLI not available: $bin not found on PATH; $(agent_hint)"
    fi
fi

for file in "${probe_files[@]}"; do
    name=$(basename "$file" .md)
    if [ "$dry_run" -eq 1 ]; then
        print_dry_run "$file" "$name"
    else
        run_probe "$file" "$name"
    fi
done

if [ "$dry_run" -eq 1 ]; then
    exit 0
fi

printf '\n== probe summary (%s) ==\n' "$agent"
for line in "${summary_lines[@]}"; do
    printf '%s\n' "$line"
done
{
    printf '# Probe summary\n\n'
    printf -- '- agent: %s\n' "$agent"
    printf -- '- repeat: %s\n' "$repeat"
    printf -- '- isolation: %s\n\n' "$isolation"
    for line in "${summary_lines[@]}"; do
        printf -- '- %s\n' "$line"
    done
} >"$report_dir/summary.md"
printf 'transcripts: %s\n' "$report_dir"
printf 'summary: %s/summary.md\n' "$report_dir"

if [ "$failed_probes" -ne 0 ]; then
    printf 'result: %s probe(s) failed\n' "$failed_probes" >&2
    exit 1
fi
printf 'result: all probes passed\n'
