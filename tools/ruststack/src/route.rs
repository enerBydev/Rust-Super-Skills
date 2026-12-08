//! Deterministic router: rank domain skills for a query using their declared
//! trigger metadata. Gives agents (and humans) the same routing decision the
//! router prompt describes, without an LLM.

use anyhow::Result;
use serde::Serialize;

use crate::frontmatter::{self, Frontmatter};
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct RouteCandidate {
    pub skill: String,
    pub score: usize,
    pub matched: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RouteReport {
    pub query: String,
    pub candidates: Vec<RouteCandidate>,
}

/// Score every domain skill by trigger/name matches and keep the best `limit`.
pub fn run(project: &Project, query: &str, limit: usize) -> Result<RouteReport> {
    let query = query.to_lowercase();
    let mut candidates = Vec::new();
    for (name, metadata) in skill_documents(project)? {
        let mut matched: Vec<String> = Vec::new();
        for trigger in metadata.list("triggers") {
            let trigger = trigger.trim().to_lowercase();
            if !trigger.is_empty() && query.contains(&trigger) && !matched.contains(&trigger) {
                matched.push(trigger);
            }
        }
        let spoken_name = name.replace('-', " ");
        if query.contains(&spoken_name) && !matched.contains(&spoken_name) {
            matched.push(spoken_name);
        }
        if matched.is_empty() {
            continue;
        }
        candidates.push(RouteCandidate {
            skill: name,
            score: matched.len(),
            matched,
        });
    }
    candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.skill.cmp(&b.skill)));
    if limit > 0 {
        candidates.truncate(limit);
    }
    Ok(RouteReport {
        query: query.to_string(),
        candidates,
    })
}

fn skill_documents(project: &Project) -> Result<Vec<(String, Frontmatter)>> {
    let mut documents = Vec::new();
    let skills_dir = project.skills_dir();
    if !skills_dir.is_dir() {
        return Ok(documents);
    }
    let mut entries: Vec<_> = std::fs::read_dir(&skills_dir)?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path().join("SKILL.md");
        if !path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(metadata) = frontmatter::parse(&text) {
            documents.push((entry.file_name().to_string_lossy().into_owned(), metadata));
        }
    }
    Ok(documents)
}

/// Human-readable routing report.
pub fn render_human(report: &RouteReport) -> String {
    let mut out = format!(
        "route: \"{}\" -> {} candidate(s)\n",
        report.query,
        report.candidates.len()
    );
    for candidate in &report.candidates {
        out.push_str(&format!(
            "  {:<14} score {} ({})\n",
            candidate.skill,
            candidate.score,
            candidate.matched.join(", ")
        ));
    }
    if report.candidates.is_empty() {
        out.push_str("  no domain matched: load only the router and ask for clarification\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn routes_rust_core_queries() {
        let fixture = project_with_sources(Vec::new());
        let report = run(&fixture.project, "fix a borrow checker error", 2).unwrap();
        assert_eq!(report.candidates[0].skill, "rust-core");
        assert!(
            report.candidates[0]
                .matched
                .contains(&"borrow checker".to_string())
        );
    }

    #[test]
    fn unknown_query_returns_no_candidates() {
        let fixture = project_with_sources(Vec::new());
        let report = run(&fixture.project, "how is the weather", 2).unwrap();
        assert!(report.candidates.is_empty());
        assert!(render_human(&report).contains("no domain matched"));
    }

    #[test]
    fn limit_truncates_ranked_candidates() {
        let fixture = project_with_sources(Vec::new());
        let report = run(&fixture.project, "rust", 1).unwrap();
        assert_eq!(report.candidates.len(), 1);
    }
}
