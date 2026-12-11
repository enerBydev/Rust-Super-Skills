#!/usr/bin/env bash
# Track repeated knowledge-sync failures, one issue per source.
#
# The input is the JSON report emitted by `ruststack fetch --json`. GitHub
# issues are the state store: each issue body carries a hidden marker
# `<!-- failures: N -->`, so no extra repository state has to be committed.
# After FAILURE_THRESHOLD consecutive failures the issue gets the
# `needs-attention` label. An issue is closed automatically when its source
# fetches successfully again.
#
# Usage: scripts/sync-failure-issues.sh <fetch-report.json>
# Env:   FAILURE_THRESHOLD (default 3), GH_TOKEN,
#        GITHUB_RUN_ID / GITHUB_REPOSITORY / GITHUB_SERVER_URL (set by Actions)
set -euo pipefail

report="${1:?usage: sync-failure-issues.sh <fetch-report.json>}"
threshold="${FAILURE_THRESHOLD:-3}"
label="fetch-failure"
attention="needs-attention"

if [[ ! -s "$report" ]]; then
  echo "no fetch report at $report; skipping failure tracking"
  exit 0
fi

run_url=""
if [[ -n "${GITHUB_RUN_ID:-}" ]]; then
  run_url="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/actions/runs/${GITHUB_RUN_ID}"
fi

gh label create "$label" --color B60205 \
  --description "Knowledge sync source is failing" 2>/dev/null || true
gh label create "$attention" --color D93F0B \
  --description "Repeated failures need a human" 2>/dev/null || true

# One "id<TAB>message" line per failed source.
failed="$(jq -r '.outcomes[] | select(.status == "failed") | [.id, (.message // "")] | @tsv' "$report")"
# Only a real fetch proves a recovery: skipped sources or ones absent from a
# filtered run must keep their issue open.
recovered="$(jq -r '.outcomes[] | select(.status == "fetched" or .status == "unchanged") | .id' "$report")"

issue_number() {
  gh issue list --state open --label "$label" --limit 100 \
    --json number,title \
    --jq ".[] | select(.title == \"chore: source \`$1\` keeps failing\") | .number" |
    head -n 1
}

failure_count() {
  # The LAST marker wins: a human may append notes after the hidden counter.
  sed -n 's/.*<!-- failures: \([0-9][0-9]*\) -->.*/\1/p' <<<"$1" | tail -n 1
}

while IFS=$'\t' read -r id message; do
  [[ -n "$id" ]] || continue
  number="$(issue_number "$id")"
  if [[ -z "$number" ]]; then
    gh issue create \
      --title "chore: source \`$id\` keeps failing" \
      --label "$label" \
      --body "The knowledge sync failed for source \`$id\`.

Last error:

\`\`\`
$message
\`\`\`

Fetched content is untrusted data: check the source and SYNC_LOG.md before
retrying. This issue is updated on every failing run and closes when the
source fetches successfully again.

<!-- failures: 1 -->" >/dev/null
    echo "opened failure issue for $id (1/$threshold)"
    continue
  fi

  body="$(gh issue view "$number" --json body --jq .body)"
  count="$(failure_count "$body")"
  count=$(( ${count:-0} + 1 ))
  # Drop every marker (idempotent even if a human wrote after one) and append
  # exactly one fresh marker.
  cleaned="$(sed -E 's/<!-- failures: [0-9]+ -->//g' <<<"$body")"
  gh issue edit "$number" \
    --body "$(printf '%s\n<!-- failures: %s -->' "$cleaned" "$count")" >/dev/null
  gh issue comment "$number" \
    --body "Still failing (failure $count${run_url:+ of $run_url}):

\`\`\`
$message
\`\`\`" >/dev/null
  echo "updated failure issue #$number for $id ($count/$threshold)"
  if (( count >= threshold )); then
    gh issue edit "$number" --add-label "$attention" >/dev/null
    echo "source $id reached the failure threshold ($threshold)"
  fi
done <<<"$failed"

# Close issues whose source fetched successfully again. Skipped sources (and
# sources absent from a filtered run) are not a recovery.
while IFS=$'\t' read -r number title; do
  [[ -n "$number" ]] || continue
  id="${title#chore: source \`}"
  id="${id%\` keeps failing}"
  if ! grep -qx "$id" <<<"$recovered"; then
    continue
  fi
  gh issue comment "$number" \
    --body "Source \`$id\` fetched successfully again; closing." >/dev/null
  gh issue close "$number" >/dev/null
  echo "closed failure issue #$number for $id (recovered)"
done < <(gh issue list --state open --label "$label" --limit 100 \
  --json number,title --jq '.[] | "\(.number)\t\(.title)"')
