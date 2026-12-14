//! `ruststack hook <agent>`: one prompt hook shared by agent CLIs.
//!
//! The command reads the host payload as JSON on stdin, extracts the prompt,
//! routes it with the same deterministic decision as `ruststack route`
//! (router plus at most one domain) and writes the host-specific attachment
//! on stdout. It is fail-open: any error means exit 0 with no output, and it
//! never touches the network, a shell or the filesystem beyond reading the
//! pack and appending the activation log.
//!
//! Output formats, verified against the vendors' hook references:
//!
//! | Agent | Event | Output |
//! |---|---|---|
//! | `claude` | `UserPromptSubmit` | `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"..."}}` |
//! | `codex` | `UserPromptSubmit` | same shape as `claude` |
//! | `gemini` | `BeforeAgent` | `{"hookSpecificOutput":{"additionalContext":"..."}}` (the documented schema has no `hookEventName`) |
//! | `copilot` | `userPromptSubmitted` | `{"additionalContext":"..."}` |
//! | `opencode` | plugin `prompt` event | `{"skills":[{"id":"..."}]}` |
//!
//! Two honest caveats:
//!
//! - **Copilot**: the official hook reference documents `modifiedPrompt` for
//!   `userPromptSubmitted` and says command-hook output is dropped; only
//!   SDK/programmatic hooks honour `additionalContext`. The generic
//!   `additionalContext` field is emitted because it is the documented SDK
//!   field and some CLI versions inject it, but a Copilot CLI may ignore it.
//! - **OpenCode**: hooks are JavaScript plugins, not stdin processes, so the
//!   `prompt.text` payload mirrors the plugin event rather than a wire
//!   contract. The output is only the skill ids, as the host decides what to
//!   load.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::frontmatter;
use crate::project::Project;
use crate::route::{self, RouteCandidate, RouteReport};

/// Pack root router id: the only skill every attachment starts from.
pub const ROUTER_ID: &str = "rust-super-skills";
/// The router's two-skill rule: one router plus at most one domain.
pub const MAX_SKILLS: usize = 2;
/// Wall-clock budget for one hook invocation. A prompt hook runs on the
/// critical path of every message, so a stuck read or scan must never block
/// the host.
pub const TIMEOUT: Duration = Duration::from_millis(1500);
/// Activation log, relative to the pack root. Append-only and best effort.
pub const LOG_RELATIVE: &str = ".rust-super-skills/activation.jsonl";

/// Agent CLIs with a verified hook shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Gemini,
    Copilot,
    Opencode,
}

impl Agent {
    /// Parse the `<agent>` argument. Unknown agents fail open (no output)
    /// instead of turning a hook into a CLI usage error.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "gemini" => Some(Self::Gemini),
            "copilot" => Some(Self::Copilot),
            "opencode" => Some(Self::Opencode),
            _ => None,
        }
    }
}

/// Read the payload from stdin, route it and render the attachment.
///
/// Returns `None` on any failure (unknown agent, unreadable stdin, invalid
/// JSON, no pack, no Rust route, timeout): the caller exits 0 silently.
pub fn run(agent: &str, root: Option<&Path>) -> Option<String> {
    let agent = Agent::parse(agent)?;
    let root = root.map(Path::to_path_buf);
    bounded(TIMEOUT, move || {
        let mut payload = String::new();
        std::io::stdin().read_to_string(&mut payload).ok()?;
        let project = Project::discover(root.as_deref()).ok()?;
        evaluate(agent, &payload, &project)
    })
}

/// Pure part of the hook: payload in, host JSON out. Never panics on bad
/// input; every failure is `None`.
pub fn evaluate(agent: Agent, payload: &str, project: &Project) -> Option<String> {
    let payload: Value = serde_json::from_str(payload).ok()?;
    let prompt = prompt_of(&payload)?;
    let decision = activate(project, prompt)?;
    log_activation(&project.root, prompt, &decision.skills);
    render(agent, &decision)
}

/// Extract the user prompt from a host payload.
///
/// Every verified event carries a top-level `prompt` string; the aliases
/// cover version drift (`message`, `userPrompt`, `user_prompt`, `text`) and
/// OpenCode's nested `prompt.text`.
pub fn prompt_of(payload: &Value) -> Option<&str> {
    const STRING_FIELDS: &[&str] = &["prompt", "message", "userPrompt", "user_prompt", "text"];
    for field in STRING_FIELDS {
        if let Some(text) = payload.get(*field).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    for field in ["prompt", "message"] {
        if let Some(text) = payload
            .get(field)
            .and_then(|value| value.get("text"))
            .and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    None
}

/// A routing decision plus the document path of every selected skill.
#[derive(Debug)]
struct Decision {
    skills: Vec<(String, usize)>,
    paths: BTreeMap<String, PathBuf>,
}

/// Route the prompt over the pack and keep the router plus at most one
/// domain. A tie between the top domains attaches only the router, matching
/// the OpenCode plugin's rule.
fn activate(project: &Project, prompt: &str) -> Option<Decision> {
    let paths = pack_paths(project);
    let report = route::run_paths(&paths, prompt, 0);
    let skills = select(&report);
    if skills.is_empty() {
        return None;
    }
    let paths = documents(&paths);
    if skills.iter().any(|(id, _)| !paths.contains_key(id)) {
        return None;
    }
    Some(Decision { skills, paths })
}

/// Router first, then the unique top domain. Never more than [`MAX_SKILLS`].
fn select(report: &RouteReport) -> Vec<(String, usize)> {
    let Some(router) = report
        .candidates
        .iter()
        .find(|candidate| candidate.skill == ROUTER_ID)
    else {
        return Vec::new();
    };
    let domains: Vec<&RouteCandidate> = report
        .candidates
        .iter()
        .filter(|candidate| candidate.skill != ROUTER_ID)
        .collect();
    let mut selected = vec![(router.skill.clone(), router.score)];
    if let Some(top) = domains.first() {
        let tied = domains
            .iter()
            .skip(1)
            .any(|candidate| candidate.score == top.score);
        if !tied && selected.len() < MAX_SKILLS {
            selected.push((top.skill.clone(), top.score));
        }
    }
    selected
}

/// Root router plus every domain `SKILL.md`, in a stable order.
fn pack_paths(project: &Project) -> Vec<PathBuf> {
    let mut paths = vec![project.router_path()];
    let Ok(entries) = std::fs::read_dir(project.skills_dir()) else {
        return paths;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path().join("SKILL.md");
        if path.is_file() {
            paths.push(path);
        }
    }
    paths
}

/// Map skill id to document path using the frontmatter name (the same id the
/// router reports). Broken documents are skipped, as in `route`.
fn documents(paths: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut documents = BTreeMap::new();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(metadata) = frontmatter::parse(&text) else {
            continue;
        };
        if let Some(name) = metadata.str("name") {
            documents.insert(name.to_string(), path.clone());
        }
    }
    documents
}

/// Concatenate the selected `SKILL.md` documents (router first).
fn context(decision: &Decision) -> Option<String> {
    let mut out = String::new();
    for (id, _) in &decision.skills {
        let path = decision.paths.get(id)?;
        let text = std::fs::read_to_string(path).ok()?;
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(text.trim_end());
        out.push('\n');
    }
    Some(out)
}

/// Host-specific JSON. OpenCode receives ids only; every text host receives
/// the router and domain documents as additional context.
fn render(agent: Agent, decision: &Decision) -> Option<String> {
    let value = match agent {
        Agent::Opencode => {
            let skills: Vec<Value> = decision
                .skills
                .iter()
                .map(|(id, _)| json!({ "id": id }))
                .collect();
            json!({ "skills": skills })
        }
        Agent::Claude | Agent::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": context(decision)?,
            }
        }),
        Agent::Gemini => json!({
            "hookSpecificOutput": {
                "additionalContext": context(decision)?,
            }
        }),
        Agent::Copilot => json!({ "additionalContext": context(decision)? }),
    };
    serde_json::to_string(&value).ok()
}

/// One activation record: never the prompt itself, only its digest.
#[derive(Debug, Serialize)]
struct ActivationRecord<'a> {
    ts: String,
    prompt_sha256: String,
    skills: Vec<&'a str>,
    /// Score of the winning domain, or of the router when no domain matched.
    score: usize,
    version: &'static str,
}

/// Append one line to `.rust-super-skills/activation.jsonl`. The log is
/// diagnostics: a missing or read-only directory never fails the hook.
fn log_activation(root: &Path, prompt: &str, skills: &[(String, usize)]) {
    let dir = root.join(".rust-super-skills");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("activation.jsonl"))
    else {
        return;
    };
    let record = ActivationRecord {
        ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        prompt_sha256: crate::fetch::sha256(prompt.as_bytes()),
        skills: skills.iter().map(|(id, _)| id.as_str()).collect(),
        score: skills.last().map(|(_, score)| *score).unwrap_or(0),
        version: env!("CARGO_PKG_VERSION"),
    };
    if let Ok(line) = serde_json::to_string(&record) {
        let _ = writeln!(file, "{line}");
    }
}

/// Run `work` on a worker thread and give up after `timeout`. The process
/// exits right after a hook, so a stuck worker cannot delay the host.
fn bounded<T: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver.recv_timeout(timeout).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Fixture, project_with_sources};

    fn fixture() -> Fixture {
        project_with_sources(Vec::new())
    }

    fn evaluate_str(agent: Agent, payload: &str, project: &Project) -> Option<String> {
        evaluate(agent, payload, project)
    }

    fn context_of(output: &str) -> String {
        let value: Value = serde_json::from_str(output).unwrap();
        value["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn claude_payload_injects_router_and_domain() {
        let fixture = fixture();
        let output = evaluate_str(
            Agent::Claude,
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"fix a rust borrow checker error"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            value["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        let context = context_of(&output);
        assert!(context.contains("rust-super-skills"), "{context}");
        assert!(context.contains("rust-core"), "{context}");
        assert!(context.contains("# Router"), "{context}");
        assert!(context.contains("# Core"), "{context}");
    }

    #[test]
    fn codex_matches_the_claude_shape() {
        let fixture = fixture();
        let payload = r#"{"session_id":"s","turn_id":"t","hook_event_name":"UserPromptSubmit","prompt":"rust borrow checker"}"#;
        let claude = evaluate_str(Agent::Claude, payload, &fixture.project).unwrap();
        let codex = evaluate_str(Agent::Codex, payload, &fixture.project).unwrap();
        assert_eq!(claude, codex);
    }

    #[test]
    fn gemini_uses_before_agent_shape_without_hook_event_name() {
        let fixture = fixture();
        let output = evaluate_str(
            Agent::Gemini,
            r#"{"hook_event_name":"BeforeAgent","prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert!(value["hookSpecificOutput"]["additionalContext"].is_string());
        assert!(
            value["hookSpecificOutput"].get("hookEventName").is_none(),
            "the documented Gemini schema has no hookEventName: {value}"
        );
    }

    #[test]
    fn copilot_uses_the_generic_additional_context() {
        let fixture = fixture();
        let output = evaluate_str(
            Agent::Copilot,
            r#"{"sessionId":"s","timestamp":1,"prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert!(value["additionalContext"].is_string());
        assert!(value.get("hookSpecificOutput").is_none());
    }

    #[test]
    fn opencode_emits_ids_only() {
        let fixture = fixture();
        let output = evaluate_str(
            Agent::Opencode,
            r#"{"prompt":{"text":"fix a rust borrow checker error","skills":[]}}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            value,
            json!({"skills":[{"id":"rust-super-skills"},{"id":"rust-core"}]})
        );
        assert!(!output.contains("# Router"), "{output}");
    }

    #[test]
    fn canary_phrase_from_the_domain_skill_is_injected() {
        let fixture = fixture();
        std::fs::write(
            fixture.project.root.join("skills/rust-core/SKILL.md"),
            "---\nname: rust-core\ndescription: core\ntriggers: [borrow checker]\n---\n# Core\nCANARY-7f1c: name the moved value.\n",
        )
        .unwrap();
        let output = evaluate_str(
            Agent::Claude,
            r#"{"prompt":"rust borrow checker error"}"#,
            &fixture.project,
        )
        .unwrap();
        assert!(
            context_of(&output).contains("CANARY-7f1c: name the moved value."),
            "{output}"
        );
    }

    #[test]
    fn non_rust_prompt_emits_nothing() {
        let fixture = fixture();
        assert_eq!(
            evaluate_str(
                Agent::Claude,
                r#"{"prompt":"how is the weather"}"#,
                &fixture.project
            ),
            None
        );
        assert_eq!(
            evaluate_str(
                Agent::Opencode,
                r#"{"prompt":{"text":"how is the weather"}}"#,
                &fixture.project
            ),
            None
        );
    }

    #[test]
    fn invalid_json_or_missing_prompt_emits_nothing() {
        let fixture = fixture();
        for payload in ["", "not json", "{}", r#"{"prompt":""}"#, r#"{"prompt":42}"#] {
            assert_eq!(
                evaluate_str(Agent::Claude, payload, &fixture.project),
                None,
                "{payload}"
            );
        }
    }

    #[test]
    fn prompt_aliases_are_extracted() {
        for payload in [
            json!({"prompt": "a"}),
            json!({"message": "a"}),
            json!({"userPrompt": "a"}),
            json!({"user_prompt": "a"}),
            json!({"text": "a"}),
            json!({"prompt": {"text": "a"}}),
            json!({"message": {"text": "a"}}),
        ] {
            assert_eq!(prompt_of(&payload), Some("a"), "{payload}");
        }
        assert_eq!(prompt_of(&json!({"prompt": {"text": ""}})), None);
    }

    #[test]
    fn tied_domains_attach_only_the_router() {
        let fixture = fixture();
        std::fs::write(
            fixture.project.root.join("SKILL.md"),
            "---\nname: rust-super-skills\ndescription: router\ntriggers: [rust]\nrelated: [rust-core, rust-web]\n---\n# Router\n",
        )
        .unwrap();
        std::fs::create_dir_all(fixture.project.root.join("skills/rust-web")).unwrap();
        std::fs::write(
            fixture.project.root.join("skills/rust-web/SKILL.md"),
            "---\nname: rust-web\ndescription: web\ntriggers: [rust, borrow checker]\n---\n# Web\n",
        )
        .unwrap();
        let output = evaluate_str(
            Agent::Opencode,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value, json!({"skills":[{"id":"rust-super-skills"}]}));
    }

    #[test]
    fn never_more_than_two_skills() {
        let fixture = fixture();
        std::fs::write(
            fixture.project.root.join("SKILL.md"),
            "---\nname: rust-super-skills\ndescription: router\ntriggers: [rust]\nrelated: [rust-core, rust-web, rust-async]\n---\n# Router\n",
        )
        .unwrap();
        for (name, triggers) in [
            ("rust-web", "borrow checker"),
            ("rust-async", "borrow checker"),
        ] {
            std::fs::create_dir_all(fixture.project.root.join(format!("skills/{name}"))).unwrap();
            std::fs::write(
                fixture.project.root.join(format!("skills/{name}/SKILL.md")),
                format!(
                    "---\nname: {name}\ndescription: d\ntriggers: [{triggers}]\n---\n# {name}\n"
                ),
            )
            .unwrap();
        }
        let output = evaluate_str(
            Agent::Opencode,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["skills"].as_array().unwrap().len(), MAX_SKILLS);
    }

    #[test]
    fn activation_log_has_the_hash_but_not_the_prompt() {
        let fixture = fixture();
        let prompt = "fix the rust MARKER-91ae borrow checker error";
        let payload = json!({"prompt": prompt}).to_string();
        assert!(evaluate_str(Agent::Claude, &payload, &fixture.project).is_some());

        let log = std::fs::read_to_string(fixture.project.root.join(LOG_RELATIVE)).unwrap();
        assert!(!log.contains("MARKER-91ae"), "{log}");
        assert!(
            log.contains(&crate::fetch::sha256(prompt.as_bytes())),
            "{log}"
        );
        let record: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(record["skills"], json!(["rust-super-skills", "rust-core"]));
        assert_eq!(record["version"], env!("CARGO_PKG_VERSION"));
        assert!(record["score"].is_u64());
        assert!(record["ts"].is_string());
    }

    #[test]
    fn an_unwritable_log_does_not_block_output() {
        let fixture = fixture();
        // A file where the log directory should be makes create_dir_all fail.
        std::fs::write(
            fixture.project.root.join(".rust-super-skills"),
            "not a directory",
        )
        .unwrap();
        let output = evaluate_str(
            Agent::Claude,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        );
        assert!(output.is_some());
    }

    #[test]
    fn bounded_returns_none_on_timeout() {
        let late = bounded(Duration::from_millis(10), || {
            std::thread::sleep(Duration::from_millis(200));
            Some("late")
        });
        assert_eq!(late, None);
        assert_eq!(
            bounded(Duration::from_secs(1), || Some("fast")),
            Some("fast")
        );
    }

    #[test]
    fn unknown_agent_is_rejected() {
        assert_eq!(Agent::parse("nope"), None);
        assert_eq!(Agent::parse("claude"), Some(Agent::Claude));
    }
}
