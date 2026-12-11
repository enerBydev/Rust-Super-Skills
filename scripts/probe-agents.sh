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
# Real agent runs need the matching CLI on PATH and credentials:
#   opencode: `opencode auth login`   (model override: PROBE_MODEL=...)
#   codex:    `codex login`
#   claude:   `claude` login or ANTHROPIC_API_KEY
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "$0")/.." && pwd)
probes_dir="$repo_root/evals/probes"
reports_root="$repo_root/reports/probes"

agent="opencode"
probe_names=()
dry_run=0
keep=0
self_test=0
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
  --agent <name>   opencode (default), codex or claude
  --probe <name>   Probe to run (repeatable; default: all evals/probes/*.md)
  --dry-run        Print the commands without creating sandboxes or running agents
  --keep           Keep each sandbox after the probe finishes
  --self-test      Exercise frontmatter parsing and scoring with fixtures
  -h, --help       Show this help

Environment:
  PROBE_MODEL      opencode model (default: opencode/subq-savant-1.4-free)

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
    esac
}

render_command() {
    local word out=""
    for word in "${AGENT_CMD[@]}"; do
        out="$out $(shell_quote "$word")"
    done
    printf '%s' "${out# }"
}

print_dry_run() {
    local file=$1 name=$2
    parse_probe "$file"
    printf '# probe: %s (agent: %s)\n' "$name" "$agent"
    printf 'cargo run -q -p ruststack -- install --target all --dest %s --force --with-references\n' "$(shell_quote '<sandbox>')"
    agent_command "$PROBE_PROMPT" '<sandbox>'
    printf '(cd %s && %s)\n\n' "$(shell_quote '<sandbox>')" "$(render_command)"
}

run_probe() {
    local file=$1 name=$2
    local sandbox transcript install_log rc=0 reason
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

    agent_command "$PROBE_PROMPT" "$sandbox"
    transcript="$report_dir/$agent-$name.md"
    if (cd "$sandbox" && "${AGENT_CMD[@]}") >"$transcript" 2>&1; then
        rc=0
    else
        rc=$?
    fi
    printf '\n[exit code: %s]\n' "$rc" >>"$transcript"

    if reason=$(score_probe "$transcript" "$PROBE_EXPECT" "$PROBE_FORBID"); then
        summary_lines+=("PASS $name")
        printf 'PASS %s\n' "$name" >&2
    else
        summary_lines+=("FAIL $name: $reason")
        failed_probes=$((failed_probes + 1))
        printf 'FAIL %s: %s\n' "$name" "$reason" >&2
    fi
    if [ "$rc" -ne 0 ]; then
        printf 'note: agent exited %s for probe %s (transcript kept)\n' "$rc" "$name" >&2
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

    rm -rf "$tmp"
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
    opencode | codex | claude) ;;
    *) die "unknown agent: $agent (use: opencode, codex, claude)" ;;
esac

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
    if ! command -v "$agent" >/dev/null 2>&1; then
        die "agent CLI not found on PATH: $agent"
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
printf 'transcripts: %s\n' "$report_dir"

if [ "$failed_probes" -ne 0 ]; then
    printf 'result: %s probe(s) failed\n' "$failed_probes" >&2
    exit 1
fi
printf 'result: all probes passed\n'
