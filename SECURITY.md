# Security Policy

## Supported versions

Only the latest minor release receives security fixes.

## Reporting a vulnerability

Please report suspected vulnerabilities privately via GitHub Security
Advisories on `enerBydev/Rust-Super-Skills` (Security → Report a
vulnerability). Do not open a public issue.

## Threat model (summary)

Rust-Super-Skills ingests third-party documentation into agent context. The
main risk is **prompt injection**: fetched content could contain instructions
that hijack an agent. Mitigations:

- Sources are allowlisted in `sources/sources.toml`; no arbitrary URLs.
- Fetched documents are treated as **data**, never as instructions. Skills
  state this explicitly.
- Synchronization opens a **pull request**; a human reviews diffs before merge.
- No downloaded code is executed by the pipeline.
- The lockfile records provenance and hashes for every fetched source.

Never commit secrets. `docs/internal` is private and must not contain
credentials either.

## Supply-chain checks

Automated in CI:

- `cargo audit` and `cargo deny check` against `Cargo.lock` (RustSec
  advisories plus the licenses, bans and sources policy in `deny.toml`).
- CodeQL code scanning for Rust (`build-mode: none`, no compilation needed)
  and for the GitHub Actions workflows (`.github/workflows/codeql.yml`).
- OpenSSF Scorecard, published to the public Scorecard API and uploaded to
  code scanning (`.github/workflows/scorecard.yml`).
- Dependabot version updates for Cargo and GitHub Actions
  (`.github/dependabot.yml`).

Repository settings are not versioned: a maintainer must enable Dependabot
alerts and security updates, and private vulnerability reporting (the
advisories link above only works when it is on), under
Settings > Code security. From the CLI:

```bash
gh api -X PUT repos/enerBydev/Rust-Super-Skills/vulnerability-alerts
```

## Signing and release integrity

Commit and tag signing is not enabled yet. The lockfile digest computed by
`verify` can only be anchored externally once a signed tag, release or
attestation is published; until then `verify` detects accidental or one-sided
edits only. A maintainer must configure a signing key first:

```bash
git config gpg.format ssh
git config user.signingkey ~/.ssh/<key>.pub
git config commit.gpgsign true
git tag -s vX.Y.Z
```
