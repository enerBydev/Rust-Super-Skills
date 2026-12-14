//! Contract validation: the executable definition of "well-formed pack".

use std::collections::BTreeSet;
use std::fs;

use anyhow::Result;
use serde::Serialize;

use crate::frontmatter::{self, Frontmatter};
use crate::project::Project;

/// Name the router `SKILL.md` must declare.
pub const ROUTER_NAME: &str = "rust-super-skills";

/// Adapter templates required so `install` can materialize every target.
pub const REQUIRED_ADAPTERS: &[&str] = &[
    "adapters/AGENTS.md",
    "adapters/CLAUDE.md",
    "adapters/GEMINI.md",
    "adapters/cursor/rust-super-skills.mdc",
    "adapters/copilot/copilot-instructions.md",
    "adapters/zed/rules.md",
    "adapters/windsurf/rust-super-skills.md",
    "adapters/continue/rust-super-skills.md",
    "adapters/aider/CONVENTIONS.md",
    "adapters/opencode/plugins/rust-super-skills/index.js",
    "adapters/commands/rust-sync.md",
];

/// Result of a validation run, serializable for `--json`.
#[derive(Debug, Default, Serialize)]
pub struct ValidateReport {
    pub schema_version: u32,
    pub sources: usize,
    pub skills: Vec<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl ValidateReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Validate sources, skills, router, adapters and evals.
pub fn validate(project: &Project) -> Result<ValidateReport> {
    let mut report = ValidateReport {
        schema_version: crate::schema::VERSION,
        sources: project.sources.sources.len(),
        ..ValidateReport::default()
    };
    report.errors.extend(project.sources.validate());

    let skills_dir = project.skills_dir();
    let mut skill_names = BTreeSet::new();
    let mut documents: Vec<(String, Frontmatter)> = Vec::new();

    if !skills_dir.is_dir() {
        report.errors.push("missing skills/ directory".to_string());
    } else {
        let mut entries: Vec<_> = fs::read_dir(&skills_dir)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            skill_names.insert(name.clone());
            let skill_file = path.join("SKILL.md");
            if !skill_file.is_file() {
                report
                    .errors
                    .push(format!("skills/{name}: missing SKILL.md"));
                continue;
            }
            let text = fs::read_to_string(&skill_file)?;
            check_line_budget(
                project,
                &format!("skills/{name}/SKILL.md"),
                &text,
                &mut report,
            );
            match frontmatter::parse(&text) {
                Ok(fm) => {
                    if fm.str("name") != Some(name.as_str()) {
                        report.errors.push(format!(
                            "skills/{name}/SKILL.md: frontmatter name {:?} does not match directory",
                            fm.str("name")
                        ));
                    }
                    match fm.str("description") {
                        Some(description) if !description.trim().is_empty() => {}
                        _ => report
                            .errors
                            .push(format!("skills/{name}/SKILL.md: missing description")),
                    }
                    if fm.list("triggers").is_empty() {
                        report.errors.push(format!(
                            "skills/{name}/SKILL.md: triggers must not be empty"
                        ));
                    }
                    for source in fm.list("sources") {
                        if project.sources.source(source).is_none() {
                            report.errors.push(format!(
                                "skills/{name}/SKILL.md: unknown source id `{source}`"
                            ));
                        }
                    }
                    documents.push((name.clone(), fm));
                    report.skills.push(name);
                }
                Err(err) => report.errors.push(format!("skills/{name}/SKILL.md: {err}")),
            }
        }
    }

    // Cross-skill links can only be checked once every skill name is known.
    for (name, fm) in &documents {
        for field in ["requires", "related"] {
            for other in fm.list(field) {
                if !skill_names.contains(other) {
                    report.errors.push(format!(
                        "skills/{name}/SKILL.md: {field} references unknown skill `{other}`"
                    ));
                }
            }
        }
    }

    validate_router(project, &skill_names, &mut report)?;

    for relative in REQUIRED_ADAPTERS {
        if !project.path(relative).is_file() {
            report
                .errors
                .push(format!("missing adapter template `{relative}`"));
        }
    }

    match crate::capabilities::Capabilities::load(
        &project.path(crate::capabilities::CAPABILITIES_PATH),
    ) {
        Ok(capabilities) => report.errors.extend(capabilities.validate(project)),
        Err(err) => report.errors.push(format!("capabilities: {err:#}")),
    }

    match crate::eval::load_cases(project) {
        Ok(cases) => {
            if cases.is_empty() {
                report
                    .warnings
                    .push("evals/golden.toml has no cases".to_string());
            }
            for case in cases {
                if !case.has_expectations() {
                    report.errors.push(format!(
                        "evals/golden.toml: case `{}` declares no expectations",
                        case.id
                    ));
                }
                if !skill_names.contains(&case.skill) {
                    report.errors.push(format!(
                        "evals/golden.toml: case `{}` references unknown skill `{}`",
                        case.id, case.skill
                    ));
                }
            }
        }
        Err(err) => report.errors.push(format!("evals: {err:#}")),
    }

    Ok(report)
}

fn validate_router(
    project: &Project,
    skill_names: &BTreeSet<String>,
    report: &mut ValidateReport,
) -> Result<()> {
    let router = project.router_path();
    if !router.is_file() {
        report.errors.push("missing SKILL.md router".to_string());
        return Ok(());
    }
    let text = fs::read_to_string(&router)?;
    check_line_budget(project, "SKILL.md", &text, report);
    match frontmatter::parse(&text) {
        Ok(fm) => {
            if fm.str("name") != Some(ROUTER_NAME) {
                report.errors.push(format!(
                    "SKILL.md: router name must be `{ROUTER_NAME}`, got {:?}",
                    fm.str("name")
                ));
            }
            match fm.str("description") {
                Some(description) if !description.trim().is_empty() => {}
                _ => report
                    .errors
                    .push("SKILL.md: router needs a description".to_string()),
            }
            if fm.list("triggers").is_empty() {
                report
                    .errors
                    .push("SKILL.md: router needs triggers".to_string());
            }
            for related in fm.list("related") {
                if !skill_names.contains(related) {
                    report.errors.push(format!(
                        "SKILL.md: related references unknown skill `{related}`"
                    ));
                }
            }
            for skill in skill_names {
                if !fm.list("related").contains(skill) {
                    report.warnings.push(format!(
                        "SKILL.md: router does not list `{skill}` in related"
                    ));
                }
            }
        }
        Err(err) => report.errors.push(format!("SKILL.md: {err}")),
    }
    Ok(())
}

/// Enforce the context-budget rule: a skill that grows past the budget must
/// move detail into `references/`.
fn check_line_budget(project: &Project, label: &str, text: &str, report: &mut ValidateReport) {
    let max = project.sources.settings.max_skill_lines;
    let lines = text.lines().count() as u64;
    if lines > max {
        report.errors.push(format!(
            "{label}: {lines} lines exceeds max_skill_lines ({max}); move detail to references/"
        ));
    } else if lines * 5 > max * 3 {
        report.warnings.push(format!(
            "{label}: {lines} lines is close to the {max}-line budget"
        ));
    }
}

/// Human-readable rendering shared by the CLI and tests.
pub fn render_human(report: &ValidateReport) -> String {
    let mut out = format!(
        "validate: {} sources, {} skills, {} errors, {} warnings\n",
        report.sources,
        report.skills.len(),
        report.errors.len(),
        report.warnings.len()
    );
    for error in &report.errors {
        out.push_str(&format!("  [error] {error}\n"));
    }
    for warning in &report.warnings {
        out.push_str(&format!("  [warn]  {warning}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn accepts_the_fixture_contract() {
        let fixture = project_with_sources(Vec::new());
        let report = validate(&fixture.project).unwrap();
        assert!(report.ok(), "{:?}", report.errors);
    }

    #[test]
    fn enforces_the_skill_line_budget() {
        let fixture = project_with_sources(Vec::new());
        let path = fixture.project.path("skills/rust-core/SKILL.md");
        let mut content = std::fs::read_to_string(&path).unwrap();
        content.push_str(&"\nline\n".repeat(600));
        std::fs::write(&path, content).unwrap();
        let report = validate(&fixture.project).unwrap();
        assert!(
            report
                .errors
                .iter()
                .any(|error| error.contains("max_skill_lines")),
            "{:?}",
            report.errors
        );
    }
}
