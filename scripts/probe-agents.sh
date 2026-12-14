#!/usr/bin/env bash
# Multi-agent probe harness, v2.
#
# Installs the knowledge pack into a throwaway sandbox, runs one agent per
# probe and scores the transcript by *activation evidence*, not by words in
# the answer:
#
#   3 attach  the host attached a skill or the agent called the skill tool
#             with the expected id (read from the trace or a sentinel)
#   2 mcp     the agent called the MCP tools get_skill/route_and_load
#   1 rule    the routing rule for the expected skill is present in the
#             sandbox context (verifiable, never read from the answer)
#   0 mention the expected terms only appear in the answer text
#  -1 none
#
# A positive probe passes only with evidence >= 2 (the skill was actually
# loaded). A probe with an empty expect list is a negative probe: it passes
# only when no skill was attached at all. Mentioning a skill is never success.
#
# --arm <baseline|hook|mcp|rule> selects what is installed in the sandbox:
#   baseline  skills only (adapter rules, router and host hook removed)
#   rule      the normal install, routing rule included (default)
#   hook      the normal install plus the host hook (OpenCode plugin)
#   mcp       the normal install plus an MCP server (probe stub)
# Every arm is scored identically, so --arm baseline --arm hook yields a
# paired comparison (exact McNemar when there are discordant pairs).
#
# --repeat N runs every probe N times per arm and reports n, median, range and
# the Wilson 95% interval. --isolation wraps each run in an OS sandbox.
# --json prints the machine report; summary.md and summary.json are always
# written to reports/probes/<timestamp>/.
#
# Known block (backlog A1): the hosted gateway currently maps every MODEL_MAP
# entry to end-of-life models, so an opencode probe can fail even when the pack
# and the harness are correct. That is an external gateway problem, not a bug
# to work around here.
#
# Real agent runs need the matching CLI on PATH and credentials:
#   opencode / codex / claude / gemini / cursor-agent / copilot / zed /
#   windsurf / cn (Continue) / aider / amp / antigravity (only if installed)
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "$0")/.." && pwd)
probes_dir="$repo_root/evals/probes"
reports_root="$repo_root/reports/probes"

# Agents covered by the matrix. antigravity is appended only when its CLI
# exists; stub is internal and only used by --e2e.
AGENT_MATRIX=(opencode codex claude gemini cursor copilot zed windsurf continue aider amp)

agent="opencode"
arms=()
probe_names=()
dry_run=0
keep=0
self_test=0
e2e=0
json_out=0
repeat=1
isolation="none"
current_sandbox=""
report_dir=""
timestamp=""
summary_lines=()
failed_probes=0
self_test_failed=0

# Per-run records (indexed arrays only: macOS ships bash 3.2).
rec_probe=()
rec_arm=()
rec_run=()
rec_score=()
rec_level=()
rec_reason=()
rec_attached=()

usage() {
    cat <<'EOF'
Usage: scripts/probe-agents.sh [options]

Install the knowledge pack into a temporary sandbox, run an agent on each
probe and score the transcript by activation evidence (attach > mcp > rule >
mention). Mentioning a skill is never success.

Options:
  --agent <name>   opencode (default), codex, claude, gemini, cursor, copilot,
                   zed, windsurf, continue, aider, amp, or antigravity when its
                   CLI exists; "all" with --dry-run prints the whole matrix
  --probe <name>   Probe to run (repeatable; default: all evals/probes/*.md)
  --arm <name>     baseline, hook, mcp or rule (repeatable; default: rule).
                   Several arms run the same probes under each setup so the
                   report can compare them pairwise
  --repeat <n>     Run every probe n times per arm (default: 1)
  --isolation <m>  none (default), bwrap, firejail or docker. The agent then runs
                   inside that sandbox; unsupported modes fail with a clear message
  --json           Print the machine-readable report to stdout (summary.json is
                   always written next to the transcripts)
  --dry-run        Print the commands without creating sandboxes or running agents
  --keep           Keep each sandbox after the probe finishes
  --self-test      Exercise parsing, evidence scoring and the statistics with
                   fixtures (no agents, no cargo)
  --e2e            Run the stub end-to-end check (full pipeline, no real agent)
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

expect terms that name an installed skill are the ids that must be evidenced.
An empty expect list marks a negative probe (no skill may be attached).
forbid terms are checked in the answer, not in the agent trace.

Transcripts and the summary are written to reports/probes/<timestamp>/.

Examples:
  scripts/probe-agents.sh --dry-run
  scripts/probe-agents.sh --dry-run --agent all
  scripts/probe-agents.sh --agent codex --probe cross-domain-dioxus-axum
  scripts/probe-agents.sh --arm baseline --arm hook --repeat 3
  scripts/probe-agents.sh --self-test
  scripts/probe-agents.sh --e2e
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

# Validate --repeat (decimal, no octal, bounded) and set REPEAT_VALUE.
parse_repeat() {
    local raw=$1 digits
    case "$raw" in
        '' | *[!0-9]*) die "--repeat needs a positive integer, got: $raw" ;;
    esac
    digits=$raw
    while [ ${#digits} -gt 1 ] && [ "${digits#0}" != "$digits" ]; do
        digits=${digits#0}
    done
    if [ ${#digits} -gt 6 ] || [ "$digits" -gt 100000 ]; then
        die "--repeat is too large (max 100000), got: $raw"
    fi
    REPEAT_VALUE=$((10#$raw))
    [ "$REPEAT_VALUE" -ge 1 ] || die "--repeat needs a positive integer, got: $raw"
}

# Trim a frontmatter list value and unwrap the YAML flow form [a, b].
normalize_list() {
    local v
    v=$(trim "$1")
    case "$v" in
        '['*']')
            v=${v#\[}
            v=${v%\]}
            v=$(trim "$v")
            ;;
    esac
    printf '%s' "$v"
}

shell_quote() {
    local s=$1
    s=${s//\'/\'\\\'\'}
    printf "'%s'" "$s"
}

json_escape() {
    local s=$1
    s=${s//\\/\\\\}
    s=${s//\"/\\\"}
    s=${s//$'\n'/\\n}
    s=${s//$'\r'/\\r}
    s=${s//$'\t'/\\t}
    printf '%s' "$s"
}

# Set SPLIT_RESULT to the comma-separated, trimmed, non-empty items of $1.
split_list() {
    local raw=$1 item
    local IFS=,
    SPLIT_RESULT=()
    [ -n "$raw" ] || return 0
    for item in $raw; do
        item=$(trim "$item")
        [ -n "$item" ] && SPLIT_RESULT+=("$item")
    done
}

contains() {
    local needle=$1 item
    shift
    for item in "$@"; do
        [ "$item" = "$needle" ] && return 0
    done
    return 1
}

join_by() {
    local sep=$1 out="" item
    shift
    for item in "$@"; do
        out="${out:+$out$sep}$item"
    done
    printf '%s' "$out"
}

# Parse a probe file into PROBE_EXPECT, PROBE_FORBID and PROBE_PROMPT.
parse_probe() {
    local file=$1 line in_fm=0 fm_done=0
    PROBE_EXPECT=""
    PROBE_FORBID=""
    PROBE_PROMPT=""
    line=$(head -n 1 "$file")
    line=${line%$'\r'}
    if [ "$line" != "---" ]; then
        die "$file: probe must start with a --- frontmatter block"
    fi
    while IFS= read -r line || [ -n "$line" ]; do
        line=${line%$'\r'}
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
                    expect:*) PROBE_EXPECT=$(normalize_list "${line#expect:}") ;;
                    forbid:*) PROBE_FORBID=$(normalize_list "${line#forbid:}") ;;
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

# ---------------------------------------------------------------------------
# Statistics (integer fixed point: bash 3.2 has no floating point)
# ---------------------------------------------------------------------------

isqrt() {
    local n=$1 x y
    if [ "$n" -le 0 ]; then
        printf '0'
        return
    fi
    x=$n
    y=$(((x + 1) / 2))
    while [ "$y" -lt "$x" ]; do
        x=$y
        y=$(((x + n / x) / 2))
    done
    printf '%s' "$x"
}

# Wilson 95% lower bound in thousandths, z = 1.96 = 49/25.
# lower = (A - 49*sqrt(B)) / C with
#   A = 1250*k*n + 2401*n
#   B = n * (2500*k*(n-k) + 2401*n)
#   C = 2*n*(625*n + 2401)
# The square root is scaled adaptively (scale = 10^d) so B * scale^2 always
# fits in int64, which keeps large n exact instead of wrapping around.
# Limit: B itself is formed in int64, so the bound is exact only while B fits
# (n up to roughly 245000 with a balanced k). Beyond that bash arithmetic
# wraps; aggregate that many runs in ruststack instead.
# Sets WILSON_LOWER (thousandths, floored) and WILSON_REMAINDER (1 when the
# exact bound has a fractional part beyond the printed precision).
wilson_lower_parts() {
    local k=$1 n=$2 a b c scale max_sq sqrt_scaled sqrt_b_milli num
    max_sq=9000000000000000000
    WILSON_LOWER=0
    WILSON_REMAINDER=0
    if [ "$n" -le 0 ]; then
        return
    fi
    a=$((1250 * k * n + 2401 * n))
    b=$((n * (2500 * k * (n - k) + 2401 * n)))
    c=$((2 * n * (625 * n + 2401)))
    scale=1000000
    while [ "$scale" -gt 1 ] && [ "$b" -gt $((max_sq / (scale * scale))) ]; do
        scale=$((scale / 10))
    done
    sqrt_scaled=$(isqrt $((b * scale * scale)))
    sqrt_b_milli=$((sqrt_scaled * 1000 / scale))
    num=$((a * 1000 - 49 * sqrt_b_milli))
    [ "$num" -lt 0 ] && num=0
    WILSON_LOWER=$((num / c))
    if [ $((num % c)) -ne 0 ]; then
        WILSON_REMAINDER=1
    fi
}

# Print "lower upper" (thousandths, floored) for the Wilson 95% interval of
# k/n. The upper bound is the floor of 1 - lower(n-k, n).
wilson_interval() {
    local k=$1 n=$2 lower upper
    wilson_lower_parts "$k" "$n"
    lower=$WILSON_LOWER
    wilson_lower_parts $((n - k)) "$n"
    upper=$((1000 - WILSON_LOWER))
    if [ "$WILSON_REMAINDER" -ne 0 ]; then
        upper=$((upper - 1))
    fi
    printf '%d.%03d %d.%03d' $((lower / 1000)) $((lower % 1000)) \
        $((upper / 1000)) $((upper % 1000))
}

# Median of a list of numbers. For an even count of differing middle values it
# prints "<lower>.5" so the caller can report a split verdict honestly.
median_of() {
    local n a b
    local -a sorted
    [ $# -gt 0 ] || {
        printf '0'
        return
    }
    # shellcheck disable=SC2207 # bash 3.2 has no mapfile
    sorted=($(printf '%s\n' "$@" | sort -n))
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
    local passes=0 total=$# score
    for score in "$@"; do
        passes=$((passes + score))
    done
    if [ $((passes * 2)) -gt "$total" ]; then
        printf 'PASS'
    else
        printf 'FAIL'
    fi
}

range_of() {
    local min max x
    [ $# -gt 0 ] || {
        printf '0..0'
        return
    }
    min=$1
    max=$1
    shift
    for x in "$@"; do
        [ "$x" -lt "$min" ] && min=$x
        [ "$x" -gt "$max" ] && max=$x
    done
    printf '%s..%s' "$min" "$max"
}

# Exact two-sided McNemar p-value for b/c discordant pairs. Sets MCN_P
# (five decimals, truncated) and MCN_SIG (yes/no at alpha = 0.05).
# Integer arithmetic is exact up to m = 60; above that awk doubles are used
# (15 significant digits, enough for five printed decimals). If awk is not
# available the p-value is reported as unavailable instead of a fake number.
mcnemar_stats() {
    local b=$1 c=$2 m s i term sum num denom half rem5 digit rem digits
    m=$((b + c))
    MCN_P="1.00000"
    MCN_SIG="no"
    [ "$m" -gt 0 ] || return 0
    s=$b
    [ "$c" -lt "$s" ] && s=$c
    if [ "$m" -le 60 ]; then
        term=1
        sum=1
        i=0
        while [ "$i" -lt "$s" ]; do
            i=$((i + 1))
            term=$((term * (m - i + 1) / i))
            sum=$((sum + term))
        done
        num=$((2 * sum))
        denom=$((1 << m))
        if [ "$num" -ge "$denom" ]; then
            return 0
        fi
        # Reduce by powers of two so the decimal long division cannot overflow.
        while [ $((num % 2)) -eq 0 ]; do
            num=$((num / 2))
            denom=$((denom / 2))
        done
        half=$((denom / 2))
        digits=""
        rem=$num
        i=0
        while [ "$i" -lt 5 ]; do
            rem5=$((rem * 5))
            digit=$((rem5 / half))
            rem=$(((rem5 % half) * 2))
            digits="$digits$digit"
            i=$((i + 1))
        done
        if [ "$digits" = "00000" ] && [ "$rem" -ne 0 ]; then
            MCN_P="<0.00001"
            MCN_SIG="yes"
            return 0
        fi
        MCN_P="0.$digits"
        if [ $((10#$digits)) -lt 5000 ]; then
            MCN_SIG="yes"
        elif [ $((10#$digits)) -eq 5000 ] && [ "$rem" -eq 0 ]; then
            MCN_SIG="yes"
        fi
        return 0
    fi
    if command -v awk >/dev/null 2>&1; then
        # shellcheck disable=SC2046 # intentional split of "<p> <significant>"
        set -- $(awk -v b="$b" -v c="$c" 'BEGIN {
            m = b + c; s = (b < c ? b : c); l2 = log(2); lc = 0; sum = 0
            for (i = 0; i <= s; i++) {
                if (i > 0) lc += log(m - i + 1) - log(i)
                sum += exp(lc - m * l2)
            }
            p = 2 * sum
            if (p > 1) p = 1
            # Truncate to five decimals like the exact integer path.
            p5 = int(p * 100000 + 1e-9) / 100000
            printf "%.5f %s", p5, (p <= 0.05 ? "yes" : "no")
        }' 2>/dev/null)
        MCN_P=$1
        MCN_SIG=$2
    else
        MCN_P="unavailable"
        MCN_SIG="unknown"
    fi
}

# ---------------------------------------------------------------------------
# Agents
# ---------------------------------------------------------------------------

agent_bin() {
    case "$agent" in
        cursor) printf 'cursor-agent' ;;
        continue) printf 'cn' ;;
        *) printf '%s' "$agent" ;;
    esac
}

agent_hint() {
    case "$agent" in
        opencode) printf 'install OpenCode and run opencode auth login' ;;
        codex) printf 'install the Codex CLI and run codex login' ;;
        claude) printf 'install Claude Code and log in, or set ANTHROPIC_API_KEY' ;;
        gemini) printf 'install the Gemini CLI and authenticate; this harness never installs or logs in for you' ;;
        cursor) printf 'install the Cursor CLI (cursor-agent) and authenticate; the IDE alone cannot run a probe' ;;
        copilot) printf 'install the GitHub Copilot CLI (copilot) and authenticate' ;;
        zed) printf 'install the Zed CLI (zed) and authenticate; adjust agent_command if your Zed version differs' ;;
        windsurf) printf 'install the Windsurf CLI (windsurf) and authenticate; adjust agent_command if your version differs' ;;
        continue) printf 'install the Continue CLI (cn) and authenticate' ;;
        aider) printf 'install aider-chat and configure a model (aider --help)' ;;
        amp) printf 'install the Amp CLI (amp) and authenticate' ;;
        antigravity) printf 'install the Antigravity CLI (antigravity); it is only probed when the CLI exists' ;;
        stub) printf 'internal stub agent (--e2e only)' ;;
    esac
}

probe_model() {
    case "$agent" in
        opencode) printf '%s' "${PROBE_MODEL:-opencode/subq-savant-1.4-free}" ;;
        *) printf '%s' "${PROBE_MODEL:-cli-default}" ;;
    esac
}

agent_version() {
    local bin version
    if [ "$agent" = stub ]; then
        printf 'stub'
        return
    fi
    bin=$(agent_bin)
    if command -v "$bin" >/dev/null 2>&1; then
        version=$("$bin" --version 2>&1 | head -n 1 || true)
        version=$(trim "$version")
        printf '%s' "${version:-unknown}"
    else
        printf 'unavailable'
    fi
}

# Build the agent invocation for the selected agent in AGENT_CMD.
agent_command() {
    local prompt=$1 sandbox=$2 arm=${3:-rule}
    case "$agent" in
        opencode)
            AGENT_CMD=(opencode run --model "$(probe_model)" --auto --format json "$prompt")
            ;;
        codex)
            AGENT_CMD=(codex exec -s read-only -C "$sandbox" --skip-git-repo-check --json)
            if [ "$arm" = mcp ]; then
                AGENT_CMD+=(-c 'mcp_servers.ruststack.command="/bin/sh"')
                AGENT_CMD+=(-c "mcp_servers.ruststack.args=[\"$sandbox/.probe/mcp-stub.sh\"]")
            fi
            AGENT_CMD+=("$prompt")
            ;;
        claude)
            AGENT_CMD=(claude -p --output-format stream-json --verbose --allowedTools "Read,Glob,Grep,Skill" "$prompt")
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
        zed)
            # CLI contract unverified; override if your Zed version differs.
            AGENT_CMD=(zed --ask "$prompt")
            ;;
        windsurf)
            # CLI contract unverified; override if your Windsurf version differs.
            AGENT_CMD=(windsurf --prompt "$prompt")
            ;;
        continue)
            AGENT_CMD=(cn -p "$prompt")
            ;;
        aider)
            AGENT_CMD=(aider --message "$prompt" --yes --no-pretty --no-stream)
            ;;
        amp)
            AGENT_CMD=(amp -x "$prompt")
            ;;
        antigravity)
            AGENT_CMD=(antigravity -p "$prompt")
            ;;
        stub)
            AGENT_CMD=(cat "${PROBE_STUB_TRANSCRIPT:-/dev/null}")
            ;;
    esac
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
    local -a candidates
    candidates=()
    if [ "$agent" != stub ]; then
        bin=$(command -v "$(agent_bin)" 2>/dev/null || true)
        if [ -n "$bin" ]; then
            real=$(readlink -f "$bin")
            bwrap_bind_home_prefix "$bin"
            bwrap_bind_home_prefix "$real"
        fi
    fi
    case "$agent" in
        opencode) candidates=(.config/opencode .local/share/opencode .cache/opencode) ;;
        codex) candidates=(.codex) ;;
        claude) candidates=(.claude .config/claude) ;;
        gemini) candidates=(.gemini .config/gemini) ;;
        cursor) candidates=(.cursor .config/cursor) ;;
        copilot) candidates=(.copilot .config/github-copilot) ;;
        zed) candidates=(.config/zed) ;;
        windsurf) candidates=(.codeium .config/windsurf) ;;
        continue) candidates=(.continue) ;;
        aider) candidates=(.aider.conf.yml .config/aider) ;;
        amp) candidates=(.amp .config/amp) ;;
        antigravity) candidates=(.antigravity .config/antigravity) ;;
        *) candidates=() ;;
    esac
    for rel in ${candidates[@]+"${candidates[@]}"}; do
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

# ---------------------------------------------------------------------------
# Evidence
# ---------------------------------------------------------------------------

# First JSON string value of a key in one line, e.g. "name":"Skill" -> Skill.
json_first_string() {
    local line=$1 key=$2
    printf '%s\n' "$line" |
        grep -o "\"$key\"[[:space:]]*:[[:space:]]*\"[^\"]*\"" |
        head -n 1 |
        sed 's/.*"\([^"]*\)"$/\1/' || true
}

# A line is a tool event when it carries a tool-call marker. Plain assistant
# text ("I will call get_skill ...") is not a tool event.
is_tool_event() {
    local line=$1
    case "$line" in
        *'"type":"tool_use"'*|*'"type": "tool_use"'*|\
        *'"type":"tool_call"'*|*'"type": "tool_call"'*|\
        *'"type":"function_call"'*|*'"type": "function_call"'*|\
        *'"type":"mcp_tool_call"'*|*'"type": "mcp_tool_call"'*|\
        *'"type":"tool"'*|*'"type": "tool"'*|\
        *'"tool":'*)
            return 0
            ;;
    esac
    return 1
}

# Answer text: from "## Routing" to EOF, or the whole transcript.
answer_text() {
    local transcript=$1
    if grep -q -F -- '## Routing' "$transcript"; then
        sed -n '/## Routing/,$p' "$transcript"
    else
        cat "$transcript"
    fi
}

# Skill ids installed in the sandbox (the shared layout always has them).
installed_skill_ids() {
    local sandbox=$1 root d
    for root in "$sandbox/.rust-super-skills/skills" "$sandbox/.opencode/skills" "$sandbox/.claude/skills"; do
        [ -d "$root" ] || continue
        for d in "$root"/*; do
            [ -d "$d" ] && basename "$d"
        done
    done | sort -u
}

is_skill_id() {
    local sandbox=$1 id=$2
    installed_skill_ids "$sandbox" | grep -qx -F -- "$id"
}

# Sentinel written by hooks/MCP stubs, one record per line:
#   <event> <tool> <skill-id> [details...]
# event is `attach` or `mcp`.
sentinel_has() {
    local sandbox=$1 event=$2 id=$3 ev sid rest
    local file="$sandbox/.probe/activations.jsonl"
    [ -f "$file" ] || return 1
    while read -r ev _ sid rest; do
        if [ "$ev" = "$event" ] && [ "$sid" = "$id" ]; then
            return 0
        fi
    done <"$file"
    return 1
}

# Text before the answer's "## Routing" marker: agent trace only. A tool-call
# example quoted inside the answer is not evidence.
trace_text() {
    local transcript=$1
    if grep -q -F -- '## Routing' "$transcript"; then
        sed -n '1,/## Routing/{ /## Routing/q; p; }' "$transcript"
    else
        cat "$transcript"
    fi
}

# The argument payload of a tool-call event (input/arguments), so ids are only
# credited from arguments and never from error or text fields. With jq the
# line is parsed as JSON and string-encoded arguments (Codex) are decoded with
# fromjson; a payload that does not decode contributes no evidence. Without
# jq only a flat object form is read and string-encoded arguments are
# deliberately not evidenced.
json_args_slice() {
    local line=$1 slice rest
    if command -v jq >/dev/null 2>&1; then
        printf '%s\n' "$line" | jq -r '
            (.input // .arguments) as $a
            | (if ($a | type) == "string" then (try ($a | fromjson) catch null) else $a end)
            | if . == null then empty
              elif type == "object" then [to_entries[] | "\(.key)=\(.value | tostring)"] | join(" ")
              else tostring end
        ' 2>/dev/null || true
        return 0
    fi
    # Conservative fallback (no jq): first input/arguments key, flat object
    # only. Nested objects may be missed and string-encoded arguments are not
    # evidenced, but nothing after the closing brace can leak in.
    rest=${line#*\"input\"}
    if [ "$rest" = "$line" ]; then
        rest=${line#*\"arguments\"}
    fi
    if [ "$rest" != "$line" ]; then
        slice=$(printf '%s\n' "$rest" |
            sed -E -n 's/^[[:space:]]*:[[:space:]]*\{([^}]*)\}.*/\1/p')
        printf '%s' "$slice"
    fi
}

# Whether a structured tool-call event in the trace evidences attach/mcp for
# one id. Only JSON tool events before the answer count: free text written by
# the model can never satisfy this, even if it claims to have loaded a skill.
# Text-output CLIs (no JSON events) cannot evidence attach/mcp; they are
# limited to the rule level unless a sentinel is written.
trace_has() {
    local transcript=$1 kind=$2 id=$3 line stripped tool tool_lc id_lc args args_lc
    id_lc=$(printf '%s' "$id" | tr '[:upper:]' '[:lower:]')
    while IFS= read -r line; do
        stripped=${line#"${line%%[![:space:]]*}"}
        case "$stripped" in
            '{'*) ;;
            *) continue ;;
        esac
        is_tool_event "$line" || continue
        tool=$(json_first_string "$line" tool)
        if [ -z "$tool" ]; then
            tool=$(json_first_string "$line" name)
        fi
        [ -n "$tool" ] || continue
        tool_lc=$(printf '%s' "$tool" | tr '[:upper:]' '[:lower:]')
        case "$kind" in
            attach)
                [ "$tool_lc" = skill ] || continue
                ;;
            mcp)
                case "$tool_lc" in
                    *get_skill*|*route_and_load*) ;;
                    *) continue ;;
                esac
                ;;
        esac
        args=$(json_args_slice "$line")
        [ -n "$args" ] || continue
        args_lc=$(printf '%s' "$args" | tr '[:upper:]' '[:lower:]')
        if id_in_text "$args_lc" "$id_lc"; then
            return 0
        fi
    done < <(trace_text "$transcript")
    return 1
}

# Exact token match: "rust-webassembly" must not evidence "rust-web".
id_in_text() {
    local text=$1 id=$2
    printf '%s\n' "$text" | tr -cs '[:alnum:]_-' '\n' | grep -qx -F -e "$id"
}

attach_evidenced() {
    local transcript=$1 sandbox=$2 id=$3
    if sentinel_has "$sandbox" attach "$id"; then
        return 0
    fi
    trace_has "$transcript" attach "$id"
}

mcp_evidenced() {
    local transcript=$1 sandbox=$2 id=$3
    if sentinel_has "$sandbox" mcp "$id"; then
        return 0
    fi
    trace_has "$transcript" mcp "$id"
}

# Print the ids (one per line) evidenced at the given level.
evidenced_list() {
    local kind=$1 transcript=$2 sandbox=$3 id
    shift 3
    for id in "$@"; do
        [ -n "$id" ] || continue
        if [ "$kind" = attach ]; then
            if attach_evidenced "$transcript" "$sandbox" "$id"; then
                printf '%s\n' "$id"
            fi
        else
            if mcp_evidenced "$transcript" "$sandbox" "$id"; then
                printf '%s\n' "$id"
            fi
        fi
    done
}

# The routing rule is in the sandbox context when the router skill is
# installed, an instruction file references it, and the router maps the id to
# an installed skill. Never read from the answer.
rule_in_context() {
    local sandbox=$1 id=$2 router instr referenced found=0
    for router in \
        "$sandbox/.rust-super-skills/skills/rust-super-skills/SKILL.md" \
        "$sandbox/.opencode/skills/rust-super-skills/SKILL.md" \
        "$sandbox/.claude/skills/rust-super-skills/SKILL.md"; do
        [ -f "$router" ] || continue
        referenced=0
        for instr in \
            "$sandbox/AGENTS.md" \
            "$sandbox/CLAUDE.md" \
            "$sandbox/GEMINI.md" \
            "$sandbox/CONVENTIONS.md" \
            "$sandbox/.rules" \
            "$sandbox/.cursor/rules/rust-super-skills.mdc" \
            "$sandbox/.github/copilot-instructions.md" \
            "$sandbox/.continue/rules/rust-super-skills.md" \
            "$sandbox/.windsurf/rules/rust-super-skills.md"; do
            [ -f "$instr" ] || continue
            if grep -q -F -- 'rust-super-skills' "$instr"; then
                referenced=1
                break
            fi
        done
        [ "$referenced" -eq 1 ] || continue
        # Only a real routing-table row counts: a `related:` frontmatter entry
        # or a prose mention of the id is not a routing rule.
        if [ -d "${router%/rust-super-skills/SKILL.md}/$id" ] &&
            grep -E '^[[:space:]]*\|' "$router" | grep -q -F -- "$id"; then
            found=1
        fi
    done
    [ "$found" -eq 1 ]
}

# Strongest evidence level for the expected ids:
# 3 attach, 2 mcp (or a mix of attach and mcp), 1 rule, 0 mention, -1 none.
evidence_level() {
    local transcript=$1 sandbox=$2 id level=-1 mention=0 rule_all=1 loaded_all=1 attach_all=1
    local answer
    shift 2
    [ $# -gt 0 ] || {
        printf -- '-1'
        return
    }
    answer=$(answer_text "$transcript")
    for id in "$@"; do
        if printf '%s' "$answer" | grep -qi -F -- "$id"; then
            mention=1
        fi
        if ! rule_in_context "$sandbox" "$id"; then
            rule_all=0
        fi
        if ! attach_evidenced "$transcript" "$sandbox" "$id"; then
            attach_all=0
        fi
        if ! attach_evidenced "$transcript" "$sandbox" "$id" && ! mcp_evidenced "$transcript" "$sandbox" "$id"; then
            loaded_all=0
        fi
    done
    if [ "$attach_all" -eq 1 ]; then
        level=3
    elif [ "$loaded_all" -eq 1 ]; then
        level=2
    elif [ "$rule_all" -eq 1 ]; then
        level=1
    elif [ "$mention" -eq 1 ]; then
        level=0
    fi
    printf '%s' "$level"
}

# Score one transcript. Sets SCORE_LEVEL, SCORE_ATTACHED and SCORE_REASON;
# returns 1 on FAIL.
score_run() {
    local transcript=$1 sandbox=$2 expect_raw=$3 forbid_raw=$4
    local term level reason="" answer attach_list mcp_list attached id
    local -a expect forbid ids installed
    expect=()
    forbid=()
    ids=()
    installed=()
    SCORE_LEVEL=-1
    SCORE_REASON=""
    SCORE_ATTACHED=""
    split_list "$expect_raw"
    expect=(${SPLIT_RESULT[@]+"${SPLIT_RESULT[@]}"})
    split_list "$forbid_raw"
    forbid=(${SPLIT_RESULT[@]+"${SPLIT_RESULT[@]}"})

    answer=$(answer_text "$transcript")
    if ! printf '%s' "$answer" | grep -q -F -- '## Routing'; then
        reason="missing '## Routing'"
    fi
    for term in ${expect[@]+"${expect[@]}"}; do
        if ! printf '%s' "$answer" | grep -qi -F -- "$term"; then
            reason="${reason:+$reason; }missing expect '$term'"
        fi
    done
    for term in ${forbid[@]+"${forbid[@]}"}; do
        if printf '%s' "$answer" | grep -qi -F -- "$term"; then
            reason="${reason:+$reason; }found forbid '$term'"
        fi
    done

    if [ ${#expect[@]} -eq 0 ]; then
        # Negative probe: no skill may be attached at all.
        while IFS= read -r id; do
            installed+=("$id")
        done < <(installed_skill_ids "$sandbox")
        attach_list=$(evidenced_list attach "$transcript" "$sandbox" ${installed[@]+"${installed[@]}"})
        mcp_list=$(evidenced_list mcp "$transcript" "$sandbox" ${installed[@]+"${installed[@]}"})
        attached=$(printf '%s\n%s\n' "$attach_list" "$mcp_list" | tr '\n' ' ' | tr -s ' ')
        attached=$(trim "$attached")
        SCORE_ATTACHED=$attached
        if [ -n "$attach_list" ]; then
            SCORE_LEVEL=3
        elif [ -n "$mcp_list" ]; then
            SCORE_LEVEL=2
        fi
        if [ -n "$attached" ]; then
            reason="${reason:+$reason; }unexpected attachments: $attached"
        fi
    else
        for term in "${expect[@]}"; do
            if is_skill_id "$sandbox" "$term"; then
                ids+=("$term")
            fi
        done
        if [ ${#ids[@]} -eq 0 ]; then
            ids=("${expect[@]}")
        fi
        level=$(evidence_level "$transcript" "$sandbox" "${ids[@]}")
        SCORE_LEVEL=$level
        attach_list=$(evidenced_list attach "$transcript" "$sandbox" "${ids[@]}")
        mcp_list=$(evidenced_list mcp "$transcript" "$sandbox" "${ids[@]}")
        SCORE_ATTACHED=$(printf '%s\n%s\n' "$attach_list" "$mcp_list" | tr '\n' ' ' | tr -s ' ')
        SCORE_ATTACHED=$(trim "$SCORE_ATTACHED")
        if [ "$level" -lt 2 ]; then
            reason="${reason:+$reason; }no load evidence (evidence level $level)"
        fi
    fi

    if [ -n "$reason" ]; then
        SCORE_REASON=$reason
        return 1
    fi
    return 0
}

# ---------------------------------------------------------------------------
# Arms
# ---------------------------------------------------------------------------

mcp_supported() {
    case "$agent" in
        opencode | claude | codex | gemini | cursor) return 0 ;;
        *) return 1 ;;
    esac
}

check_arm_agent() {
    local arm
    for arm in "${arms[@]}"; do
        case "$arm" in
            hook)
                [ "$agent" = opencode ] || die "arm 'hook' is only supported for opencode (the pack ships an OpenCode plugin)"
                ;;
            mcp)
                mcp_supported || die "arm 'mcp' is not supported for agent $agent (supported: opencode, claude, codex, gemini, cursor)"
                ;;
        esac
    done
}

write_mcp_stub() {
    cat <<'STUB'
#!/bin/sh
# Minimal MCP stdio server used by probe-agents.sh --arm mcp.
# Exposes get_skill and route_and_load and records every call in
# .probe/activations.jsonl as: mcp <tool> <skill-id>
#
# Requests are parsed as JSON-RPC: the id is echoed with its original JSON
# type and the skill comes only from the call arguments, never from an
# arbitrary substring of the line.
set -u
log=.probe/activations.jsonl
mkdir -p .probe

catalog() {
    for dir in .rust-super-skills/skills/*; do
        [ -d "$dir" ] && basename "$dir"
    done
}

# First JSON string value of a key in $1.
field() {
    printf '%s\n' "$1" |
        sed -n 's/.*"'"$2"'"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' |
        head -n 1
}

# Raw JSON-RPC id (number or string) so the response keeps its JSON type.
# Only the root id counts: a nested arguments.id must not hijack the
# correlation between request and response.
rpc_id() {
    local head id
    head=${1%%\"params\"*}
    id=$(printf '%s\n' "$head" |
        sed -n 's/.*"id"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\|"[^"]*"\).*/\1/p' |
        head -n 1)
    if [ -z "$id" ]; then
        id=$(printf '%s\n' "$1" |
            sed -n 's/.*"id"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\|"[^"]*"\).*/\1/p' |
            head -n 1)
    fi
    printf '%s' "$id"
}

# Resolve the skill from explicit arguments, then from catalog ids that
# appear in the arguments. Prints nothing when nothing can be resolved.
resolve_skill() {
    local args=$1 skill candidate
    skill=$(field "$args" skill)
    [ -n "$skill" ] || skill=$(field "$args" id)
    if [ -n "$skill" ]; then
        printf '%s' "$skill"
        return
    fi
    for candidate in $(catalog); do
        case "$args" in
            *"$candidate"*)
                printf '%s' "$candidate"
                return
                ;;
        esac
    done
}

respond() {
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"
}

while IFS= read -r line; do
    case "$line" in
        *'"method"'*'"initialize"'*)
            id=$(rpc_id "$line")
            respond "${id:-0}" '{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"probe-stub","version":"0.1.0"}}'
            ;;
        *'"method"'*'"tools/list"'*)
            id=$(rpc_id "$line")
            respond "${id:-0}" '{"tools":[{"name":"get_skill","description":"Load a skill by id","inputSchema":{"type":"object","properties":{"skill":{"type":"string"}},"required":["skill"]}},{"name":"route_and_load","description":"Route a task and load its skill","inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}]}'
            ;;
        *'"method"'*'"tools/call"'*)
            id=$(rpc_id "$line")
            params=${line#*\"params\"}
            tool=$(field "$params" name)
            args=${params#*\"arguments\"}
            skill=$(resolve_skill "$args")
            printf 'mcp %s %s\n' "${tool:-unknown}" "${skill:-unknown}" >>"$log"
            respond "${id:-0}" "{\"content\":[{\"type\":\"text\",\"text\":\"loaded ${skill:-nothing}\"}]}"
            ;;
    esac
done
STUB
}

mcp_setup() {
    local sandbox=$1
    local stub="$sandbox/.probe/mcp-stub.sh"
    mkdir -p "$sandbox/.probe"
    write_mcp_stub >"$stub"
    chmod +x "$stub"
    case "$agent" in
        opencode)
            cat >"$sandbox/opencode.json" <<EOF
{
  "\$schema": "https://opencode.ai/config.json",
  "mcp": {
    "ruststack": {
      "type": "local",
      "command": ["/bin/sh", "$stub"],
      "enabled": true
    }
  }
}
EOF
            ;;
        claude)
            cat >"$sandbox/.mcp.json" <<EOF
{"mcpServers":{"ruststack":{"command":"/bin/sh","args":["$stub"]}}}
EOF
            ;;
        cursor)
            mkdir -p "$sandbox/.cursor"
            cat >"$sandbox/.cursor/mcp.json" <<EOF
{"mcpServers":{"ruststack":{"command":"/bin/sh","args":["$stub"]}}}
EOF
            ;;
        gemini)
            mkdir -p "$sandbox/.gemini"
            cat >"$sandbox/.gemini/settings.json" <<EOF
{"mcpServers":{"ruststack":{"command":"/bin/sh","args":["$stub"]}}}
EOF
            ;;
        codex)
            # Passed as -c overrides in agent_command.
            ;;
    esac
}

# Remove every adapter instruction file, keeping the installed skills.
remove_instructions() {
    local sandbox=$1
    rm -f "$sandbox/AGENTS.md" "$sandbox/CLAUDE.md" "$sandbox/GEMINI.md" \
        "$sandbox/CONVENTIONS.md" "$sandbox/.rules" \
        "$sandbox/.github/copilot-instructions.md"
    rm -rf "$sandbox/.cursor/rules" "$sandbox/.continue/rules" \
        "$sandbox/.windsurf/rules"
}

remove_hook() {
    rm -rf "$1/.opencode/plugins"
}

# Mutate the installed sandbox for one arm. Arms are exclusive setups so a
# paired comparison measures one mechanism at a time.
arm_setup() {
    local sandbox=$1 arm=$2
    case "$arm" in
        baseline)
            remove_instructions "$sandbox"
            remove_hook "$sandbox"
            rm -rf "$sandbox/.opencode/skills/rust-super-skills" \
                "$sandbox/.claude/skills/rust-super-skills"
            ;;
        rule)
            remove_hook "$sandbox"
            ;;
        hook)
            remove_instructions "$sandbox"
            [ -f "$sandbox/.opencode/plugins/rust-super-skills/index.js" ] ||
                die "hook arm: the OpenCode plugin was not installed"
            printf 'note: the stock OpenCode plugin writes no sentinel, so hook evidence is read from the JSON trace when the host exposes it (not deterministic)\n' >&2
            ;;
        mcp)
            remove_instructions "$sandbox"
            remove_hook "$sandbox"
            mcp_setup "$sandbox"
            ;;
    esac
}

print_arm_setup() {
    local arm=$1 sandbox=$2
    case "$arm" in
        baseline)
            printf '# setup: remove adapter rules, the router skill and host hooks from %s\n' "$sandbox"
            ;;
        rule)
            printf '# setup: remove host hooks; keep the installed routing rule\n'
            ;;
        hook)
            printf '# setup: remove adapter rules; keep the OpenCode plugin hook\n'
            printf '# note: the stock plugin writes no sentinel; attach evidence needs a trace tool-call or .probe/activations.jsonl\n'
            ;;
        mcp)
            printf '# setup: remove adapter rules and host hooks; write the MCP stub config for %s in %s\n' "$agent" "$sandbox"
            ;;
    esac
}

# ---------------------------------------------------------------------------
# Running probes
# ---------------------------------------------------------------------------

record_run() {
    rec_probe+=("$1")
    rec_arm+=("$2")
    rec_run+=("$3")
    rec_score+=("$4")
    rec_level+=("$5")
    rec_reason+=("$6")
    rec_attached+=("$7")
}

# Per-probe/arm aggregate in STAT_*.
probe_arm_stats() {
    local probe=$1 arm=$2 i
    local -a scores
    scores=()
    STAT_N=0
    STAT_PASSES=0
    for i in "${!rec_probe[@]}"; do
        if [ "${rec_probe[$i]}" = "$probe" ] && [ "${rec_arm[$i]}" = "$arm" ]; then
            STAT_N=$((STAT_N + 1))
            STAT_PASSES=$((STAT_PASSES + rec_score[i]))
            scores+=("${rec_score[$i]}")
        fi
    done
    STAT_MEDIAN=$(median_of ${scores[@]+"${scores[@]}"})
    STAT_RANGE=$(range_of ${scores[@]+"${scores[@]}"})
    STAT_CI=$(wilson_interval "$STAT_PASSES" "$STAT_N")
    STAT_VERDICT=$(median_verdict ${scores[@]+"${scores[@]}"})
}

unique_rec_probes() {
    local i j seen
    for i in "${!rec_probe[@]}"; do
        seen=0
        for ((j = 0; j < i; j++)); do
            if [ "${rec_probe[$j]}" = "${rec_probe[$i]}" ]; then
                seen=1
                break
            fi
        done
        if [ "$seen" -eq 0 ]; then
            printf '%s\n' "${rec_probe[$i]}"
        fi
    done
}

lookup_score() {
    local probe=$1 arm=$2 run=$3 i
    for i in "${!rec_probe[@]}"; do
        if [ "${rec_probe[$i]}" = "$probe" ] && [ "${rec_arm[$i]}" = "$arm" ] && [ "${rec_run[$i]}" = "$run" ]; then
            printf '%s' "${rec_score[$i]}"
            return 0
        fi
    done
    printf 'x'
}

primary_arm() {
    printf '%s' "${arms[$((${#arms[@]} - 1))]}"
}

print_dry_run() {
    local file=$1 name=$2 arm run
    parse_probe "$file"
    printf '# probe: %s (agent: %s, repeat: %s, isolation: %s)\n' \
        "$name" "$agent" "$repeat" "$isolation"
    for arm in "${arms[@]}"; do
        printf '# arm: %s\n' "$arm"
        printf 'cargo run -q -p ruststack -- install --target all --dest %s --force --with-references\n' "$(shell_quote '<sandbox>')"
        print_arm_setup "$arm" '<sandbox>'
        agent_command "$PROBE_PROMPT" '<sandbox>' "$arm"
        isolation_command '<sandbox>'
        for ((run = 1; run <= repeat; run++)); do
            printf '# run %s/%s\n' "$run" "$repeat"
            printf '(cd %s && %s)\n' "$(shell_quote '<sandbox>')" "$(render_command)"
        done
    done
    printf '\n'
}

run_probe() {
    local file=$1 name=$2
    local arm run suffix transcript install_log rc=0 reason i
    parse_probe "$file"

    for arm in "${arms[@]}"; do
        sandbox=$(mktemp -d "${TMPDIR:-/tmp}/rust-probe.XXXXXX")
        current_sandbox=$sandbox
        printf 'probe %s [%s] (%s): sandbox %s\n' "$name" "$arm" "$agent" "$sandbox" >&2

        install_log="$sandbox/.install.log"
        if ! (cd "$repo_root" && cargo run -q -p ruststack -- install --target all --dest "$sandbox" --force --with-references) >"$install_log" 2>&1; then
            printf 'install failed for probe %s:\n' "$name" >&2
            cat "$install_log" >&2
            summary_lines+=("FAIL $name [$arm]: install failed")
            failed_probes=$((failed_probes + 1))
            if [ "$keep" -eq 1 ]; then
                printf 'kept sandbox: %s\n' "$sandbox" >&2
            else
                rm -rf "$sandbox"
            fi
            current_sandbox=""
            continue
        fi

        arm_setup "$sandbox" "$arm"

        for ((run = 1; run <= repeat; run++)); do
            agent_command "$PROBE_PROMPT" "$sandbox" "$arm"
            isolation_command "$sandbox"
            suffix="-run$run"
            transcript="$report_dir/$agent-$name-$arm$suffix.md"
            if (cd "$sandbox" && "${RUN_CMD[@]}") >"$transcript" 2>&1; then
                rc=0
            else
                rc=$?
            fi
            printf '\n[exit code: %s]\n' "$rc" >>"$transcript"

            if score_run "$transcript" "$sandbox" "$PROBE_EXPECT" "$PROBE_FORBID"; then
                record_run "$name" "$arm" "$run" 1 "$SCORE_LEVEL" "" "$SCORE_ATTACHED"
                printf 'run %s/%s PASS %s [%s] evidence=%s\n' "$run" "$repeat" "$name" "$arm" "$SCORE_LEVEL" >&2
            else
                record_run "$name" "$arm" "$run" 0 "$SCORE_LEVEL" "$SCORE_REASON" "$SCORE_ATTACHED"
                printf 'run %s/%s FAIL %s [%s] evidence=%s: %s\n' "$run" "$repeat" "$name" "$arm" "$SCORE_LEVEL" "$SCORE_REASON" >&2
            fi
            if [ "$rc" -ne 0 ]; then
                printf 'note: agent exited %s for probe %s [%s] run %s (transcript kept)\n' "$rc" "$name" "$arm" "$run" >&2
            fi
        done

        probe_arm_stats "$name" "$arm"
        if [ "$STAT_VERDICT" = PASS ]; then
            summary_lines+=("PASS $name [$arm]: n=$STAT_N passes=$STAT_PASSES median=$STAT_MEDIAN range=$STAT_RANGE wilson95=$STAT_CI")
            printf 'PASS %s [%s]: n=%s passes=%s median=%s range=%s wilson95=%s\n' \
                "$name" "$arm" "$STAT_N" "$STAT_PASSES" "$STAT_MEDIAN" "$STAT_RANGE" "$STAT_CI" >&2
        else
            reason=""
            for i in "${!rec_probe[@]}"; do
                if [ "${rec_probe[$i]}" = "$name" ] && [ "${rec_arm[$i]}" = "$arm" ] && [ -n "${rec_reason[$i]}" ]; then
                    reason=${rec_reason[$i]}
                    break
                fi
            done
            summary_lines+=("FAIL $name [$arm]: n=$STAT_N passes=$STAT_PASSES median=$STAT_MEDIAN range=$STAT_RANGE wilson95=$STAT_CI${reason:+: $reason}")
            if [ "$arm" = "$(primary_arm)" ]; then
                failed_probes=$((failed_probes + 1))
            fi
            printf 'FAIL %s [%s]: n=%s passes=%s median=%s range=%s wilson95=%s%s\n' \
                "$name" "$arm" "$STAT_N" "$STAT_PASSES" "$STAT_MEDIAN" "$STAT_RANGE" "$STAT_CI" "${reason:+: $reason}" >&2
        fi

        if [ "$keep" -eq 1 ]; then
            printf 'kept sandbox: %s\n' "$sandbox" >&2
        else
            rm -rf "$sandbox"
        fi
        current_sandbox=""
    done
}

# ---------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------

# Pairwise McNemar counts: PAIR_M, PAIR_B (reference only passes),
# PAIR_C (treatment only passes), PAIR_BOTH_PASS, PAIR_BOTH_FAIL.
pair_counts() {
    local ref=$1 treatment=$2 probe run s1 s2
    PAIR_M=0
    PAIR_B=0
    PAIR_C=0
    PAIR_BOTH_PASS=0
    PAIR_BOTH_FAIL=0
    while IFS= read -r probe; do
        for ((run = 1; run <= repeat; run++)); do
            s1=$(lookup_score "$probe" "$ref" "$run")
            s2=$(lookup_score "$probe" "$treatment" "$run")
            if [ "$s1" = x ] || [ "$s2" = x ]; then
                continue
            fi
            PAIR_M=$((PAIR_M + 1))
            if [ "$s1" = 1 ] && [ "$s2" = 1 ]; then
                PAIR_BOTH_PASS=$((PAIR_BOTH_PASS + 1))
            elif [ "$s1" = 0 ] && [ "$s2" = 0 ]; then
                PAIR_BOTH_FAIL=$((PAIR_BOTH_FAIL + 1))
            elif [ "$s1" = 1 ]; then
                PAIR_B=$((PAIR_B + 1))
            else
                PAIR_C=$((PAIR_C + 1))
            fi
        done
    done < <(unique_rec_probes)
}

reference_arm() {
    if contains baseline "${arms[@]}"; then
        printf 'baseline'
    else
        printf '%s' "${arms[0]}"
    fi
}

append_comparisons() {
    local ref treatment
    [ ${#arms[@]} -gt 1 ] || return 0
    ref=$(reference_arm)
    for treatment in "${arms[@]}"; do
        [ "$treatment" = "$ref" ] && continue
        pair_counts "$ref" "$treatment"
        [ "$PAIR_M" -gt 0 ] || continue
        mcnemar_stats "$PAIR_B" "$PAIR_C"
        summary_lines+=("mcnemar $ref vs $treatment: pairs=$PAIR_M both_pass=$PAIR_BOTH_PASS both_fail=$PAIR_BOTH_FAIL $ref-only=$PAIR_B $treatment-only=$PAIR_C p=$MCN_P significant=$MCN_SIG")
    done
}

arm_totals() {
    local arm=$1 i
    local -a scores
    scores=()
    TOTAL_N=0
    TOTAL_PASSES=0
    for i in "${!rec_probe[@]}"; do
        if [ "${rec_arm[$i]}" = "$arm" ]; then
            TOTAL_N=$((TOTAL_N + 1))
            TOTAL_PASSES=$((TOTAL_PASSES + rec_score[i]))
            scores+=("${rec_score[$i]}")
        fi
    done
    TOTAL_MEDIAN=$(median_of ${scores[@]+"${scores[@]}"})
    TOTAL_RANGE=$(range_of ${scores[@]+"${scores[@]}"})
    TOTAL_CI=$(wilson_interval "$TOTAL_PASSES" "$TOTAL_N")
}

# expect frontmatter of an already parsed probe, by name.
probe_expect() {
    local name=$1 file="$probes_dir/$1.md" saved
    if [ ! -f "$file" ]; then
        printf ''
        return
    fi
    saved=$PROBE_EXPECT
    parse_probe "$file"
    printf '%s' "$PROBE_EXPECT"
    PROBE_EXPECT=$saved
}

json_report() {
    local first probe arm i j levels runs arm_first run_first ref treatment
    printf '{\n'
    printf '  "schema": "probe-report/v2",\n'
    printf '  "timestamp": "%s",\n' "$(json_escape "${timestamp:-dry-run}")"
    printf '  "agent": "%s",\n' "$(json_escape "$agent")"
    printf '  "cli_version": "%s",\n' "$(json_escape "$(agent_version)")"
    printf '  "model": "%s",\n' "$(json_escape "$(probe_model)")"
    printf '  "repeat": %s,\n' "$repeat"
    printf '  "isolation": "%s",\n' "$(json_escape "$isolation")"
    printf '  "arms": ['
    first=1
    for arm in "${arms[@]}"; do
        if [ "$first" -eq 0 ]; then
            printf ', '
        fi
        printf '"%s"' "$(json_escape "$arm")"
        first=0
    done
    printf '],\n'

    arm_totals "$(primary_arm)"
    printf '  "primary_arm": "%s",\n' "$(json_escape "$(primary_arm)")"
    printf '  "n": %s,\n' "$TOTAL_N"
    printf '  "passes": %s,\n' "$TOTAL_PASSES"
    printf '  "median": %s,\n' "$TOTAL_MEDIAN"
    printf '  "range": "%s",\n' "$TOTAL_RANGE"
    printf '  "wilson95": {"lower": %s, "upper": %s},\n' "${TOTAL_CI% *}" "${TOTAL_CI#* }"

    printf '  "probes": [\n'
    first=1
    while IFS= read -r probe; do
        if [ "$first" -eq 0 ]; then
            printf ',\n'
        fi
        first=0
        if [ -z "$(probe_expect "$probe")" ]; then
            printf '    {"name": "%s", "negative": true, "arms": [' "$(json_escape "$probe")"
        else
            printf '    {"name": "%s", "negative": false, "arms": [' "$(json_escape "$probe")"
        fi
        arm_first=1
        for arm in "${arms[@]}"; do
            probe_arm_stats "$probe" "$arm"
            [ "$STAT_N" -gt 0 ] || continue
            if [ "$arm_first" -eq 0 ]; then
                printf ', '
            fi
            arm_first=0
            printf '{"arm": "%s", "n": %s, "passes": %s, "median": %s, "range": "%s", "wilson95": {"lower": %s, "upper": %s}, "verdict": "%s", "evidence_levels": [' \
                "$(json_escape "$arm")" "$STAT_N" "$STAT_PASSES" "$STAT_MEDIAN" "$STAT_RANGE" \
                "${STAT_CI% *}" "${STAT_CI#* }" "$STAT_VERDICT"
            levels=""
            runs=""
            for i in "${!rec_probe[@]}"; do
                if [ "${rec_probe[$i]}" = "$probe" ] && [ "${rec_arm[$i]}" = "$arm" ]; then
                    if [ -n "$levels" ]; then
                        levels="$levels, "
                        runs="$runs, "
                    fi
                    levels="$levels${rec_level[$i]}"
                    runs="$runs{\"run\": ${rec_run[$i]}, \"score\": ${rec_score[$i]}, \"evidence\": ${rec_level[$i]}, \"attached\": \"$(json_escape "${rec_attached[$i]}")\"}"
                fi
            done
            printf '%s], "runs": [%s]}' "$levels" "$runs"
        done
        printf ']}'
    done < <(unique_rec_probes)
    printf '\n  ],\n'

    printf '  "totals": ['
    first=1
    for arm in "${arms[@]}"; do
        arm_totals "$arm"
        if [ "$first" -eq 0 ]; then
            printf ', '
        fi
        first=0
        printf '{"arm": "%s", "n": %s, "passes": %s, "median": %s, "range": "%s", "wilson95": {"lower": %s, "upper": %s}}' \
            "$(json_escape "$arm")" "$TOTAL_N" "$TOTAL_PASSES" "$TOTAL_MEDIAN" "$TOTAL_RANGE" \
            "${TOTAL_CI% *}" "${TOTAL_CI#* }"
    done
    printf '],\n'

    printf '  "comparisons": ['
    first=1
    if [ ${#arms[@]} -gt 1 ]; then
        ref=$(reference_arm)
        for treatment in "${arms[@]}"; do
            [ "$treatment" = "$ref" ] && continue
            pair_counts "$ref" "$treatment"
            [ "$PAIR_M" -gt 0 ] || continue
            mcnemar_stats "$PAIR_B" "$PAIR_C"
            if [ "$first" -eq 0 ]; then
                printf ', '
            fi
            first=0
            printf '{"reference": "%s", "treatment": "%s", "pairs": %s, "both_pass": %s, "both_fail": %s, "reference_only": %s, "treatment_only": %s, "mcnemar_p": "%s", "significant": "%s"}' \
                "$(json_escape "$ref")" "$(json_escape "$treatment")" "$PAIR_M" "$PAIR_BOTH_PASS" "$PAIR_BOTH_FAIL" "$PAIR_B" "$PAIR_C" "$MCN_P" "$MCN_SIG"
        done
    fi
    printf '],\n'

    printf '  "negative": ['
    first=1
    while IFS= read -r probe; do
        [ -z "$(probe_expect "$probe")" ] || continue
        for arm in "${arms[@]}"; do
            if [ "$first" -eq 0 ]; then
                printf ', '
            fi
            first=0
            printf '{"probe": "%s", "arm": "%s", "runs": [' "$(json_escape "$probe")" "$(json_escape "$arm")"
            run_first=1
            for i in "${!rec_probe[@]}"; do
                if [ "${rec_probe[$i]}" = "$probe" ] && [ "${rec_arm[$i]}" = "$arm" ]; then
                    if [ "$run_first" -eq 0 ]; then
                        printf ', '
                    fi
                    run_first=0
                    printf '{"run": %s, "attachments": %s}' "${rec_run[$i]}" "$(attachment_count "${rec_attached[$i]}")"
                fi
            done
            printf ']}'
        done
    done < <(unique_rec_probes)
    printf ']\n'
    printf '}\n'
}

attachment_count() {
    local list=$1 count=0 item
    for item in $list; do
        count=$((count + 1))
    done
    printf '%s' "$count"
}

write_reports() {
    local f_md="$report_dir/summary.md" f_json="$report_dir/summary.json"
    {
        printf '# Probe summary\n\n'
        printf -- '- agent: %s\n' "$agent"
        printf -- '- cli version: %s\n' "$(agent_version)"
        printf -- '- model: %s\n' "$(probe_model)"
        printf -- '- arms: %s\n' "$(join_by ', ' "${arms[@]}")"
        printf -- '- repeat: %s\n' "$repeat"
        printf -- '- isolation: %s\n\n' "$isolation"
        for line in ${summary_lines[@]+"${summary_lines[@]}"}; do
            printf -- '- %s\n' "$line"
        done
    } >"$f_md"
    json_report >"$f_json"
}

# ---------------------------------------------------------------------------
# Self tests
# ---------------------------------------------------------------------------

check_score() {
    local desc=$1 want=$2 transcript=$3 sandbox=$4 expect_raw=$5 forbid_raw=$6 got
    if score_run "$transcript" "$sandbox" "$expect_raw" "$forbid_raw"; then
        got=0
    else
        got=1
    fi
    if [ "$got" -eq "$want" ]; then
        printf 'selftest ok: %s\n' "$desc"
    else
        printf 'selftest FAIL: %s (exit %s, want %s, reason: %s)\n' "$desc" "$got" "$want" "$SCORE_REASON" >&2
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
    local saved_agent saved_isolation
    if ! isolation_available bwrap; then
        printf 'selftest skip: bwrap not available for the isolation check\n'
        return
    fi
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/probe-isolation.XXXXXX")
    sandbox="$tmp/sandbox"
    mkdir -p "$sandbox"
    printf 'inside\n' >"$sandbox/inside.txt"
    printf 'outside\n' >"$tmp/outside.txt"

    saved_agent=$agent
    saved_isolation=$isolation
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

    printf -- '---\r\nexpect: [dioxus, rust-web]\r\nforbid: [rust-data]\r\n---\r\nPrompt body.\r\n' >"$tmp/crlf.md"
    parse_probe "$tmp/crlf.md"
    check_eq "CRLF expect flow list" "$PROBE_EXPECT" "dioxus, rust-web"
    check_eq "CRLF forbid flow list" "$PROBE_FORBID" "rust-data"
    check_eq "CRLF prompt" "$PROBE_PROMPT" "Prompt body."

    # Fake sandbox with an installed router and one domain skill.
    mkdir -p "$tmp/sandbox/.rust-super-skills/skills/rust-super-skills" \
        "$tmp/sandbox/.rust-super-skills/skills/rust-async"
    {
        printf -- '---\nrelated: [rust-async]\n---\n'
        printf "| Tokio, futures | \`rust-async\` |\n"
    } >"$tmp/sandbox/.rust-super-skills/skills/rust-super-skills/SKILL.md"
    printf 'rust-async\n' >"$tmp/sandbox/.rust-super-skills/skills/rust-async/SKILL.md"
    printf 'Read .rust-super-skills/skills/rust-super-skills/SKILL.md\n' >"$tmp/sandbox/AGENTS.md"
    mkdir -p "$tmp/no-rules"
    mkdir -p "$tmp/sandbox/.probe"

    cat >"$tmp/mention.md" <<'EOF'
## Routing
I would load rust-async and use tokio.
EOF
    cat >"$tmp/attach.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-async"}}
## Routing
Loaded rust-async; tokio select is cancellation-safe.
EOF
    cat >"$tmp/mcp.md" <<'EOF'
{"type":"tool_call","name":"get_skill","arguments":{"skill":"rust-async"}}
## Routing
rust-async explains tokio select.
EOF
    cat >"$tmp/trace-forbid.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-async"}}
available skills: rust-web
## Routing
Use rust-async for tokio.
EOF
    cat >"$tmp/negative.md" <<'EOF'
## Routing
No Rust skill applies; this is Python.
EOF
    cat >"$tmp/negative-attach.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"skill":"rust-async"}}
## Routing
No Rust skill applies.
EOF
    cat >"$tmp/deceptive.md" <<'EOF'
## Routing
I should attach the rust-async skill: [skill] rust-async, skill(rust-async),
"skills":[rust-async], attached skill rust-async. Then I will call the skill tool.
EOF
    cat >"$tmp/deceptive-mcp.md" <<'EOF'
## Routing
I will NOT call get_skill or route_and_load for rust-async; this is just prose.
EOF
    cat >"$tmp/deceptive-json.md" <<'EOF'
{"type":"text","text":"I will call get_skill for rust-async and attach [skill] rust-async"}
## Routing
A JSON text event is still not a tool call: rust-async, tokio.
EOF
    cat >"$tmp/r1.md" <<'EOF'
## Routing
Example only:
{"type":"tool_use","name":"Skill","input":{"command":"rust-async"}}
EOF
    cat >"$tmp/r2.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-web"},"error":"skill rust-async not found"}
## Routing
rust-async explained.
EOF
    cat >"$tmp/r2b.md" <<'EOF'
{"type":"function_call","name":"get_skill","arguments":"{\"skill\":\"rust-web\"}","error":"skill rust-async not found"}
## Routing
rust-async.
EOF
    cat >"$tmp/r2b-ok.md" <<'EOF'
{"type":"function_call","name":"get_skill","arguments":"{\"skill\":\"rust-async\"}"}
## Routing
rust-async.
EOF
    cat >"$tmp/boundary.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-webassembly"}}
## Routing
rust-web.
EOF
    cat >"$tmp/boundary-ok.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-web"}}
## Routing
rust-web.
EOF

    check_score "mention only is not success" 1 "$tmp/mention.md" "$tmp/sandbox" "rust-async, tokio" ""
    check_score "mention without a rule is not success" 1 "$tmp/mention.md" "$tmp/no-rules" "rust-async, tokio" ""
    check_score "free-text skill claims are not evidence" 1 "$tmp/deceptive.md" "$tmp/sandbox" "rust-async" ""
    check_score "free-text mcp claims are not evidence" 1 "$tmp/deceptive-mcp.md" "$tmp/sandbox" "rust-async" ""
    check_score "json text event is not a tool call" 1 "$tmp/deceptive-json.md" "$tmp/sandbox" "rust-async, tokio" ""
    check_score "tool-call inside the answer is not evidence" 1 "$tmp/r1.md" "$tmp/sandbox" "rust-async" ""
    check_score "error text is not a tool argument" 1 "$tmp/r2.md" "$tmp/sandbox" "rust-async" ""
    check_score "string-encoded arguments do not leak later fields" 1 "$tmp/r2b.md" "$tmp/sandbox" "rust-async" ""
    check_score "string-encoded arguments are decoded" 0 "$tmp/r2b-ok.md" "$tmp/sandbox" "rust-async" ""
    check_score "id substring is not a token match" 1 "$tmp/boundary.md" "$tmp/sandbox" "rust-web" ""
    check_score "exact id token matches" 0 "$tmp/boundary-ok.md" "$tmp/sandbox" "rust-web" ""
    if command -v jq >/dev/null 2>&1; then
        cat >"$tmp/nested.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"opts":{"deep":1},"command":"rust-async"}}
## Routing
rust-async and tokio.
EOF
        check_score "nested object before the id (jq)" 0 "$tmp/nested.md" "$tmp/sandbox" "rust-async, tokio" ""
        cat >"$tmp/two-args.md" <<'EOF'
{"type":"tool_use","name":"Skill","input":{"command":"rust-web"},"arguments":{"skill":"rust-async"}}
## Routing
rust-async and tokio.
EOF
        check_score "the first argument payload wins (jq)" 1 "$tmp/two-args.md" "$tmp/sandbox" "rust-async, tokio" ""
    else
        printf 'selftest skip: jq not available for the JSON argument tests\n'
    fi
    check_score "skill tool attach passes" 0 "$tmp/attach.md" "$tmp/sandbox" "rust-async, tokio" "rust-web"
    check_score "mcp get_skill passes" 0 "$tmp/mcp.md" "$tmp/sandbox" "rust-async, tokio" ""
    check_score "forbidden term in the answer fails" 1 "$tmp/attach.md" "$tmp/sandbox" "rust-async" "rust-async"
    check_score "trace text is not the answer" 0 "$tmp/trace-forbid.md" "$tmp/sandbox" "rust-async, tokio" "rust-web"
    check_score "negative probe with no attachment" 0 "$tmp/negative.md" "$tmp/sandbox" "" "rust-web"
    check_score "negative probe with an attachment" 1 "$tmp/negative-attach.md" "$tmp/sandbox" "" ""
    printf 'attach skill rust-async\n' >"$tmp/sandbox/.probe/activations.jsonl"
    check_score "sentinel attach counts as evidence" 0 "$tmp/attach.md" "$tmp/sandbox" "rust-async" ""
    check_score "sentinel attachment fails the negative probe" 1 "$tmp/negative.md" "$tmp/sandbox" "" ""
    rm -f "$tmp/sandbox/.probe/activations.jsonl"

    check_eq "median odd majority" "$(median_of 0 1 1)" "1"
    check_eq "median odd unanimous" "$(median_of 1 1 1)" "1"
    check_eq "median even split" "$(median_of 1 0)" "0.5"
    check_eq "median even agreement" "$(median_of 1 1 0 0)" "0.5"
    check_eq "median verdict majority" "$(median_verdict 1 1 0)" "PASS"
    check_eq "median verdict tie fails" "$(median_verdict 1 0)" "FAIL"
    check_eq "median verdict minority" "$(median_verdict 1 0 0)" "FAIL"
    check_eq "range" "$(range_of 1 0 1)" "0..1"
    check_eq "isolation none always available" "$(isolation_available none && printf yes)" "yes"

    # Wilson 95%, floored on both ends. Small n: the issue fixtures.
    check_eq "wilson 10/10" "$(wilson_interval 10 10)" "0.722 1.000"
    check_eq "wilson 14/14" "$(wilson_interval 14 14)" "0.784 1.000"
    check_eq "wilson 29/29" "$(wilson_interval 29 29)" "0.883 1.000"
    check_eq "wilson 0/10" "$(wilson_interval 0 10)" "0.000 0.277"
    check_eq "wilson 5/10" "$(wilson_interval 5 10)" "0.236 0.763"
    check_eq "wilson 1/2" "$(wilson_interval 1 2)" "0.094 0.905"
    # Large n: regression fixtures for the int64 overflow (values from the
    # exact Wilson formula, floored).
    check_eq "wilson 1500/3000" "$(wilson_interval 1500 3000)" "0.482 0.517"
    check_eq "wilson 1234/2500" "$(wilson_interval 1234 2500)" "0.474 0.513"
    check_eq "wilson 10000/10000" "$(wilson_interval 10000 10000)" "0.999 1.000"

    # Exact McNemar with five printed decimals and an exact 0.05 decision.
    mcnemar_stats 0 0
    check_eq "mcnemar no pairs" "$MCN_P" "1.00000"
    mcnemar_stats 0 5
    check_eq "mcnemar 0/5" "$MCN_P" "0.06250"
    mcnemar_stats 5 5
    check_eq "mcnemar symmetric" "$MCN_P" "1.00000"
    mcnemar_stats 0 20
    check_eq "mcnemar 0/20 underflows the display" "$MCN_P" "<0.00001"
    check_eq "mcnemar 0/20 is significant" "$MCN_SIG" "yes"
    # (10,22) is 0.050102: it must not cross below 0.05 when printed.
    mcnemar_stats 10 22
    check_eq "mcnemar 10/22 p" "$MCN_P" "0.05010"
    check_eq "mcnemar 10/22 is not significant" "$MCN_SIG" "no"
    # (25,42) has m > 60 and p = 0.049800: exact enough to stay significant.
    mcnemar_stats 25 42
    check_eq "mcnemar 25/42 p" "$MCN_P" "0.04980"
    check_eq "mcnemar 25/42 is significant" "$MCN_SIG" "yes"
    mcnemar_stats 30 40
    check_eq "mcnemar 30/40 p" "$MCN_P" "0.28197"
    check_eq "mcnemar 30/40 is not significant" "$MCN_SIG" "no"

    # Repeat parsing is decimal and bounded (no octal, no int64 wrap).
    parse_repeat 008
    check_eq "repeat 008 is decimal 8" "$REPEAT_VALUE" "8"
    parse_repeat 010
    check_eq "repeat 010 is decimal 10" "$REPEAT_VALUE" "10"
    if (parse_repeat 99999999999999999999) >/dev/null 2>&1; then
        printf 'selftest FAIL: repeat overflow accepted\n' >&2
        self_test_failed=1
    else
        printf 'selftest ok: repeat overflow rejected\n'
    fi
    if (parse_repeat 0) >/dev/null 2>&1; then
        printf 'selftest FAIL: repeat 0 accepted\n' >&2
        self_test_failed=1
    else
        printf 'selftest ok: repeat 0 rejected\n'
    fi

    # The rule must be a routing-table row, not `related:` frontmatter.
    mkdir -p "$tmp/rule-sandbox/.rust-super-skills/skills/rust-super-skills" \
        "$tmp/rule-sandbox/.rust-super-skills/skills/rust-async"
    printf -- '---\nrelated: [rust-async]\n---\n# Router\n' >"$tmp/rule-sandbox/.rust-super-skills/skills/rust-super-skills/SKILL.md"
    printf 'Read .rust-super-skills/skills/rust-super-skills/SKILL.md\n' >"$tmp/rule-sandbox/AGENTS.md"
    check_eq "related frontmatter is not a routing rule" \
        "$(rule_in_context "$tmp/rule-sandbox" rust-async && printf yes || printf no)" "no"
    printf "| Tokio | \`rust-async\` |\n" >>"$tmp/rule-sandbox/.rust-super-skills/skills/rust-super-skills/SKILL.md"
    check_eq "routing table row is a rule" \
        "$(rule_in_context "$tmp/rule-sandbox" rust-async && printf yes || printf no)" "yes"

    # MCP stub: JSON-RPC id types are echoed and the skill comes from the
    # arguments, never from another substring of the line.
    write_mcp_stub >"$tmp/mcp-stub.sh"
    mkdir -p "$tmp/mcp-sandbox/.rust-super-skills/skills/rust-async" \
        "$tmp/mcp-sandbox/.rust-super-skills/skills/rust-web"
    mcp_out=$(cd "$tmp/mcp-sandbox" && printf '%s\n%s\n%s\n' \
        '{"jsonrpc":"2.0","id":"req-1","method":"tools/call","params":{"name":"get_skill","arguments":{"skill":"rust-async"}}}' \
        '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_skill","arguments":{"skill":"rust-web"},"note":"rust-async"}}' \
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_skill","arguments":{"id":"rust-async"}}}' |
        sh "$tmp/mcp-stub.sh")
    case "$mcp_out" in
        *'"id":"req-1"'*) printf 'selftest ok: mcp stub echoes a string id\n' ;;
        *)
            printf 'selftest FAIL: mcp stub did not echo the string id: %s\n' "$mcp_out" >&2
            self_test_failed=1
            ;;
    esac
    case "$mcp_out" in
        *'"id":7'*) printf 'selftest ok: mcp stub echoes a numeric id\n' ;;
        *)
            printf 'selftest FAIL: mcp stub did not echo the numeric id: %s\n' "$mcp_out" >&2
            self_test_failed=1
            ;;
    esac
    check_eq "mcp stub attributes the argument skill" \
        "$(sed -n '1p' "$tmp/mcp-sandbox/.probe/activations.jsonl")" "mcp get_skill rust-async"
    check_eq "mcp stub ignores unrelated substrings" \
        "$(sed -n '2p' "$tmp/mcp-sandbox/.probe/activations.jsonl")" "mcp get_skill rust-web"
    check_eq "mcp stub keeps the root id" \
        "$(printf '%s\n' "$mcp_out" | sed -n '3p')" \
        '{"jsonrpc":"2.0","id":5,"result":{"content":[{"type":"text","text":"loaded rust-async"}]}}'

    # Probe names with spaces must not be word-split in the JSON report.
    rec_probe=("space probe" "space probe")
    rec_arm=(rule rule)
    rec_run=(1 2)
    rec_score=(1 0)
    rec_level=(3 1)
    rec_reason=("" "")
    rec_attached=("rust-async" "")
    repeat=2
    timestamp=selftest
    json_probe=$(json_report)
    check_eq "space probe stays one JSON entry" \
        "$(printf '%s' "$json_probe" | grep -c -F '"name": "space probe"')" "1"
    check_eq "json braces balance" \
        "$(printf '%s' "$json_probe" | tr -cd '{' | wc -c | tr -d ' ')" \
        "$(printf '%s' "$json_probe" | tr -cd '}' | wc -c | tr -d ' ')"
    rec_probe=()
    rec_arm=()
    rec_run=()
    rec_score=()
    rec_level=()
    rec_reason=()
    rec_attached=()
    repeat=1
    timestamp=""

    rm -rf "$tmp"
    run_isolation_self_test
    if [ "$self_test_failed" -ne 0 ]; then
        printf 'selftest: FAILED\n' >&2
        exit 1
    fi
    printf 'selftest: OK\n'
}

# Full pipeline with the stub agent: mention-only must FAIL and real load
# evidence must PASS. Requires cargo (the pack is installed like a real probe).
run_e2e() {
    local tmp saved_agent saved_report saved_repeat
    local -a saved_arms
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/probe-e2e.XXXXXX")
    saved_agent=$agent
    saved_report=$report_dir
    saved_repeat=$repeat
    saved_arms=(${arms[@]+"${arms[@]}"})
    report_dir="$tmp/reports"
    mkdir -p "$report_dir"
    agent=stub
    repeat=1
    arms=(rule)

    cat >"$tmp/probe.md" <<'EOF'
---
expect: rust-async, tokio
forbid: rust-web
---
Explain Tokio select cancellation.
EOF
    cat >"$tmp/negative.md" <<'EOF'
---
expect:
forbid: rust-web
---
Write a Python CSV helper.
EOF
    printf '## Routing\nI would use rust-async and tokio select.\n' >"$tmp/mention.md"
    printf '{"type":"tool_use","name":"Skill","input":{"command":"rust-async"}}\n## Routing\nrust-async: tokio select is cancellation-safe.\n' >"$tmp/attach.md"
    printf '## Routing\nNo Rust skill applies; this is Python.\n' >"$tmp/negative-pass.md"
    printf '{"type":"tool_use","name":"Skill","input":{"skill":"rust-async"}}\n## Routing\nNo Rust skill applies.\n' >"$tmp/negative-fail.md"

    rec_probe=()
    rec_arm=()
    rec_run=()
    rec_score=()
    rec_level=()
    rec_reason=()
    rec_attached=()
    summary_lines=()
    failed_probes=0

    PROBE_STUB_TRANSCRIPT="$tmp/mention.md"
    run_probe "$tmp/probe.md" e2e-mention
    check_eq "e2e mention-only fails" "$(lookup_score e2e-mention rule 1)" "0"

    PROBE_STUB_TRANSCRIPT="$tmp/attach.md"
    run_probe "$tmp/probe.md" e2e-attach
    check_eq "e2e attach evidence passes" "$(lookup_score e2e-attach rule 1)" "1"

    PROBE_STUB_TRANSCRIPT="$tmp/negative-pass.md"
    run_probe "$tmp/negative.md" e2e-negative-pass
    check_eq "e2e negative probe without attachments passes" "$(lookup_score e2e-negative-pass rule 1)" "1"

    PROBE_STUB_TRANSCRIPT="$tmp/negative-fail.md"
    run_probe "$tmp/negative.md" e2e-negative-fail
    check_eq "e2e negative probe with an attachment fails" "$(lookup_score e2e-negative-fail rule 1)" "0"

    agent=$saved_agent
    report_dir=$saved_report
    repeat=$saved_repeat
    arms=(${saved_arms[@]+"${saved_arms[@]}"})
    rm -rf "$tmp"
    if [ "$self_test_failed" -ne 0 ]; then
        printf 'e2e: FAILED\n' >&2
        exit 1
    fi
    printf 'e2e: OK\n'
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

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
        --arm)
            [ $# -ge 2 ] || die "--arm needs a value"
            arms+=("$2")
            shift 2
            ;;
        --repeat)
            [ $# -ge 2 ] || die "--repeat needs a value"
            parse_repeat "$2"
            repeat=$REPEAT_VALUE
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
        --json)
            json_out=1
            shift
            ;;
        --self-test)
            self_test=1
            shift
            ;;
        --e2e)
            e2e=1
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

# Normalize arms: default rule, keep the first occurrence order.
if [ ${#arms[@]} -eq 0 ]; then
    arms=(rule)
else
    normalized=()
    for arm in "${arms[@]}"; do
        case "$arm" in
            baseline | hook | mcp | rule) ;;
            *) die "unknown arm: $arm (use: baseline, hook, mcp, rule)" ;;
        esac
        if ! contains "$arm" ${normalized[@]+"${normalized[@]}"}; then
            normalized+=("$arm")
        fi
    done
    arms=("${normalized[@]}")
fi

case "$agent" in
    all)
        [ "$dry_run" -eq 1 ] || die "--agent all is only valid with --dry-run"
        ;;
    stub)
        [ "$e2e" -eq 1 ] || die "agent 'stub' is internal and only used by --e2e"
        ;;
    opencode | codex | claude | gemini | cursor | copilot | zed | windsurf | continue | aider | amp) ;;
    antigravity)
        command -v antigravity >/dev/null 2>&1 || die "antigravity CLI not found; $(agent_hint)"
        ;;
    *)
        die "unknown agent: $agent (use: opencode, codex, claude, gemini, cursor, copilot, zed, windsurf, continue, aider, amp, antigravity, all)"
        ;;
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

if [ "$e2e" -eq 1 ]; then
    run_e2e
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

if [ "$dry_run" -eq 1 ]; then
    if [ "$agent" = all ]; then
        for matrix_agent in "${AGENT_MATRIX[@]}"; do
            agent=$matrix_agent
            check_arm_agent
            for file in "${probe_files[@]}"; do
                print_dry_run "$file" "$(basename "$file" .md)"
            done
        done
        if command -v antigravity >/dev/null 2>&1; then
            agent=antigravity
            check_arm_agent
            for file in "${probe_files[@]}"; do
                print_dry_run "$file" "$(basename "$file" .md)"
            done
        fi
        exit 0
    fi
    check_arm_agent
    for file in "${probe_files[@]}"; do
        print_dry_run "$file" "$(basename "$file" .md)"
    done
    exit 0
fi

timestamp=$(date '+%Y%m%d-%H%M%S')
report_dir="$reports_root/$timestamp"
mkdir -p "$report_dir"
bin=$(agent_bin)
if [ "$agent" != stub ] && ! command -v "$bin" >/dev/null 2>&1; then
    die "agent CLI not available: $bin not found on PATH; $(agent_hint)"
fi

check_arm_agent
for file in "${probe_files[@]}"; do
    run_probe "$file" "$(basename "$file" .md)"
done

append_comparisons
arm_totals "$(primary_arm)"
summary_lines+=("overall [$(primary_arm)]: n=$TOTAL_N passes=$TOTAL_PASSES median=$TOTAL_MEDIAN range=$TOTAL_RANGE wilson95=$TOTAL_CI")

write_reports

if [ "$json_out" -eq 1 ]; then
    json_report
else
    printf '\n== probe summary (%s) ==\n' "$agent"
    for line in ${summary_lines[@]+"${summary_lines[@]}"}; do
        printf '%s\n' "$line"
    done
    printf 'transcripts: %s\n' "$report_dir"
    printf 'summary: %s/summary.md\n' "$report_dir"
fi

if [ "$failed_probes" -ne 0 ]; then
    printf 'result: %s probe(s) failed\n' "$failed_probes" >&2
    exit 1
fi
printf 'result: all probes passed\n' >&2