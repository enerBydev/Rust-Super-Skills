# Contributing

Thanks for improving Rust-Super-Skills. This repository is content-first:
changes usually touch Markdown, but the `ruststack` CLI is Rust and must stay
green.

## Workflow

1. Open an issue describing the gap (outdated knowledge, missing trigger,
   new source, adapter broken).
2. Create a branch: `git switch -c feat/<short-name>`.
3. Make the change. If you edited a skill, keep the YAML frontmatter contract:
   `name`, `description`, `version`, `domain`, `triggers`, `requires`,
   `related`, `sources`.
4. Run the quality gate:

   ```bash
   scripts/quality-gate.sh
   ```

5. Commit with [Conventional Commits](https://www.conventionalcommits.org/)
   (`feat:`, `fix:`, `docs:`, `chore:`).
6. Open a PR. Knowledge syncs from the automated pipeline are reviewed by a
   human before merge.

Releases are cut by maintainers after merge: see [RELEASING.md](RELEASING.md)
for the version bump, tag, release notes and dissemination process.

## Documentation

The public docs live in the `docs/public` submodule
([Rust-Super-Skills-docs.public](https://github.com/enerBydev/Rust-Super-Skills-docs.public)),
a plain-Markdown repository with no site tooling or CI of its own. The
superproject owns the pipeline:

- `.github/workflows/docs.yml` lints the docs Markdown with `ruststack lint`
  (local links and code fences; external links are checked weekly by
  `link-check.yml`) and builds the GitHub Pages site with Jekyll on every docs
  change. Deployment only happens from `main`.
- `scripts/stage-docs-site.sh <dir>` copies `docs/public` into a staging tree
  and generates the Jekyll `_config.yml`. Nothing is committed to the docs
  repository: no config, theme or workflow is added there.
- The site is served at <https://enerbydev.github.io/Rust-Super-Skills/> once
  Pages is enabled with *Source: GitHub Actions*.

Local preview (requires Ruby + Jekyll):

```bash
git submodule update --init docs/public
scripts/stage-docs-site.sh target/docs-site
gem install jekyll jekyll-relative-links jekyll-readme-index \
  jekyll-optional-front-matter jekyll-titles-from-headings
jekyll serve --source target/docs-site
```

The README demo GIF is a maintainer-provided terminal recording: the README
keeps a placeholder comment until that asset exists, so do not fabricate or
generate a fake one.

## Benchmarks

`ruststack` ships [criterion](https://bheisler.github.io/criterion.rs/book/)
benchmarks for its hot paths (frontmatter parsing, routing, search over a
snapshot, byte formatting) in `tools/ruststack/benches/core.rs`. They are a
local tool, not part of CI:

```bash
cargo bench -p ruststack
```

Use `cargo bench -p ruststack --bench core` to run only the criterion target.
The data is synthetic and local (temporary trees via `tempfile`); no network
is used. To only check that the benchmarks compile, run
`cargo bench --no-run`.

## Adding a knowledge source

Add an entry to `sources/sources.toml`:

```toml
[[source]]
id = "my-source"
name = "My Source"
kind = "docs"            # book | docs | blog | crate | repo
domain = "web"           # core | async | web | ui | data | tooling | meta
url = "https://example.com"
license = "MIT"
priority = 2
tags = ["topic"]
enabled = true
fetch = { mode = "http", url = "https://example.com/llms.txt", dest = "llms.txt" }
```

Then run `cargo run -p ruststack -- validate` and `fetch --source my-source`.

## Adding a skill

Create `skills/<name>/SKILL.md`, add it to the router `related` list and to
`evals/golden.toml`. Skills must answer: *when should an agent load this, and
what should it do next?* Rust code fences must parse (`lint` checks them with
rustfmt); mark pseudo-code as ```text.

## Code of conduct

Be respectful, assume good intent, and keep reviews about the work.
