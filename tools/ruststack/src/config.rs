//! Source registry (`sources/sources.toml`): the single source of truth for
//! what knowledge enters the pack and how it is fetched.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Domains a source (and a skill) may belong to. Keeping this closed prevents
/// typo-driven directories such as `ui/` vs `UI/`.
pub const DOMAINS: &[&str] = &["core", "async", "web", "ui", "data", "tooling", "meta"];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SourcesFile {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default, rename = "source")]
    pub sources: Vec<Source>,
}

impl SourcesFile {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn source(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|source| source.id == id)
    }

    /// Semantic validation of the registry. Returns human-readable errors.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        for (label, value) in [
            ("references_dir", &self.settings.references_dir),
            ("cache_dir", &self.settings.cache_dir),
            ("lock_file", &self.settings.lock_file),
            ("metrics_file", &self.settings.metrics_file),
        ] {
            if value.trim().is_empty() {
                errors.push(format!("settings.{label} must not be empty"));
            }
            if Path::new(value).is_absolute() || value.split('/').any(|part| part == "..") {
                errors.push(format!(
                    "settings.{label} must be a relative path inside the project (got `{value}`)"
                ));
            }
        }
        if self.settings.max_file_bytes == 0 {
            errors.push("settings.max_file_bytes must be greater than zero".to_string());
        }
        if self.settings.max_skill_lines == 0 {
            errors.push("settings.max_skill_lines must be greater than zero".to_string());
        }
        if self.settings.max_bundle_bytes == 0 {
            errors.push("settings.max_bundle_bytes must be greater than zero".to_string());
        }

        for source in &self.sources {
            if source.id.trim().is_empty() {
                errors.push("source with empty id".to_string());
            } else if !source
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                errors.push(format!(
                    "source `{}`: id must be a lowercase slug (a-z, 0-9, -)",
                    source.id
                ));
            }
            if !seen.insert(source.id.clone()) {
                errors.push(format!("duplicate source id `{}`", source.id));
            }
            if !DOMAINS.contains(&source.domain.as_str()) {
                errors.push(format!(
                    "source `{}`: unknown domain `{}` (allowed: {})",
                    source.id,
                    source.domain,
                    DOMAINS.join(", ")
                ));
            }
            if source.license.trim().is_empty() {
                errors.push(format!("source `{}`: license is required", source.id));
            }
            if source.url.trim().is_empty() {
                errors.push(format!("source `{}`: url is required", source.id));
            }
            if source.max_file_bytes == Some(0) {
                errors.push(format!(
                    "source `{}`: max_file_bytes must be greater than zero",
                    source.id
                ));
            }
            match &source.fetch {
                FetchSpec::RawGit { repo, include, .. } => {
                    if repo.trim().is_empty() {
                        errors.push(format!("source `{}`: raw-git repo is required", source.id));
                    }
                    if include.is_empty() {
                        errors.push(format!(
                            "source `{}`: raw-git needs at least one include glob",
                            source.id
                        ));
                    }
                }
                FetchSpec::Http {
                    url,
                    dest,
                    version_from,
                } => {
                    if !(url.starts_with("http://") || url.starts_with("https://")) {
                        errors.push(format!(
                            "source `{}`: http url must start with http(s)://",
                            source.id
                        ));
                    }
                    if dest.trim().is_empty() || dest.contains("..") {
                        errors.push(format!(
                            "source `{}`: http dest must be a non-empty relative file name",
                            source.id
                        ));
                    }
                    if version_from
                        .as_deref()
                        .is_some_and(|krate| krate.trim().is_empty())
                    {
                        errors.push(format!(
                            "source `{}`: http version_from must name a crate",
                            source.id
                        ));
                    }
                }
                FetchSpec::CratesApi { krate } => {
                    if krate.trim().is_empty() {
                        errors.push(format!(
                            "source `{}`: crates-api krate is required",
                            source.id
                        ));
                    }
                }
            }
        }
        errors
    }
}

/// Pack-wide settings with safe defaults.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub references_dir: String,
    pub cache_dir: String,
    pub lock_file: String,
    pub metrics_file: String,
    pub stale_after_days: u64,
    pub max_file_bytes: u64,
    pub max_skill_lines: u64,
    /// Byte budget for a self-contained install (`--with-references`).
    pub max_bundle_bytes: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            references_dir: "references".to_string(),
            cache_dir: ".cache/ruststack".to_string(),
            lock_file: ".ruststack/lock.json".to_string(),
            metrics_file: ".ruststack/metrics.jsonl".to_string(),
            stale_after_days: 60,
            max_file_bytes: 2_000_000,
            max_skill_lines: 500,
            max_bundle_bytes: 64 * 1024 * 1024,
        }
    }
}

/// One canonical documentation source.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub domain: String,
    pub url: String,
    pub license: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Per-source cap on any fetched file. `None` falls back to
    /// `settings.max_file_bytes`.
    #[serde(default)]
    pub max_file_bytes: Option<u64>,
    pub fetch: FetchSpec,
}

fn default_priority() -> u8 {
    3
}

fn default_enabled() -> bool {
    true
}

/// How a source is ingested. The discriminator is the `mode` key in TOML.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum FetchSpec {
    RawGit {
        repo: String,
        include: Vec<String>,
        #[serde(default)]
        branch: Option<String>,
    },
    Http {
        url: String,
        dest: String,
        /// Crate whose resolved version fills the `{version}` and `{line}`
        /// placeholders in `url` (`{line}` is the compatibility line, e.g.
        /// `0.7.10 -> 0.7`).
        #[serde(default)]
        version_from: Option<String>,
    },
    CratesApi {
        krate: String,
    },
}

impl FetchSpec {
    pub fn mode(&self) -> &'static str {
        match self {
            FetchSpec::RawGit { .. } => "raw-git",
            FetchSpec::Http { .. } => "http",
            FetchSpec::CratesApi { .. } => "crates-api",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> SourcesFile {
        toml::from_str(input).unwrap()
    }

    #[test]
    fn parses_each_fetch_mode_with_defaults() {
        let file = parse(
            r#"
            [settings]
            stale_after_days = 7

            [[source]]
            id = "a"
            name = "A"
            kind = "book"
            domain = "core"
            url = "https://example.com"
            license = "MIT"
            fetch = { mode = "raw-git", repo = "https://github.com/x/y.git", include = ["src/*.md"] }

            [[source]]
            id = "b"
            name = "B"
            kind = "docs"
            domain = "web"
            url = "https://example.com"
            license = "MIT"
            fetch = { mode = "http", url = "https://example.com/llms.txt", dest = "llms.txt" }

            [[source]]
            id = "c"
            name = "C"
            kind = "crate"
            domain = "meta"
            url = "https://crates.io/crates/c"
            license = "MIT"
            fetch = { mode = "crates-api", krate = "c" }
            "#,
        );
        assert_eq!(file.settings.stale_after_days, 7);
        assert_eq!(file.settings.references_dir, "references");
        assert_eq!(file.settings.max_bundle_bytes, 67_108_864);
        assert_eq!(file.sources.len(), 3);
        assert!(file.sources[0].enabled);
        assert_eq!(file.sources[0].priority, 3);
        assert!(file.sources[0].max_file_bytes.is_none());
        assert_eq!(file.sources[1].fetch.mode(), "http");
        match &file.sources[1].fetch {
            FetchSpec::Http { version_from, .. } => assert!(version_from.is_none()),
            other => panic!("expected http, got {other:?}"),
        }
        assert!(file.validate().is_empty(), "{:?}", file.validate());
    }

    #[test]
    fn parses_http_version_from() {
        let file = parse(
            r#"
            [[source]]
            id = "docs"
            name = "Docs"
            kind = "docs"
            domain = "ui"
            url = "https://example.com"
            license = "MIT"
            fetch = { mode = "http", url = "https://example.com/{line}/llms.txt", dest = "llms.txt", version_from = "dioxus" }
            "#,
        );
        match &file.sources[0].fetch {
            FetchSpec::Http { version_from, .. } => {
                assert_eq!(version_from.as_deref(), Some("dioxus"));
            }
            other => panic!("expected http, got {other:?}"),
        }
        assert!(file.validate().is_empty(), "{:?}", file.validate());
    }

    #[test]
    fn parses_per_source_max_file_bytes_override() {
        let file = parse(
            r#"
            [[source]]
            id = "big"
            name = "Big"
            kind = "docs"
            domain = "ui"
            url = "https://example.com"
            license = "MIT"
            max_file_bytes = 4_000_000
            fetch = { mode = "http", url = "https://example.com/llms-full.txt", dest = "llms-full.txt" }
            "#,
        );
        assert_eq!(file.sources[0].max_file_bytes, Some(4_000_000));
        assert!(file.validate().is_empty(), "{:?}", file.validate());
    }

    #[test]
    fn validate_rejects_zero_max_file_bytes() {
        let file = parse(
            r#"
            [[source]]
            id = "bad"
            name = "Bad"
            kind = "docs"
            domain = "core"
            url = "https://example.com"
            license = "MIT"
            max_file_bytes = 0
            fetch = { mode = "http", url = "https://example.com/x.txt", dest = "x.txt" }
            "#,
        );
        let errors = file.validate();
        assert!(
            errors.iter().any(|e| e.contains("max_file_bytes")),
            "{errors:?}"
        );
    }

    #[test]
    fn validate_rejects_zero_max_bundle_bytes() {
        let file = parse(
            r#"
            [settings]
            max_bundle_bytes = 0
            "#,
        );
        let errors = file.validate();
        assert!(
            errors.iter().any(|e| e.contains("max_bundle_bytes")),
            "{errors:?}"
        );
    }

    #[test]
    fn validate_catches_duplicates_bad_domains_and_paths() {
        let file = parse(
            r#"
            [settings]
            references_dir = "../escape"

            [[source]]
            id = "dup"
            name = "A"
            kind = "book"
            domain = "nope"
            url = "https://example.com"
            license = "MIT"
            fetch = { mode = "http", url = "ftp://x", dest = "x.txt" }

            [[source]]
            id = "dup"
            name = "B"
            kind = "book"
            domain = "core"
            url = "https://example.com"
            license = "MIT"
            fetch = { mode = "raw-git", repo = "r", include = [] }
            "#,
        );
        let errors = file.validate();
        assert!(errors.iter().any(|e| e.contains("duplicate source id")));
        assert!(errors.iter().any(|e| e.contains("unknown domain")));
        assert!(errors.iter().any(|e| e.contains("settings.references_dir")));
        assert!(errors.iter().any(|e| e.contains("http url")));
        assert!(errors.iter().any(|e| e.contains("include glob")));
    }
}
