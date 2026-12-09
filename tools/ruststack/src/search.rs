//! Full-text search over the knowledge snapshot: the retrieval primitive an
//! agent needs before it can "observe" upstream documentation.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;
use walkdir::WalkDir;

use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct SearchReport {
    pub query: String,
    pub hits: Vec<SearchHit>,
    pub files_scanned: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub query: String,
    pub domain: Option<String>,
    pub source: Option<String>,
    pub limit: usize,
}

impl SearchOptions {
    fn effective_limit(&self) -> usize {
        if self.limit == 0 { 50 } else { self.limit }
    }
}

/// Case-insensitive substring search across `references/`, optionally filtered
/// by domain and source id.
pub fn run(project: &Project, options: &SearchOptions) -> Result<SearchReport> {
    let mut report = SearchReport {
        query: options.query.clone(),
        hits: Vec::new(),
        files_scanned: 0,
        truncated: false,
    };
    let needle = options.query.trim().to_lowercase();
    let root = project.references_dir();
    if needle.is_empty() || !root.is_dir() {
        return Ok(report);
    }
    let limit = options.effective_limit();

    let mut files: Vec<PathBuf> = WalkDir::new(&root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    files.sort();

    'files: for path in files {
        let relative = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(domain) = &options.domain
            && !relative.starts_with(&format!("{domain}/"))
        {
            continue;
        }
        if let Some(source) = &options.source
            && !relative.split('/').nth(1).is_some_and(|id| id == source)
        {
            continue;
        }
        if fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
            > project.max_file_bytes_for(relative.split('/').nth(1).unwrap_or_default())
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue; // binary or non-UTF8
        };
        report.files_scanned += 1;
        for (offset, line) in content.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                report.hits.push(SearchHit {
                    path: format!("references/{relative}"),
                    line: offset + 1,
                    text: line.trim().chars().take(240).collect(),
                });
                if report.hits.len() >= limit {
                    report.truncated = true;
                    break 'files;
                }
            }
        }
    }
    Ok(report)
}

/// Human-readable search report.
pub fn render_human(report: &SearchReport) -> String {
    let mut out = format!(
        "search: \"{}\" {} hit(s) across {} scanned file(s){}\n",
        report.query,
        report.hits.len(),
        report.files_scanned,
        if report.truncated { " (truncated)" } else { "" }
    );
    for hit in &report.hits {
        out.push_str(&format!("  {}:{}: {}\n", hit.path, hit.line, hit.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn options(query: &str) -> SearchOptions {
        SearchOptions {
            query: query.to_string(),
            ..SearchOptions::default()
        }
    }

    #[test]
    fn finds_case_insensitive_matches() {
        let fixture = project_with_sources(Vec::new());
        let ui = fixture.project.references_dir().join("ui/dioxus-docs");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("llms.txt"), "Dioxus Signals\nuse_signal hook\n").unwrap();
        let web = fixture.project.references_dir().join("web/axum");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("routing.md"), "signals are not axum\n").unwrap();

        let report = run(&fixture.project, &options("SIGNAL")).unwrap();
        assert_eq!(report.hits.len(), 3);
        assert_eq!(report.files_scanned, 2);
        assert!(report.hits[0].path.contains("references/"));
    }

    #[test]
    fn filters_by_domain_and_source() {
        let fixture = project_with_sources(Vec::new());
        let ui = fixture.project.references_dir().join("ui/dioxus-docs");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("llms.txt"), "signal\n").unwrap();
        let web = fixture.project.references_dir().join("web/axum");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("routing.md"), "signal\n").unwrap();

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                domain: Some("ui".to_string()),
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.contains("dioxus-docs"));

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                source: Some("axum".to_string()),
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.contains("axum"));
    }

    #[test]
    fn honours_per_source_size_limit() {
        let mut source = crate::test_support::http_source("demo");
        source.max_file_bytes = Some(1);
        let fixture = project_with_sources(vec![source]);
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "ab").unwrap();
        let report = run(&fixture.project, &options("a")).unwrap();
        assert_eq!(report.files_scanned, 0);
    }

    #[test]
    fn respects_limit_and_empty_snapshot() {
        let fixture = project_with_sources(Vec::new());
        assert!(
            run(&fixture.project, &options("anything"))
                .unwrap()
                .hits
                .is_empty()
        );

        let core = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&core).unwrap();
        std::fs::write(core.join("doc.md"), "hit\nhit\nhit\n").unwrap();
        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "hit".to_string(),
                limit: 2,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 2);
        assert!(report.truncated);
    }
}
