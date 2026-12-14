//! Deterministic router: rank domain skills for a query using their declared
//! trigger metadata. Gives agents (and humans) the same routing decision the
//! router prompt describes, without an LLM.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

/// Score the pack's domain skills (`skills/` tree) by trigger/name matches
/// and keep the best `limit`.
///
/// The root router is not part of the `skills/` tree, so it is not ranked
/// here. Use [`run_paths`] when the caller supplies the documents explicitly,
/// including a router: that variant also applies the router's `related` list.
pub fn run(project: &Project, query: &str, limit: usize) -> Result<RouteReport> {
    Ok(rank(skill_documents(project)?, None, query, limit))
}

/// Route a query over explicit `SKILL.md` paths.
///
/// Adapters that only know the skill files installed by their host (the
/// OpenCode plugin, for example) use this entry point: it performs no project
/// discovery and writes nothing, so it is safe to spawn per prompt.
pub fn run_paths(paths: &[PathBuf], query: &str, limit: usize) -> RouteReport {
    run_paths_for(paths, None, query, limit)
}

/// Like [`run_paths`], but `router` names the authoritative router when
/// several packs are installed side by side. Only that router's `related`
/// list restricts the domains, and the other router documents are ignored.
pub fn run_paths_for(
    paths: &[PathBuf],
    router: Option<&str>,
    query: &str,
    limit: usize,
) -> RouteReport {
    let mut documents = BTreeMap::new();
    for path in paths {
        if let Some((name, metadata)) = read_document(path) {
            documents.insert(name, metadata);
        }
    }
    rank(documents.into_iter().collect(), router, query, limit)
}

/// Read one skill document, naming it from its frontmatter `name` (falling
/// back to the parent directory). Unreadable or malformed files are skipped.
fn read_document(path: &Path) -> Option<(String, Frontmatter)> {
    let text = std::fs::read_to_string(path).ok()?;
    let metadata = frontmatter::parse(&text).ok()?;
    let name = metadata
        .str("name")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            path.parent()?
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })?;
    Some((name, metadata))
}

/// Rank already-loaded skill documents.
///
/// When a router document (`domain: router`) is present, its `related` list
/// restricts which domains can win: the router is the entry point and owns the
/// catalog. Candidate order is score descending, then skill name ascending,
/// which lets consumers treat the first domain as the winner and equal scores
/// as a tie.
fn rank(
    documents: Vec<(String, Frontmatter)>,
    preferred_router: Option<&str>,
    query: &str,
    limit: usize,
) -> RouteReport {
    let query = query.to_lowercase();
    let router = authoritative_router(&documents, preferred_router);
    let related = router.and_then(|router| related_of(&documents, router));
    let mut candidates = Vec::new();
    for (name, metadata) in &documents {
        let is_router = metadata.str("domain") == Some("router");
        // A foreign router must not compete with (or filter) this pack.
        if is_router && Some(name.as_str()) != router {
            continue;
        }
        if let Some(related) = &related
            && !is_router
            && !related.iter().any(|id| id == name)
        {
            continue;
        }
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
            skill: name.clone(),
            score: matched.len(),
            matched,
        });
    }
    candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.skill.cmp(&b.skill)));
    if limit > 0 {
        candidates.truncate(limit);
    }
    RouteReport { query, candidates }
}

/// The router that owns this routing decision: the preferred id when it is
/// a router document, otherwise the first router found.
fn authoritative_router<'a>(
    documents: &'a [(String, Frontmatter)],
    preferred: Option<&str>,
) -> Option<&'a str> {
    let is_router = |metadata: &Frontmatter| metadata.str("domain") == Some("router");
    if let Some(preferred) = preferred {
        return documents
            .iter()
            .find(|(name, metadata)| name == preferred && is_router(metadata))
            .map(|(name, _)| name.as_str());
    }
    documents
        .iter()
        .find(|(_, metadata)| is_router(metadata))
        .map(|(name, _)| name.as_str())
}

/// Domains declared by the authoritative router, if any.
fn related_of(documents: &[(String, Frontmatter)], router: &str) -> Option<Vec<String>> {
    documents
        .iter()
        .find(|(name, _)| name == router)
        .map(|(_, metadata)| metadata.list("related").to_vec())
        .filter(|related| !related.is_empty())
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

    #[test]
    fn run_covers_domain_skills_only() {
        let fixture = project_with_sources(Vec::new());
        let report = run(&fixture.project, "rust borrow checker", 0).unwrap();
        assert!(!report.candidates.is_empty());
        assert!(
            report
                .candidates
                .iter()
                .all(|candidate| candidate.skill != "rust-super-skills"),
            "the pack root router is not in the skills/ tree: {:?}",
            report.candidates
        );
    }

    #[test]
    fn run_paths_reads_explicit_documents_and_skips_broken_ones() {
        let dir = tempfile::tempdir().unwrap();
        let router = dir.path().join("SKILL.md");
        std::fs::write(
            &router,
            "---\nname: rust-super-skills\ndomain: router\nrelated: [a, b]\n---\n",
        )
        .unwrap();
        let skill_dir = dir.path().join("skills/a");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: a\ntriggers: [widget]\n---\n",
        )
        .unwrap();
        // Malformed frontmatter that would match if it were parsed.
        let broken = dir.path().join("skills/b/SKILL.md");
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(&broken, "---\nname: b\ntriggers: [widget\n---\n").unwrap();

        let report = run_paths(&[router, broken, skill_dir.join("SKILL.md")], "widget", 0);
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].skill, "a");
    }

    #[test]
    fn run_paths_honors_the_router_related_list() {
        let dir = tempfile::tempdir().unwrap();
        let router = dir.path().join("router/SKILL.md");
        std::fs::create_dir_all(router.parent().unwrap()).unwrap();
        std::fs::write(
            &router,
            "---\nname: rust-super-skills\ndomain: router\ntriggers: [rust]\nrelated: [a]\n---\n",
        )
        .unwrap();
        let mut paths = vec![router];
        for name in ["a", "b"] {
            let path = dir.path().join(format!("skills/{name}/SKILL.md"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                format!("---\nname: {name}\ntriggers: [widget]\n---\n"),
            )
            .unwrap();
            paths.push(path);
        }

        let report = run_paths(&paths, "rust widget", 0);
        let skills: Vec<&str> = report
            .candidates
            .iter()
            .map(|candidate| candidate.skill.as_str())
            .collect();
        assert_eq!(skills, ["a", "rust-super-skills"]);
    }

    #[test]
    fn run_paths_prefers_the_declared_router_over_a_foreign_one() {
        let dir = tempfile::tempdir().unwrap();
        let write = |relative: &str, content: &str| {
            let path = dir.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            path
        };
        // Two packs co-located in the same skills/ directory.
        let paths = vec![
            write(
                "skills/rust-super-skills/SKILL.md",
                "---\nname: rust-super-skills\ndomain: router\ntriggers: [rust]\nrelated: [rust-web]\n---\n",
            ),
            write(
                "skills/aaa-router/SKILL.md",
                "---\nname: aaa-router\ndomain: router\ntriggers: [rust]\nrelated: [aaa-domain]\n---\n",
            ),
            write(
                "skills/rust-web/SKILL.md",
                "---\nname: rust-web\ntriggers: [widget]\n---\n",
            ),
            write(
                "skills/aaa-domain/SKILL.md",
                "---\nname: aaa-domain\ntriggers: [widget]\n---\n",
            ),
        ];

        let report = run_paths_for(&paths, Some("rust-super-skills"), "rust widget", 0);
        let skills: Vec<&str> = report
            .candidates
            .iter()
            .map(|candidate| candidate.skill.as_str())
            .collect();
        assert_eq!(skills, ["rust-super-skills", "rust-web"]);
    }

    /// Shared parity corpus with the OpenCode plugin (see
    /// `adapters/opencode/plugins/rust-super-skills/index.test.js`).
    #[test]
    fn run_paths_matches_the_shared_routing_corpus() {
        #[derive(serde::Deserialize)]
        struct Corpus {
            cases: Vec<Case>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            id: String,
            prompt: String,
            expect: String,
        }

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let corpus: Corpus = serde_json::from_str(
            &std::fs::read_to_string(root.join("evals/routing-fixtures.json")).unwrap(),
        )
        .unwrap();
        assert!(
            corpus.cases.len() >= 20,
            "the parity corpus needs at least 20 cases"
        );

        let paths = repo_skill_paths(&root);
        for case in corpus.cases {
            let report = run_paths(&paths, &case.prompt, 0);
            let router = report
                .candidates
                .iter()
                .find(|candidate| candidate.skill == "rust-super-skills");
            let domains: Vec<&RouteCandidate> = report
                .candidates
                .iter()
                .filter(|candidate| candidate.skill != "rust-super-skills")
                .collect();
            match case.expect.as_str() {
                "none" => assert!(
                    router.is_none(),
                    "{}: non-Rust queries must not match the router: {:?}",
                    case.id,
                    report.candidates
                ),
                "router" => {
                    assert!(router.is_some(), "{}: expected the router", case.id);
                    assert!(
                        domains.is_empty(),
                        "{}: expected no domain, got {:?}",
                        case.id,
                        domains
                    );
                }
                "tie" => {
                    assert!(router.is_some(), "{}: expected the router", case.id);
                    assert!(
                        domains.len() >= 2 && domains[0].score == domains[1].score,
                        "{}: expected a domain tie, got {:?}",
                        case.id,
                        domains
                    );
                }
                winner => {
                    assert!(router.is_some(), "{}: expected the router", case.id);
                    assert_eq!(
                        domains.first().map(|candidate| candidate.skill.as_str()),
                        Some(winner),
                        "{}: wrong winner",
                        case.id
                    );
                    assert!(
                        domains.len() < 2 || domains[1].score < domains[0].score,
                        "{}: the winner must be unique, got {:?}",
                        case.id,
                        domains
                    );
                }
            }
        }
    }

    /// Router plus every domain skill of the pack, in a stable order.
    fn repo_skill_paths(root: &Path) -> Vec<PathBuf> {
        let mut paths = vec![root.join("SKILL.md")];
        let mut entries: Vec<_> = std::fs::read_dir(root.join("skills"))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path().join("SKILL.md");
            if path.is_file() {
                paths.push(path);
            }
        }
        paths
    }
}
