//! Crate version drift between two lockfiles. This is the signal behind
//! "a new Dioxus line shipped: revisit pinned documentation".

use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use crate::fetch::LockFile;
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct VersionDrift {
    pub source: String,
    pub before: String,
    pub after: String,
    pub line_before: String,
    pub line_after: String,
}

#[derive(Debug, Default, Serialize)]
pub struct VersionDriftReport {
    pub checked: usize,
    pub drifts: Vec<VersionDrift>,
}

impl VersionDriftReport {
    pub fn has_drift(&self) -> bool {
        !self.drifts.is_empty()
    }
}

/// Compatibility line: `0.x` breaks on minor, `x.y` on major.
///
/// `"0.7.10" -> "0.7"`, `"1.2.3" -> "1"`, `"2" -> "2"`.
pub fn version_line(version: &str) -> String {
    let version = version.trim().trim_start_matches('v');
    let mut parts = version.split('.');
    let major = parts.next().unwrap_or_default();
    let minor = parts.next().unwrap_or("0");
    if major == "0" {
        format!("0.{minor}")
    } else {
        major.to_string()
    }
}

/// Compare the crate versions recorded in two lockfiles.
pub fn compare(base: &LockFile, head: &LockFile) -> VersionDriftReport {
    let mut report = VersionDriftReport::default();
    for (source, after_entry) in &head.sources {
        let Some(after) = after_entry.crate_version.as_deref() else {
            continue;
        };
        report.checked += 1;
        let Some(before) = base
            .sources
            .get(source)
            .and_then(|entry| entry.crate_version.as_deref())
        else {
            continue;
        };
        if version_line(before) != version_line(after) {
            report.drifts.push(VersionDrift {
                source: source.clone(),
                before: before.to_string(),
                after: after.to_string(),
                line_before: version_line(before),
                line_after: version_line(after),
            });
        }
    }
    report.drifts.sort_by(|a, b| a.source.cmp(&b.source));
    report
}

/// Compare the committed project lock against a baseline lockfile path.
pub fn run(project: &Project, base_path: &Path) -> Result<VersionDriftReport> {
    let base = LockFile::load(base_path)?;
    let head = LockFile::load(&project.lock_path())?;
    Ok(compare(&base, &head))
}

/// Human-readable drift report.
pub fn render_human(report: &VersionDriftReport) -> String {
    let mut out = format!(
        "version-drift: {} crate(s) checked, {} drift(s)\n",
        report.checked,
        report.drifts.len()
    );
    for drift in &report.drifts {
        out.push_str(&format!(
            "  [drift] {}: {} -> {} (line {} -> {})\n",
            drift.source, drift.before, drift.after, drift.line_before, drift.line_after
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::LockEntry;

    fn lock(entries: &[(&str, &str)]) -> LockFile {
        LockFile {
            version: 1,
            sources: entries
                .iter()
                .map(|(id, version)| {
                    (
                        id.to_string(),
                        LockEntry {
                            fetched_at: "2026-01-01T00:00:00Z".to_string(),
                            hash: "h".to_string(),
                            files: 1,
                            bytes: 1,
                            crate_version: Some(version.to_string()),
                            etag: None,
                            last_modified: None,
                            url: None,
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn lines_follow_semver_compatibility() {
        assert_eq!(version_line("0.7.10"), "0.7");
        assert_eq!(version_line("0.8.0"), "0.8");
        assert_eq!(version_line("1.2.3"), "1");
        assert_eq!(version_line("2.0.0"), "2");
        assert_eq!(version_line("v0.7.10"), "0.7");
        assert_eq!(version_line("2"), "2");
    }

    #[test]
    fn patch_bumps_are_not_drift_but_minor_zero_x_is() {
        let base = lock(&[("dioxus", "0.7.10"), ("axum", "0.8.1")]);
        let head = lock(&[("dioxus", "0.7.12"), ("axum", "0.8.4")]);
        assert!(!compare(&base, &head).has_drift());

        let head = lock(&[("dioxus", "0.8.0"), ("axum", "0.8.4")]);
        let report = compare(&base, &head);
        assert!(report.has_drift());
        assert_eq!(report.drifts.len(), 1);
        assert_eq!(report.drifts[0].source, "dioxus");
        assert_eq!(report.drifts[0].line_before, "0.7");
        assert_eq!(report.drifts[0].line_after, "0.8");
    }

    #[test]
    fn skips_sources_without_versions() {
        let base = lock(&[]);
        let mut head = lock(&[("rust-blog", "0.0.0")]);
        if let Some(entry) = head.sources.get_mut("rust-blog") {
            entry.crate_version = None;
        }
        let report = compare(&base, &head);
        assert_eq!(report.checked, 0);
        assert!(!report.has_drift());
    }
}
