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
            if !trigger.is_empty()
                && matches_trigger(&query, &trigger)
                && !matched.contains(&trigger)
            {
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

/// Match a trigger against the query on word boundaries, tolerating a common
/// plural suffix (`s`, `es`) on the query word: "server functions" still
/// matches the trigger "server function", while "author" does not match "auth".
fn matches_trigger(query: &str, trigger: &str) -> bool {
    let query_words = words(query);
    let trigger_words = words(trigger);
    if trigger_words.is_empty() || trigger_words.len() > query_words.len() {
        return false;
    }
    query_words.windows(trigger_words.len()).any(|window| {
        window
            .iter()
            .zip(&trigger_words)
            .all(|(query_word, trigger_word)| word_matches(query_word, trigger_word))
    })
}

/// Split text into alphanumeric words, discarding punctuation.
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

fn word_matches(query_word: &str, trigger_word: &str) -> bool {
    query_word == trigger_word
        || query_word.strip_suffix("es") == Some(trigger_word)
        || query_word.strip_suffix('s') == Some(trigger_word)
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
    use crate::test_support::{Fixture, project_with_sources};

    /// The default fixture plus a `rust-web` skill carrying the triggers the
    /// routing tests exercise.
    fn fixture_with_web_triggers() -> Fixture {
        let fixture = project_with_sources(Vec::new());
        let skill_dir = fixture.project.root.join("skills/rust-web");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: rust-web\ndescription: web skill\ntriggers: [auth, server function, signal]\n---\n# Web\n",
        )
        .unwrap();
        fixture
    }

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

    #[test]
    fn trigger_matching_respects_word_boundaries() {
        let fixture = fixture_with_web_triggers();

        let report = run(&fixture.project, "how do i author a book about rust", 10).unwrap();
        assert!(
            report
                .candidates
                .iter()
                .all(|candidate| candidate.skill != "rust-web"),
            "author must not match the auth trigger: {:?}",
            report.candidates
        );

        let report = run(&fixture.project, "auth middleware", 10).unwrap();
        let web = report
            .candidates
            .iter()
            .find(|candidate| candidate.skill == "rust-web")
            .expect("auth middleware should route to rust-web");
        assert!(web.matched.contains(&"auth".to_string()));
    }

    #[test]
    fn trigger_matching_tolerates_common_plurals() {
        let fixture = fixture_with_web_triggers();

        let report = run(&fixture.project, "server functions", 10).unwrap();
        let web = report
            .candidates
            .iter()
            .find(|candidate| candidate.skill == "rust-web")
            .expect("server functions should route to rust-web");
        assert!(web.matched.contains(&"server function".to_string()));

        let report = run(&fixture.project, "signals", 10).unwrap();
        let web = report
            .candidates
            .iter()
            .find(|candidate| candidate.skill == "rust-web")
            .expect("signals should route to rust-web");
        assert!(web.matched.contains(&"signal".to_string()));
    }
}
