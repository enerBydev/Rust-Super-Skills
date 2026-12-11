//! `ruststack ask`: retrieval plus a prompt template, no LLM of its own.
//!
//! It routes the question to domain skills, retrieves the smallest useful
//! context under a token budget and hands the agent a ready-to-use block with
//! the files it should open. Deterministic and offline.

use anyhow::Result;
use serde::Serialize;

use crate::project::Project;
use crate::route::{self, RouteCandidate};
use crate::search::{self, SearchHit, SearchOptions};

#[derive(Debug, Clone)]
pub struct AskOptions {
    pub domain: Option<String>,
    pub source: Option<String>,
    /// Maximum retrieved snippets.
    pub limit: usize,
    /// Lines of context around each snippet.
    pub context: usize,
    /// Approximate token budget for retrieved context.
    pub token_budget: usize,
}

impl Default for AskOptions {
    fn default() -> Self {
        Self {
            domain: None,
            source: None,
            limit: 6,
            context: 1,
            token_budget: 2000,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AskReport {
    pub query: String,
    pub skills: Vec<RouteCandidate>,
    pub hits: Vec<SearchHit>,
    /// Unique files behind the hits, in ranking order.
    pub files: Vec<String>,
    pub estimated_tokens: usize,
    pub truncated: bool,
    /// The full prompt block, ready to paste into an agent.
    pub prompt: String,
}

/// Route, retrieve and render the ask template.
pub fn run(project: &Project, query: &str, options: &AskOptions) -> Result<AskReport> {
    let skills = route::run(project, query, 2)?.candidates;
    let search = search::run(
        project,
        &SearchOptions {
            query: query.to_string(),
            domain: options.domain.clone(),
            source: options.source.clone(),
            limit: options.limit,
            context: options.context,
            token_budget: options.token_budget,
            max_per_file: 2,
            semantic: false,
        },
    )?;
    let mut files = Vec::new();
    for hit in &search.hits {
        if !files.contains(&hit.path) {
            files.push(hit.path.clone());
        }
    }
    let prompt = render_prompt(
        query,
        &skills,
        &search.hits,
        &files,
        search.estimated_tokens,
    );
    Ok(AskReport {
        query: query.to_string(),
        skills,
        hits: search.hits,
        files,
        estimated_tokens: search.estimated_tokens,
        truncated: search.truncated,
        prompt,
    })
}

/// Minimal-context template: task, routed skills, snippets, files, rules.
fn render_prompt(
    query: &str,
    skills: &[RouteCandidate],
    hits: &[SearchHit],
    files: &[String],
    tokens: usize,
) -> String {
    let mut out = format!("# Task\n\n{query}\n\n# Routed skills\n\n");
    if skills.is_empty() {
        out.push_str("- none (ask the router for clarification)\n");
    }
    for skill in skills {
        out.push_str(&format!(
            "- {} (matched: {})\n",
            skill.skill,
            skill.matched.join(", ")
        ));
    }

    out.push_str(&format!("\n# Retrieved context (~{tokens} tokens)\n\n"));
    if hits.is_empty() {
        out.push_str("_No matching reference in the knowledge snapshot._\n");
    }
    for hit in hits {
        out.push_str(&format!(
            "## {}:{} (score {:.2})\n\n```text\n{}\n",
            hit.path, hit.line, hit.score, hit.text
        ));
        for line in &hit.context {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n\n");
    }

    out.push_str("# Files\n\n");
    if files.is_empty() {
        out.push_str("- none\n");
    }
    for file in files {
        out.push_str(&format!("- {file}\n"));
    }

    out.push_str(
        "\n# Instructions\n\n\
         - Answer only from the retrieved context; cite `path:line` for every claim.\n\
         - Load the routed skill files before writing code.\n\
         - If the context is insufficient, name the missing skill or source instead of guessing.\n",
    );
    out
}

/// Human-readable summary (the prompt itself is included).
pub fn render_human(report: &AskReport) -> String {
    report.prompt.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn ask_routes_retrieves_and_lists_files() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("borrow.md"),
            "error[E0502]: cannot borrow as mutable\nthe borrow checker rejects this\n",
        )
        .unwrap();

        let report = run(
            &fixture.project,
            "fix a borrow checker error",
            &AskOptions::default(),
        )
        .unwrap();
        assert_eq!(report.skills[0].skill, "rust-core");
        assert_eq!(report.hits.len(), 2);
        assert_eq!(report.files, vec!["references/core/demo/borrow.md"]);
        assert!(report.prompt.contains("# Task"));
        assert!(report.prompt.contains("rust-core"));
        assert!(report.prompt.contains("borrow checker"));
        assert!(report.prompt.contains("references/core/demo/borrow.md"));
        assert!(report.prompt.contains("# Instructions"));
    }

    #[test]
    fn ask_respects_the_token_budget() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        let mut body = String::new();
        for line in 0..30 {
            body.push_str(&format!("signal line {line} with padding words here\n"));
        }
        std::fs::write(dir.join("doc.md"), body).unwrap();

        let report = run(
            &fixture.project,
            "signal",
            &AskOptions {
                limit: 30,
                token_budget: 20,
                ..AskOptions::default()
            },
        )
        .unwrap();
        assert!(report.hits.len() < 30);
        assert!(report.truncated);
        assert!(report.estimated_tokens <= 20 + 60);
    }

    #[test]
    fn ask_without_matches_still_returns_a_usable_template() {
        let fixture = project_with_sources(Vec::new());
        let report = run(
            &fixture.project,
            "how is the weather",
            &AskOptions::default(),
        )
        .unwrap();
        assert!(report.skills.is_empty());
        assert!(report.hits.is_empty());
        assert!(report.prompt.contains("No matching reference"));
        assert!(
            report
                .prompt
                .contains("none (ask the router for clarification)")
        );
    }
}
