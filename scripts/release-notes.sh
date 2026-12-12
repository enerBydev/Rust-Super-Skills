#!/usr/bin/env bash
# Print the CHANGELOG section for a release tag, after checking that the tag,
# VERSION and the workspace Cargo.toml agree.
#
# usage: scripts/release-notes.sh vX.Y.Z
#
# The release workflow feeds stdout to `gh release create --notes-file`;
# every inconsistency is reported on stderr with a non-zero exit.
set -euo pipefail
cd "$(dirname "$0")/.."

tag="${1:-}"
if [ -z "$tag" ]; then
  echo "usage: $0 vX.Y.Z" >&2
  exit 2
fi

version="${tag#v}"
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: '$tag' is not a vX.Y.Z tag" >&2
  exit 2
fi

fail() {
  echo "error: $*" >&2
  exit 1
}

file_version="$(tr -d '[:space:]' < VERSION)"
[ "$file_version" = "$version" ] ||
  fail "VERSION is '$file_version' but the tag is '$tag'"

cargo_version="$(
  sed -n '/^\[workspace.package\]/,/^\[/p' Cargo.toml |
    sed -n 's/^version = "\(.*\)"/\1/p' |
    head -n 1
)"
[ "$cargo_version" = "$version" ] ||
  fail "workspace Cargo.toml version is '${cargo_version:-missing}' but the tag is '$tag'"

# Keep the body of `## [X.Y.Z]` up to the next `## [` heading, trimming the
# blank lines that separate sections.
notes="$(
  awk -v version="$version" '
    index($0, "## [" version "]") == 1 { inside = 1; next }
    inside && /^## \[/ { exit }
    inside {
      lines[++count] = $0
      if ($0 ~ /[^[:space:]]/) last = count
    }
    END { for (i = 1; i <= last; i++) print lines[i] }
  ' CHANGELOG.md
)"

[ -n "$notes" ] || fail "CHANGELOG.md has no non-empty [$version] section"

printf '%s\n' "$notes"
