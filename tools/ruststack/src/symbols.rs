//! Symbol lookup index (C4).
//!
//! Primary source: rustdoc JSON (`cargo doc --output-format json`) found
//! anywhere under `references/`. Those files expose a `paths` map of public
//! items such as `axum::middleware::from_fn`, which is exactly what an agent
//! wants to resolve before opening a file.
//!
//! No rustdoc JSON ships in the pack today (the snapshot is Markdown plus
//! `crate.json` metadata). When none is present the index is built
//! best-effort from Markdown headings (`<source>::<file-stem>::<heading>`),
//! and the report says so. Adding real JSON later only needs a source whose
//! include glob picks the JSON up.

use std::collections::BTreeSet;
use std::fs;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use walkdir::WalkDir;

use crate::project::Project;

/// Generated index, relative to the pack root.
pub const INDEX_FILE: &str = ".ruststack/symbols.json";
const MAX_DOCS_CHARS: usize = 300;

#[derive(Debug, Serialize, Deserialize)]
pub struct SymbolIndex {
    pub version: u32,
    pub items: Vec<SymbolItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolItem {
    /// Canonical item path, e.g. `axum::middleware::from_fn`.
    pub path: String,
    /// Rustdoc item kind (`function`, `struct`, ...) or `doc-heading`.
    pub kind: String,
    /// Project-relative file (`references/...`).
    pub file: String,
    /// 1-based line for Markdown headings; `None` for rustdoc JSON.
    pub line: Option<usize>,
    /// Short doc excerpt when the source provides one.
    pub docs: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SymbolBuildReport {
    pub items: usize,
    pub rustdoc_files: usize,
    pub markdown_files: usize,
    pub index: String,
    pub written: bool,
}

#[derive(Debug, Serialize)]
pub struct SymbolQueryReport {
    pub symbol: String,
    pub matches: Vec<SymbolItem>,
    pub index: String,
}

impl SymbolBuildReport {
    /// True when the index came from real rustdoc JSON, false when it is the
    /// Markdown fallback.
    pub fn from_rustdoc(&self) -> bool {
        self.rustdoc_files > 0
    }
}

/// Build (or rebuild) `.ruststack/symbols.json`.
pub fn build(project: &Project) -> Result<SymbolBuildReport> {
    let references = project.references_dir();
    let mut items = Vec::new();
    let mut rustdoc_files = 0usize;
    let mut markdown_files = 0usize;
    let mut seen: BTreeSet<(String, String, Option<usize>)> = BTreeSet::new();

    if references.is_dir() {
        let mut files: Vec<_> = WalkDir::new(&references)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.into_path())
            .collect();
        files.sort();

        for path in files {
            let relative = path
                .strip_prefix(&references)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let display = format!("references/{relative}");
            let source = relative.split('/').nth(1).unwrap_or_default();
            if fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
                > project.max_file_bytes_for(source)
            {
                continue;
            }
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("json") => {
                    let Ok(content) = fs::read_to_string(&path) else {
                        continue;
                    };
                    let Ok(value) = serde_json::from_str::<Value>(&content) else {
                        continue;
                    };
                    let Some(paths) = value.get("paths").and_then(Value::as_object) else {
                        continue;
                    };
                    let index = value.get("index").and_then(Value::as_object);
                    rustdoc_files += 1;
                    for (id, entry) in paths {
                        let Some(segments) = entry.get("path").and_then(Value::as_array) else {
                            continue;
                        };
                        let segments: Vec<&str> =
                            segments.iter().filter_map(Value::as_str).collect();
                        if segments.is_empty() {
                            continue;
                        }
                        let item_path = segments.join("::");
                        let kind = entry
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("item")
                            .to_string();
                        let docs = index
                            .and_then(|index| index.get(id))
                            .and_then(|item| item.get("docs"))
                            .and_then(Value::as_str)
                            .map(excerpt);
                        if seen.insert((item_path.clone(), display.clone(), None)) {
                            items.push(SymbolItem {
                                path: item_path,
                                kind,
                                file: display.clone(),
                                line: None,
                                docs,
                            });
                        }
                    }
                }
                Some("md") => {
                    let Ok(content) = fs::read_to_string(&path) else {
                        continue;
                    };
                    markdown_files += 1;
                    let stem = path
                        .file_stem()
                        .map(|stem| slug(&stem.to_string_lossy()))
                        .unwrap_or_default();
                    for (offset, line) in content.lines().enumerate() {
                        let Some(title) = heading(line) else {
                            continue;
                        };
                        let item_path = heading_path(source, &stem, title);
                        let line_number = offset + 1;
                        if seen.insert((item_path.clone(), display.clone(), Some(line_number))) {
                            items.push(SymbolItem {
                                path: item_path,
                                kind: "doc-heading".to_string(),
                                file: display.clone(),
                                line: Some(line_number),
                                docs: Some(title.chars().take(MAX_DOCS_CHARS).collect()),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let index = SymbolIndex { version: 1, items };
    let path = project.path(INDEX_FILE);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_string_pretty(&index)?)?;
    Ok(SymbolBuildReport {
        items: index.items.len(),
        rustdoc_files,
        markdown_files,
        index: path.display().to_string(),
        written: true,
    })
}

/// Look up a symbol by exact path, `::` suffix or case-insensitive substring.
pub fn query(project: &Project, symbol: &str, limit: usize) -> Result<SymbolQueryReport> {
    let path = project.path(INDEX_FILE);
    if !path.is_file() {
        bail!("symbol index missing: run `ruststack symbols build` first");
    }
    let index: SymbolIndex = serde_json::from_str(
        &fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?,
    )
    .with_context(|| format!("parsing {}", path.display()))?;
    let needle = symbol.trim().to_lowercase();
    let mut matches: Vec<(u8, SymbolItem)> = index
        .items
        .into_iter()
        .filter_map(|item| {
            let lower = item.path.to_lowercase();
            let rank = if lower == needle {
                0
            } else if lower.ends_with(&format!("::{needle}")) {
                1
            } else if lower.contains(&needle) {
                2
            } else {
                return None;
            };
            Some((rank, item))
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path)));
    let mut matches: Vec<SymbolItem> = matches.into_iter().map(|(_, item)| item).collect();
    if limit > 0 {
        matches.truncate(limit);
    }
    Ok(SymbolQueryReport {
        symbol: symbol.to_string(),
        matches,
        index: path.display().to_string(),
    })
}

/// Item path for a Markdown heading: headings that already look like Rust
/// paths (`` `axum::middleware::from_fn` ``) are kept verbatim; the rest become
/// `<source>::<file-stem>::<slug>`.
fn heading_path(source: &str, stem: &str, title: &str) -> String {
    let cleaned = title.trim().trim_matches('`').trim();
    let looks_like_path = cleaned.contains("::")
        && cleaned
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '<' | '>' | ' '));
    if looks_like_path {
        return cleaned.replace(' ', "");
    }
    format!("{source}::{stem}::{}", slug(title))
}

/// First Markdown heading of a line (`#`, `##`, `###` only).
fn heading(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let rest = trimmed[hashes..].trim();
    if rest.is_empty() { None } else { Some(rest) }
}

/// Lowercase ASCII slug used to make heading text addressable. Underscores are
/// kept because Rust item names use them (`from_fn`).
fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn excerpt(docs: &str) -> String {
    let first: String = docs
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(MAX_DOCS_CHARS)
        .collect();
    first
}

/// Human-readable build report.
pub fn render_build(report: &SymbolBuildReport) -> String {
    format!(
        "symbols: {} item(s) from {} rustdoc JSON + {} Markdown file(s) -> {}\n",
        report.items, report.rustdoc_files, report.markdown_files, report.index
    ) + if report.from_rustdoc() {
        ""
    } else {
        "  note: no rustdoc JSON in references/; headings are a best-effort fallback\n"
    }
}

/// Human-readable query report.
pub fn render_query(report: &SymbolQueryReport) -> String {
    let mut out = format!(
        "symbols: \"{}\" -> {} match(es)\n",
        report.symbol,
        report.matches.len()
    );
    for item in &report.matches {
        out.push_str(&format!(
            "  {:<10} {}  ({}",
            item.kind, item.path, item.file
        ));
        if let Some(line) = item.line {
            out.push_str(&format!(":{line}"));
        }
        out.push_str(")\n");
        if let Some(docs) = &item.docs {
            out.push_str(&format!("             {docs}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn write_rustdoc(fixture: &crate::test_support::Fixture) {
        let dir = fixture.project.references_dir().join("web/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("rustdoc.json"),
            r#"{
                "format_version": 48,
                "index": {
                    "10": { "name": "from_fn", "docs": "Create middleware from an async function.\nMore." },
                    "11": { "name": "Router", "docs": null }
                },
                "paths": {
                    "10": { "crate_id": 0, "path": ["demo", "middleware", "from_fn"], "kind": "function" },
                    "11": { "crate_id": 0, "path": ["demo", "routing", "Router"], "kind": "struct" }
                }
            }"#,
        )
        .unwrap();
    }

    #[test]
    fn builds_from_rustdoc_json_and_queries_by_suffix() {
        let fixture = project_with_sources(Vec::new());
        write_rustdoc(&fixture);

        let report = build(&fixture.project).unwrap();
        assert!(report.from_rustdoc());
        assert_eq!(report.rustdoc_files, 1);
        assert_eq!(report.items, 2);

        let found = query(&fixture.project, "middleware::from_fn", 10).unwrap();
        assert_eq!(found.matches.len(), 1);
        assert_eq!(found.matches[0].path, "demo::middleware::from_fn");
        assert_eq!(found.matches[0].kind, "function");
        assert!(
            found.matches[0]
                .docs
                .as_deref()
                .unwrap()
                .contains("middleware")
        );

        let exact = query(&fixture.project, "demo::routing::Router", 10).unwrap();
        assert_eq!(exact.matches[0].path, "demo::routing::Router");
        assert!(render_query(&exact).contains("struct"));
    }

    #[test]
    fn falls_back_to_markdown_headings_without_rustdoc_json() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("web/axum");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("middleware.md"),
            "# Middleware\n\n## From Fn\n\n```rust\nfrom_fn(...)\n```\n",
        )
        .unwrap();

        let report = build(&fixture.project).unwrap();
        assert!(!report.from_rustdoc());
        assert_eq!(report.markdown_files, 1);
        assert!(render_build(&report).contains("best-effort fallback"));

        let found = query(&fixture.project, "axum::middleware::from-fn", 10).unwrap();
        assert_eq!(found.matches.len(), 1);
        assert_eq!(found.matches[0].kind, "doc-heading");
        assert_eq!(found.matches[0].line, Some(3));
    }

    #[test]
    fn query_before_build_is_an_actionable_error() {
        let fixture = project_with_sources(Vec::new());
        let err = query(&fixture.project, "axum::from_fn", 10).unwrap_err();
        assert!(err.to_string().contains("symbols build"));
    }

    #[test]
    fn markdown_headings_that_look_like_paths_stay_queryable() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("web/axum");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("middleware.md"),
            "## `axum::middleware::from_fn`\n",
        )
        .unwrap();

        build(&fixture.project).unwrap();
        let found = query(&fixture.project, "axum::middleware::from_fn", 10).unwrap();
        assert_eq!(found.matches.len(), 1);
        assert_eq!(found.matches[0].path, "axum::middleware::from_fn");
    }

    #[test]
    fn slug_and_heading_are_stable() {
        assert_eq!(slug("From Fn!"), "from-fn");
        assert_eq!(slug("from_fn"), "from_fn");
        assert_eq!(slug("  "), "");
        assert_eq!(heading("### Item"), Some("Item"));
        assert_eq!(heading("#### Deep"), None);
        assert_eq!(heading("text"), None);
    }
}
