# Releasing

The release is cut from a tag by a maintainer. Automation opens the GitHub
Release; it never creates tags or moves them.

## Version sources

The same `X.Y.Z` must appear in three places:

1. `VERSION` at the repository root.
2. `[workspace.package] version` in `Cargo.toml`.
3. A `## [X.Y.Z]` section in `CHANGELOG.md`.

`scripts/release-notes.sh vX.Y.Z` checks all three and prints the changelog
section; the release workflow refuses to continue when they disagree. The
submodule ordering (docs first, main repository last) is described in
`docs/internal/release/process.md` in the private docs repository.

## Before tagging

- [ ] `scripts/quality-gate.sh` is green.
- [ ] Move the `[Unreleased]` entries of `CHANGELOG.md` into
      `## [X.Y.Z] - YYYY-MM-DD` and bump `VERSION` and `Cargo.toml`.
- [ ] Commit `release: vX.Y.Z` on `main`.
- [ ] Create the annotated tag (`git tag -a vX.Y.Z -m "vX.Y.Z"`) and push it
      (`git push origin vX.Y.Z`).

## Automated GitHub Release

`.github/workflows/release.yml` triggers when a `vX.Y.Z` tag is pushed, or
manually (*Run workflow* with an existing tag):

1. Checks out the tagged commit (`fetch-depth: 0` so the tag exists on manual
   runs).
2. Runs `scripts/release-notes.sh vX.Y.Z` and writes the notes to a file.
3. Opens the GitHub Release with `gh release create --verify-tag`. An existing
   Release is left untouched, so re-runs are safe.

Nothing is published to crates.io: this repository distributes content, not a
crate. If that changes, add the publish step to the same workflow behind a
protected environment.

## Release notes template

The automated notes are the changelog section. Use this template for the
announcement post and when a Release needs a hand-written summary:

```markdown
## Highlights

- ...

## Added / Changed / Fixed

- ...

## Upgrade notes

- ...

## Thanks

- @...
```

## Dissemination checklist

- [ ] GitHub Release published (automated).
- [ ] Public docs updated when the release changes them
      (`docs/public`: roadmap, reference).
- [ ] Announcement post (short, links to the Release and to the docs site).
- [ ] This Week in Rust: submit the Release link at
      <https://thisweekinrust.rs/> or open a PR against the TWiR repository
      adding it to the "Project/Tooling Updates" section.
- [ ] Optional: social post and GitHub Discussions announcement.

## Rollback

- Wrong notes: edit the Release; never move a published tag.
- Release with a bug: publish `vX.Y.Z+1` (patch) following the same process.
