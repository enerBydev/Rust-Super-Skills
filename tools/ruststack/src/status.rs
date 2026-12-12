//! Health surface: freshness inventory ("monitor") and environment/structure
//! diagnostics ("observe"). Human and JSON renderings share one report type.

use std::fs;
use std::process::Command;

use anyhow::Result;
use serde::Serialize;

use crate::fetch::LockFile;
use crate::metrics::RunMetrics;
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct SourceStatus {
    pub id: String,
    pub name: String,
    pub domain: String,
    pub enabled: bool,
    pub fetched_at: Option<String>,
    pub age_days: Option<i64>,
    pub stale: bool,
    pub files: u64,
    pub bytes: u64,
    pub crate_version: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StatusReport {
    pub project_root: String,
    pub stale_after_days: u64,
    pub sources: Vec<SourceStatus>,
    pub stale_sources: usize,
    pub fetched_sources: usize,
    pub references_bytes: u64,
    pub skills: usize,
    pub docs_submodules: bool,
    pub inbox_entries: usize,
    pub last_run: Option<RunMetrics>,
}

/// Build the freshness/inventory report from the lockfile and disk.
pub fn status(project: &Project) -> Result<StatusReport> {
    let lock = LockFile::load(&project.lock_path())?;
    let mut sources = Vec::new();
    for source in &project.sources.sources {
        let entry = lock.sources.get(&source.id);
        let age = entry.and_then(|entry| age_days(&entry.fetched_at));
        let stale = age
            .map(|age| age > project.sources.settings.stale_after_days as i64)
            .unwrap_or(false);
        sources.push(SourceStatus {
            id: source.id.clone(),
            name: source.name.clone(),
            domain: source.domain.clone(),
            enabled: source.enabled,
            fetched_at: entry.map(|entry| entry.fetched_at.clone()),
            age_days: age,
            stale,
            files: entry.map(|entry| entry.files).unwrap_or(0),
            bytes: entry.map(|entry| entry.bytes).unwrap_or(0),
            crate_version: entry.and_then(|entry| entry.crate_version.clone()),
        });
    }
    let stale_sources = sources.iter().filter(|source| source.stale).count();
    let fetched_sources = sources
        .iter()
        .filter(|source| source.fetched_at.is_some())
        .count();
    let (_, references_bytes) = crate::index::tree_size(&project.references_dir())?;
    let docs_submodules = project.path("docs/public/README.md").is_file()
        && project.path("docs/internal/README.md").is_file();

    Ok(StatusReport {
        project_root: project.root.display().to_string(),
        stale_after_days: project.sources.settings.stale_after_days,
        sources,
        stale_sources,
        fetched_sources,
        references_bytes,
        skills: count_skills(project),
        docs_submodules,
        inbox_entries: count_inbox(project),
        last_run: RunMetrics::latest(&project.metrics_path()),
    })
}

fn age_days(fetched_at: &str) -> Option<i64> {
    let parsed = chrono::DateTime::parse_from_rfc3339(fetched_at).ok()?;
    Some(
        chrono::Utc::now()
            .signed_duration_since(parsed.with_timezone(&chrono::Utc))
            .num_days(),
    )
}

fn count_skills(project: &Project) -> usize {
    fs::read_dir(project.skills_dir())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().join("SKILL.md").is_file())
                .count()
        })
        .unwrap_or(0)
}

fn count_inbox(project: &Project) -> usize {
    fs::read_to_string(project.path("inbox/feedback.jsonl"))
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0)
}

/// Human-readable status table.
pub fn render_human(report: &StatusReport) -> String {
    let mut out = format!("status: {}\n", report.project_root);
    out.push_str(&format!(
        "  sources: {} declared, {} fetched, {} stale (threshold {} days)\n",
        report.sources.len(),
        report.fetched_sources,
        report.stale_sources,
        report.stale_after_days
    ));
    out.push_str(&format!(
        "  references: {} | skills: {} | docs submodules: {} | inbox: {}\n",
        crate::index::human_bytes(report.references_bytes),
        report.skills,
        if report.docs_submodules {
            "ok"
        } else {
            "missing"
        },
        report.inbox_entries
    ));
    if let Some(run) = &report.last_run {
        out.push_str(&format!(
            "  last run: {} in {} ms ({} errors)\n",
            run.command, run.duration_ms, run.errors
        ));
    }
    out.push_str(&format!(
        "\n{:<24} {:<9} {:>6} {:>10}  {:<20} {}\n",
        "SOURCE", "DOMAIN", "FILES", "BYTES", "FETCHED", "STATE"
    ));
    for source in &report.sources {
        let state = if !source.enabled {
            "disabled"
        } else if source.fetched_at.is_none() {
            "not fetched"
        } else if source.stale {
            "STALE"
        } else {
            "fresh"
        };
        out.push_str(&format!(
            "{:<24} {:<9} {:>6} {:>10}  {:<20} {}\n",
            source.id,
            source.domain,
            source.files,
            crate::index::human_bytes(source.bytes),
            source.fetched_at.as_deref().unwrap_or("-"),
            state
        ));
    }
    out
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    pub fn failed(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status == CheckStatus::Fail)
            .count()
    }

    pub fn warnings(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status == CheckStatus::Warn)
            .count()
    }

    pub fn passed(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status == CheckStatus::Ok)
            .count()
    }
}

/// Diagnose the environment and the pack. Fails only on hard problems:
/// missing tools required for ingestion or an invalid contract.
pub fn doctor(project: &Project) -> DoctorReport {
    let mut checks = vec![
        command_check("git", &["--version"], true),
        command_check("cargo", &["--version"], false),
    ];

    match crate::validate::validate(project) {
        Ok(report) if report.ok() => checks.push(DoctorCheck {
            name: "contract".to_string(),
            status: CheckStatus::Ok,
            detail: format!(
                "{} sources, {} skills valid",
                report.sources,
                report.skills.len()
            ),
        }),
        Ok(report) => checks.push(DoctorCheck {
            name: "contract".to_string(),
            status: CheckStatus::Fail,
            detail: report
                .errors
                .first()
                .cloned()
                .unwrap_or_else(|| "validation failed".to_string()),
        }),
        Err(err) => checks.push(DoctorCheck {
            name: "contract".to_string(),
            status: CheckStatus::Fail,
            detail: format!("{err:#}"),
        }),
    }

    checks.push(if project.references_dir().is_dir() {
        DoctorCheck {
            name: "references".to_string(),
            status: CheckStatus::Ok,
            detail: project.references_dir().display().to_string(),
        }
    } else {
        DoctorCheck {
            name: "references".to_string(),
            status: CheckStatus::Warn,
            detail: "no knowledge snapshot yet; run `ruststack fetch`".to_string(),
        }
    });

    checks.push(if project.lock_path().is_file() {
        DoctorCheck {
            name: "lockfile".to_string(),
            status: CheckStatus::Ok,
            detail: project.lock_path().display().to_string(),
        }
    } else {
        DoctorCheck {
            name: "lockfile".to_string(),
            status: CheckStatus::Warn,
            detail: "missing; provenance appears after the first fetch".to_string(),
        }
    });

    match status(project) {
        Ok(report) if report.stale_sources > 0 => checks.push(DoctorCheck {
            name: "freshness".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "{} stale source(s); run `ruststack fetch`",
                report.stale_sources
            ),
        }),
        Ok(_) => checks.push(DoctorCheck {
            name: "freshness".to_string(),
            status: CheckStatus::Ok,
            detail: "no stale sources".to_string(),
        }),
        Err(err) => checks.push(DoctorCheck {
            name: "freshness".to_string(),
            status: CheckStatus::Fail,
            detail: format!("{err:#}"),
        }),
    }

    checks.push(
        if project.path("docs/public/README.md").is_file()
            && project.path("docs/internal/README.md").is_file()
        {
            DoctorCheck {
                name: "docs".to_string(),
                status: CheckStatus::Ok,
                detail: "documentation submodules initialized".to_string(),
            }
        } else {
            DoctorCheck {
                name: "docs".to_string(),
                status: CheckStatus::Warn,
                detail: "run `git submodule update --init --recursive`".to_string(),
            }
        },
    );

    checks.push(if project.path("inbox").is_dir() {
        DoctorCheck {
            name: "inbox".to_string(),
            status: CheckStatus::Ok,
            detail: "feedback channel available".to_string(),
        }
    } else {
        DoctorCheck {
            name: "inbox".to_string(),
            status: CheckStatus::Warn,
            detail: "missing inbox/ directory".to_string(),
        }
    });

    DoctorReport { checks }
}

fn command_check(name: &str, args: &[&str], required: bool) -> DoctorCheck {
    match Command::new(name).args(args).output() {
        Ok(output) if output.status.success() => DoctorCheck {
            name: name.to_string(),
            status: CheckStatus::Ok,
            detail: String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("available")
                .to_string(),
        },
        Ok(output) => DoctorCheck {
            name: name.to_string(),
            status: if required {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            },
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        },
        Err(err) => DoctorCheck {
            name: name.to_string(),
            status: if required {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            },
            detail: format!("not runnable: {err}"),
        },
    }
}

/// Human-readable doctor report.
pub fn render_doctor(report: &DoctorReport) -> String {
    let mut out = format!(
        "doctor: {} ok, {} warnings, {} failed\n",
        report.passed(),
        report.warnings(),
        report.failed()
    );
    for check in &report.checks {
        let tag = match check.status {
            CheckStatus::Ok => "ok",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => "FAIL",
        };
        out.push_str(&format!("  [{tag:<4}] {}: {}\n", check.name, check.detail));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::{LockEntry, LockFile};
    use crate::test_support::project_with_sources;

    #[test]
    fn status_reports_freshness_from_lockfile() {
        let fixture = project_with_sources(vec![crate::test_support::http_source("demo")]);
        let report = status(&fixture.project).unwrap();
        assert_eq!(report.fetched_sources, 0);
        assert_eq!(report.stale_sources, 0);
        assert!(render_human(&report).contains("not fetched"));

        let lock = LockFile {
            version: 1,
            sources: [(
                "demo".to_string(),
                LockEntry {
                    fetched_at: "2020-01-01T00:00:00Z".to_string(),
                    hash: "h".to_string(),
                    files: 2,
                    bytes: 10,
                    crate_version: None,
                    etag: None,
                    last_modified: None,
                    url: None,
                },
            )]
            .into_iter()
            .collect(),
        };
        lock.save(&fixture.project.lock_path()).unwrap();

        let report = status(&fixture.project).unwrap();
        assert_eq!(report.fetched_sources, 1);
        assert_eq!(report.stale_sources, 1);
        assert!(render_human(&report).contains("STALE"));
    }

    #[test]
    fn doctor_passes_contract_and_warns_about_missing_docs() {
        let fixture = project_with_sources(Vec::new());
        let report = doctor(&fixture.project);
        assert_eq!(report.failed(), 0, "{:?}", report.checks);
        assert!(
            report
                .checks
                .iter()
                .any(|check| check.name == "docs" && check.status == CheckStatus::Warn)
        );
        assert!(render_doctor(&report).contains("doctor:"));
    }
}
