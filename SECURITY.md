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
