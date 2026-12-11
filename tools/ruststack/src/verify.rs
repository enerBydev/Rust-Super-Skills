//! Integrity verification: re-hash the knowledge snapshot and compare it with
//! the committed lockfile. Detects manual edits or corruption that `index`
//! cannot see (the index only checks its own manifests).

use std::fs;

use anyhow::Result;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::config::FetchSpec;
use crate::fetch::{LockFile, hash_tree, hex, sha256};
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
    /// Canonical digest of the lockfile actually read from disk.
    pub digest: String,
    /// External anchor supplied by the caller, when any.
    pub expected_digest: Option<String>,
    /// Whether the anchor matched (`true` when no anchor was supplied).
    pub digest_ok: bool,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Canonical SHA-256 of the lockfile entries, independent of JSON formatting.
///
/// Entries are ordered by id (the lockfile is a `BTreeMap`), fields are
/// separated by NUL and entries by `0xFF`, so different field contents can
/// never concatenate into the same byte stream. `crate_version` is tagged
/// (`0` = absent, `1` + value = present) to keep `None` distinct from `""`.
pub fn lock_digest(lock: &LockFile) -> String {
    let mut hasher = Sha256::new();
    // Cover the schema version too: the digest must represent the whole file.
    hasher.update(lock.version.to_string().as_bytes());
    hasher.update([0u8]);
    for (id, entry) in &lock.sources {
        hasher.update(id.as_bytes());
        hasher.update([0u8]);
        hasher.update(entry.fetched_at.as_bytes());
        hasher.update([0u8]);
        hasher.update(entry.hash.as_bytes());
        hasher.update([0u8]);
        hasher.update(entry.files.to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(entry.bytes.to_string().as_bytes());
        hasher.update([0u8]);
        match &entry.crate_version {
            Some(version) => {
                hasher.update([1u8]);
                hasher.update(version.as_bytes());
            }
            None => hasher.update([0u8]),
        }
        hasher.update([0xffu8]);
    }
    hex(&hasher.finalize())
}

/// Verify every lockfile entry against the files on disk.
///
/// When `expected` is supplied (the external anchor: a signed tag, release
/// file or attestation), the canonical lockfile digest is compared against
/// it case-insensitively. A mismatch means the snapshot and the lockfile may
/// have been edited together, which per-file hashes cannot detect.
pub fn run(project: &Project, expected: Option<&str>) -> Result<VerifyReport> {
    let lock = LockFile::load(&project.lock_path())?;
    let digest = lock_digest(&lock);
    let mut report = VerifyReport {
        digest: digest.clone(),
        expected_digest: expected.map(str::to_string),
        digest_ok: true,
        ..VerifyReport::default()
    };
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
    if let Some(expected) = expected
        && !expected.eq_ignore_ascii_case(&digest)
    {
        report.digest_ok = false;
        report.issues.push(VerifyIssue {
            source: "lockfile".to_string(),
            reason: "lockfile digest does not match the expected anchor (the \
                     lockfile and the snapshot may have been edited together)"
                .to_string(),
            expected: expected.to_string(),
            actual: Some(digest),
        });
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
    out.push_str(&format!("digest: {}\n", report.digest));
    if let Some(expected) = &report.expected_digest {
        out.push_str(&format!(
            "anchor: {expected} ({})\n",
            if report.digest_ok { "ok" } else { "MISMATCH" }
        ));
    }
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

    fn lock_entries(entries: &[(&str, &str, Option<&str>)]) -> LockFile {
        LockFile {
            version: 1,
            sources: entries
                .iter()
                .map(|(id, hash, crate_version)| {
                    (
                        id.to_string(),
                        LockEntry {
                            fetched_at: "2026-01-01T00:00:00Z".to_string(),
                            hash: hash.to_string(),
                            files: 1,
                            bytes: 5,
                            crate_version: crate_version.map(str::to_string),
                            etag: None,
                            last_modified: None,
                            url: None,
                        },
                    )
                })
                .collect(),
        }
    }

    fn lock_with(hash: &str) -> LockFile {
        lock_entries(&[("demo", hash, None)])
    }

    #[test]
    fn lock_digest_is_stable_and_order_independent() {
        let first = lock_entries(&[("zeta", "b", None), ("alpha", "a", None)]);
        let second = lock_entries(&[("alpha", "a", None), ("zeta", "b", None)]);
        assert_eq!(lock_digest(&first), lock_digest(&second));
        assert_eq!(lock_digest(&first), lock_digest(&first.clone()));
        assert_eq!(lock_digest(&LockFile::default()).len(), 64);
    }

    #[test]
    fn lock_digest_changes_when_an_entry_changes() {
        let base = lock_entries(&[("demo", "a", None)]);

        let mut changed_hash = base.clone();
        changed_hash.sources.get_mut("demo").unwrap().hash = "b".to_string();
        assert_ne!(lock_digest(&base), lock_digest(&changed_hash));

        let mut changed_version = base.clone();
        changed_version
            .sources
            .get_mut("demo")
            .unwrap()
            .crate_version = Some("1.0.0".to_string());
        assert_ne!(lock_digest(&base), lock_digest(&changed_version));

        let mut changed_files = base.clone();
        changed_files.sources.get_mut("demo").unwrap().files = 2;
        assert_ne!(lock_digest(&base), lock_digest(&changed_files));

        let mut changed_schema = base.clone();
        changed_schema.version = 2;
        assert_ne!(lock_digest(&base), lock_digest(&changed_schema));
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
        let report = run(&fixture.project, None).unwrap();
        assert!(report.ok(), "{:?}", report.issues);
        assert_eq!(report.checked, 1);
        assert!(report.digest_ok);
        assert_eq!(report.expected_digest, None);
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
        let report = run(&fixture.project, None).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("hash differs"));

        fs::remove_dir_all(&dir).unwrap();
        let report = run(&fixture.project, None).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("missing"));
    }

    #[test]
    fn detects_undeclared_lock_entry() {
        let fixture = project_with_sources(Vec::new());
        lock_with("abc").save(&fixture.project.lock_path()).unwrap();
        let report = run(&fixture.project, None).unwrap();
        assert!(!report.ok());
        assert!(report.issues[0].reason.contains("not declared"));
    }

    #[test]
    fn stale_expected_digest_reports_anchor_issue() {
        let fixture = project_with_sources(vec![crate::test_support::http_source("demo")]);
        let dir = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.md"), "hello").unwrap();
        let lock = lock_with(&sha256(b"hello"));
        lock.save(&fixture.project.lock_path()).unwrap();
        let old_digest = lock_digest(&lock);

        // Coordinated edit: the lockfile hash and the snapshot content are
        // changed together, so per-source verification still passes.
        let mut edited = lock;
        edited.sources.get_mut("demo").unwrap().hash = sha256(b"tampered");
        edited.save(&fixture.project.lock_path()).unwrap();
        fs::write(dir.join("x.md"), "tampered").unwrap();

        let report = run(&fixture.project, Some(&old_digest)).unwrap();
        assert!(!report.ok());
        assert!(!report.digest_ok);
        assert_eq!(report.expected_digest.as_deref(), Some(old_digest.as_str()));
        let anchor = report
            .issues
            .iter()
            .find(|issue| issue.source == "lockfile")
            .expect("anchor issue");
        assert_eq!(anchor.expected, old_digest);
        assert_eq!(anchor.actual.as_deref(), Some(report.digest.as_str()));
        assert!(anchor.reason.contains("anchor"));
    }

    #[test]
    fn matching_expected_digest_passes_case_insensitively() {
        let fixture = project_with_sources(vec![crate::test_support::http_source("demo")]);
        let dir = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.md"), "hello").unwrap();
        let lock = lock_with(&sha256(b"hello"));
        lock.save(&fixture.project.lock_path()).unwrap();

        let digest = lock_digest(&lock);
        let upper = digest.to_uppercase();
        let report = run(&fixture.project, Some(&upper)).unwrap();
        assert!(report.ok(), "{:?}", report.issues);
        assert!(report.digest_ok);
        assert_eq!(report.digest, digest);
        assert_eq!(report.expected_digest.as_deref(), Some(upper.as_str()));
    }
}
