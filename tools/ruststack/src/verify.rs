//! Integrity verification: re-hash the knowledge snapshot and compare it with
//! the committed lockfile. Detects manual edits or corruption that `index`
//! cannot see (the index only checks its own manifests).

use std::fs;

use anyhow::Result;
use serde::Serialize;

use crate::config::FetchSpec;
use crate::fetch::{LockFile, hash_tree, sha256};
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct VerifyIssue {
    pub source: String,
    pub reason: String,
    pub expected: String,
    pub actual: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct VerifyReport {
    pub checked: usize,
    pub issues: Vec<VerifyIssue>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Verify every lockfile entry against the files on disk.
pub fn run(project: &Project) -> Result<VerifyReport> {
    let lock = LockFile::load(&project.lock_path())?;
    let mut report = VerifyReport::default();
    for (id, entry) in &lock.sources {
        report.checked += 1;
        let Some(source) = project.sources.source(id) else {
            report.issues.push(VerifyIssue {
                source: id.clone(),
                reason: "source is in the lockfile but not declared in sources.toml".to_string(),
                expected: entry.hash.clone(),
                actual: None,
            });
            continue;
        };
        let root = project.references_dir().join(&source.domain).join(id);
        let actual = match &source.fetch {
            FetchSpec::RawGit { .. } => {
                if root.is_dir() {
                    Some(hash_tree(&root)?.2)
                } else {
                    None
                }
            }
            FetchSpec::Http { dest, .. } => {
                fs::read(root.join(dest)).ok().map(|bytes| sha256(&bytes))
            }
            FetchSpec::CratesApi { .. } => fs::read(root.join("crate.json"))
                .ok()
                .map(|bytes| sha256(&bytes)),
        };
        match actual {
            Some(actual) if actual == entry.hash => {}
            Some(actual) => report.issues.push(VerifyIssue {
                source: id.clone(),
                reason: "content hash differs (manual edit or corruption)".to_string(),
                expected: entry.hash.clone(),
                actual: Some(actual),
            }),
            None => report.issues.push(VerifyIssue {
                source: id.clone(),
                reason: "snapshot files are missing".to_string(),
                expected: entry.hash.clone(),
                actual: None,
            }),
        }
    }
    Ok(report)
}

/// Human-readable verify report.
pub fn render_human(report: &VerifyReport) -> String {
    let mut out = format!(
        "verify: {} source(s), {} issue(s)\n",
        report.checked,
        report.issues.len()
    );
    for issue in &report.issues {
        out.push_str(&format!("  [issue] {}: {}\n", issue.source, issue.reason));
        out.push_str(&format!("          expected {}\n", issue.expected));
        out.push_str(&format!(
            "          actual   {}\n",
            issue.actual.as_deref().unwrap_or("-")
        ));
    }
    if report.issues.is_empty() {
        out.push_str("  snapshot matches the lockfile\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::{LockEntry, LockFile};
    use crate::test_support::project_with_sources;

    fn lock_with(hash: &str) -> LockFile {
        LockFile {
            version: 1,
            sources: [(
                "demo".to_string(),
                LockEntry {
                    fetched_at: "2026-01-01T00:00:00Z".to_string(),
                    hash: hash.to_string(),
                    files: 1,
                    bytes: 5,
                    crate_version: None,
                },
            )]
            .into_iter()
            .collect(),
        }
    }

    #[test]
    fn verifies_matching_snapshot() {
        let fixture = project_with_sources(vec![crate::test_support::http_source("demo")]);
        let dir = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.md"), "hello").unwrap();
        lock_with(&sha256(b"hello"))
            .save(&fixture.project.lock_path())
            .unwrap();
        let report = run(&fixture.project).unwrap();
        assert!(report.ok(), "{:?}", report.issues);
        assert_eq!(report.checked, 1);
    }

    #[test]
    fn detects_manual_edits_and_missing_files() {
        let fixture = project_with_sources(vec![crate::test_support::http_source("demo")]);
        let dir = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.md"), "hello").unwrap();
        lock_with(&sha256(b"hello"))
            .save(&fixture.project.lock_path())
            .unwrap();

        fs::write(dir.join("x.md"), "tampered").unwrap();
        let report = run(&fixture.project).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("hash differs"));

        fs::remove_dir_all(&dir).unwrap();
        let report = run(&fixture.project).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("missing"));
    }

    #[test]
    fn detects_undeclared_lock_entry() {
        let fixture = project_with_sources(Vec::new());
        lock_with("abc").save(&fixture.project.lock_path()).unwrap();
        let report = run(&fixture.project).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("not declared"));
    }
}
