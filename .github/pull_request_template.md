## Summary

<!-- What changed and why. Link the issue: Closes #... -->

## Type

- [ ] Skill content (`skills/`, `SKILL.md`)
- [ ] Knowledge source (`sources/`)
- [ ] CLI (`tools/ruststack`)
- [ ] Adapter / installation
- [ ] Docs (public or internal submodule)
- [ ] CI / tooling

## Checklist

- [ ] `scripts/quality-gate.sh` passes locally.
- [ ] Rust code fences parse (`lint`); pseudo-code is marked as `text`.
- [ ] Skill frontmatter is complete (`name`, `description`, `triggers`, `sources`).
- [ ] New sources declare a license and a canonical upstream URL.
- [ ] Fetched content is treated as data; no downloaded code executed.
- [ ] No secrets, tokens or private URLs.
- [ ] Docs submodule commits are pushed before bumping the gitlink.
- [ ] `CHANGELOG.md` updated when user-visible.

## Evidence

<!-- Commands run and their output summary, sandbox/probe results, screenshots. -->
