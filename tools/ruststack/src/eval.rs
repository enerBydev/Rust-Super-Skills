//! Deterministic golden evaluations: routing metadata and knowledge-snapshot
//! coverage without an LLM in the loop. This is the "test" pillar for content.

use std::fs;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::frontmatter;
use crate::project::Project;

#[derive(Debug, Deserialize)]
struct EvalFile {
    #[serde(default, rename = "case")]
    cases: Vec<EvalCase>,
}

/// One golden case from `evals/golden.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct EvalCase {
    pub id: String,
    pub prompt: String,
    pub skill: String,
    #[serde(default)]
    pub expect_triggers: Vec<String>,
    #[serde(default)]
    pub expect_reference_terms: Vec<String>,
}

impl EvalCase {
    /// Whether the case asserts anything at all. A case without expectations
    /// would otherwise pass vacuously.
    pub fn has_expectations(&self) -> bool {
        self.expect_triggers
            .iter()
            .chain(&self.expect_reference_terms)
            .any(|value| !value.trim().is_empty())
    }
}

#[derive(Debug, Serialize)]
pub struct EvalOutcome {
    pub id: String,
    pub skill: String,
    pub status: String,
    pub details: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct EvalReport {
    pub schema_version: u32,
    pub cases: Vec<EvalOutcome>,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
}

/// Load and parse the golden cases (also used by `validate`).
pub fn load_cases(project: &Project) -> Result<Vec<EvalCase>> {
    let path = project.path("evals/golden.toml");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let file: EvalFile =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(file.cases)
}

/// Execute every golden case.
pub fn run(project: &Project) -> Result<EvalReport> {
    let cases = load_cases(project)?;
    let mut outcomes = Vec::new();

    for case in cases {
        let mut details = Vec::new();
        let mut failed = false;
        let mut skipped = false;
        if !case.has_expectations() {
            failed = true;
            details.push("case declares no expectations".to_string());
        }
        let path = project.skills_dir().join(&case.skill).join("SKILL.md");

        match fs::read_to_string(&path) {
            Ok(text) => match frontmatter::parse(&text) {
                Ok(fm) => {
                    let triggers = fm.list("triggers").join(" ").to_lowercase();
                    for expected in &case.expect_triggers {
                        if !triggers.contains(&expected.to_lowercase()) {
                            failed = true;
                            details.push(format!("missing trigger `{expected}`"));
                        }
                    }
                    if !case.expect_reference_terms.is_empty() {
                        let domain = fm.str("domain").unwrap_or_default();
                        for term in &case.expect_reference_terms {
                            match domain_contains(project, domain, term)? {
                                Some(true) => {
                                    details.push(format!("reference contains `{term}`"));
                                }
                                Some(false) => {
                                    failed = true;
                                    details.push(format!(
                                        "references for domain `{domain}` do not contain `{term}`"
                                    ));
                                }
                                None => {
                                    skipped = true;
                                    details.push(format!(
                                        "reference check skipped: no snapshot for domain `{domain}`"
                                    ));
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    failed = true;
                    details.push(format!("invalid frontmatter: {err}"));
                }
            },
            Err(_) => {
                failed = true;
                details.push(format!("skill file not found: {}", path.display()));
            }
        }

        let status = if failed {
            "fail"
        } else if skipped {
            "skip"
        } else {
            "pass"
        };
        outcomes.push(EvalOutcome {
            id: case.id,
            skill: case.skill,
            status: status.to_string(),
            details,
        });
    }

    let passed = outcomes.iter().filter(|o| o.status == "pass").count();
    let failed = outcomes.iter().filter(|o| o.status == "fail").count();
    let skipped = outcomes.iter().filter(|o| o.status == "skip").count();
    Ok(EvalReport {
        schema_version: crate::schema::VERSION,
        cases: outcomes,
        passed,
        failed,
        skipped,
    })
}

/// Whether a domain snapshot exists and contains `term` (case-insensitive).
/// `None` means there is no snapshot to check yet.
fn domain_contains(project: &Project, domain: &str, term: &str) -> Result<Option<bool>> {
    let dir = project.references_dir().join(domain);
    if !dir.is_dir() {
        return Ok(None);
    }
    let needle = term.to_lowercase();
    let mut inspected_file = false;
    for entry in WalkDir::new(&dir) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        inspected_file = true;
        if entry
            .metadata()
            .map(|meta| meta.len() > 2_000_000)
            .unwrap_or(false)
        {
            continue;
        }
        let content = fs::read_to_string(entry.path()).unwrap_or_default();
        if content.to_lowercase().contains(&needle) {
            return Ok(Some(true));
        }
    }
    Ok(inspected_file.then_some(false))
}

/// Human-readable eval report.
pub fn render_human(report: &EvalReport) -> String {
    let mut out = format!(
        "eval: {} passed, {} failed, {} skipped\n",
        report.passed, report.failed, report.skipped
    );
    for case in &report.cases {
        out.push_str(&format!("  [{}] {} ({})", case.status, case.id, case.skill));
        if !case.details.is_empty() {
            out.push_str(&format!(" - {}", case.details.join("; ")));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn routing_metadata_is_evaluated() {
        let fixture = project_with_sources(Vec::new());
        let report = run(&fixture.project).unwrap();
        assert_eq!(report.failed, 0);
        assert_eq!(report.passed, 1);
        assert_eq!(report.cases[0].status, "pass");
    }

    #[test]
    fn missing_trigger_fails() {
        let fixture = project_with_sources(Vec::new());
        let golden = fixture.project.path("evals/golden.toml");
        fs::write(
            &golden,
            "[[case]]\nid = \"bad\"\nprompt = \"x\"\nskill = \"rust-core\"\nexpect_triggers = [\"tokio\"]\n",
        )
        .unwrap();
        let report = run(&fixture.project).unwrap();
        assert_eq!(report.failed, 1);
        assert!(report.cases[0].details[0].contains("missing trigger"));
    }

    #[test]
    fn reference_terms_skip_without_snapshot_and_check_with_one() {
        let fixture = project_with_sources(Vec::new());
        let golden = fixture.project.path("evals/golden.toml");
        fs::write(
            &golden,
            "[[case]]\nid = \"ref\"\nprompt = \"x\"\nskill = \"rust-core\"\nexpect_reference_terms = [\"ownership\"]\n",
        )
        .unwrap();
        let report = run(&fixture.project).unwrap();
        assert_eq!(report.skipped, 1);

        let snapshot = fixture.project.references_dir().join("core/rust-book");
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(snapshot.join("ch04.md"), "Ownership rules").unwrap();
        let report = run(&fixture.project).unwrap();
        assert_eq!(report.skipped, 0);
        assert_eq!(report.passed, 1);
    }

    #[test]
    fn blank_expectations_are_not_expectations() {
        let fixture = project_with_sources(Vec::new());
        let golden = fixture.project.path("evals/golden.toml");
        fs::write(
            &golden,
            "[[case]]\nid = \"blank\"\nprompt = \"x\"\nskill = \"rust-core\"\nexpect_triggers = [\"\"]\n",
        )
        .unwrap();
        let report = run(&fixture.project).unwrap();
        assert_eq!(report.failed, 1);
        assert!(report.cases[0].details[0].contains("no expectations"));
    }

    #[test]
    fn case_without_expectations_fails() {
        let fixture = project_with_sources(Vec::new());
        let golden = fixture.project.path("evals/golden.toml");
        fs::write(
            &golden,
            "[[case]]\nid = \"vacuous\"\nprompt = \"x\"\nskill = \"rust-core\"\n",
        )
        .unwrap();

        let report = run(&fixture.project).unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.passed, 0);
        assert!(report.cases[0].details[0].contains("no expectations"));

        let validation = crate::validate::validate(&fixture.project).unwrap();
        assert!(
            validation
                .errors
                .iter()
                .any(|error| error.contains("no expectations")),
            "{:?}",
            validation.errors
        );
    }
}
