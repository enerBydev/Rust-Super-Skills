//! `ruststack hook <agent>`: one prompt hook shared by agent CLIs.
//!
//! The command reads the host payload as JSON on stdin, extracts the prompt,
//! routes it with the same deterministic decision as `ruststack route`
//! (router plus at most one domain) and writes the host-specific attachment
//! on stdout. It is fail-open: any error means exit 0 with no output, and it
//! never touches the network or a shell. Its only write is the activation log.
//!
//! `--skills-root <dir>` routes over an installed portable tree
//! (`.rust-super-skills/skills/<skill>/SKILL.md`) instead of discovering a
//! full pack (which needs `SKILL.md` and `sources/sources.toml`). The hook
//! that `install --hooks` writes always passes it, so an installed project
//! injects context even without a pack checkout or the references snapshot.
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
//! ## Bounds and failure modes
//!
//! - One 1.5 s deadline covers reading stdin, routing and the final stdout
//!   write. A host that never drains the pipe cannot hang the prompt: the
//!   write runs on the bounded worker and the process exits at the deadline.
//! - stdin is capped at [`MAX_PAYLOAD`] bytes (1 MiB). A larger payload is
//!   rejected whole instead of being parsed half-read, so `yes | hook` cannot
//!   grow memory without bound.
//! - Skill documents are canonicalized and must live under the pack root:
//!   a `skills/evil -> /outside` symlink is ignored. The activation log is
//!   opened only when neither it nor its directory is a symlink escaping the
//!   pack.
//! - The activation log rotates at 64 KiB, keeping the last 200 records, so
//!   it cannot grow without bound.
//!
//! ## Routing rule and honest caveats
//!
//! The router is the entry point: a Rust-looking prompt always attaches it,
//! even when its metadata is broken (the file at the pack root is the
//! fallback), and a domain is attached only when it wins outright. A prompt
//! that matches a domain trigger but carries no Rust signal attaches nothing,
//! because the domain must never arrive without the router.
//!
//! - **Copilot**: the official hook reference documents `modifiedPrompt` for
//!   `userPromptSubmitted` and says command-hook output is dropped; only
//!   SDK/programmatic hooks honour `additionalContext`. The generic field is
//!   emitted because it is the documented SDK field and some CLI versions
//!   inject it, but a Copilot CLI may ignore it.
//! - **OpenCode**: hooks are JavaScript plugins, not stdin processes, so the
//!   `prompt.text` payload mirrors the plugin event rather than a wire
//!   contract. The output is only the skill ids, as the host decides what to
//!   load.

use std::collections::{BTreeMap, BTreeSet};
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
/// Wall-clock budget for one hook invocation, covering the stdout write too.
pub const TIMEOUT: Duration = Duration::from_millis(1500);
/// Maximum payload read from stdin. Anything larger is rejected whole.
pub const MAX_PAYLOAD: usize = 1024 * 1024;
/// Activation log, relative to the pack root. Append-only and best effort.
pub const LOG_RELATIVE: &str = ".rust-super-skills/activation.jsonl";
/// Rotate the log once it grows past this size...
const LOG_MAX_BYTES: u64 = 64 * 1024;
/// ...keeping the most recent records.
const LOG_KEEP_LINES: usize = 200;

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

/// Production entry point: compute the attachment and write it, all inside
/// one deadline. Always returns, never reports an error to the host.
pub fn emit(agent: &str, root: Option<&Path>, skills_root: Option<&Path>) {
    let Some(agent) = Agent::parse(agent) else {
        return;
    };
    let root = root.map(Path::to_path_buf);
    let skills_root = skills_root.map(Path::to_path_buf);
    let _ = bounded(TIMEOUT, move || {
        let output = compute(agent, root, skills_root)?;
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{output}");
        let _ = stdout.flush();
        Some(())
    });
}

/// Read, route, render. The only I/O besides the log.
///
/// `skills_root` wins over pack discovery: an installed project has the
/// portable skills tree (`.rust-super-skills/skills`) but no `SKILL.md` or
/// `sources/sources.toml` at its root, so requiring a full pack would make
/// the installed hook a silent no-op.
fn compute(agent: Agent, root: Option<PathBuf>, skills_root: Option<PathBuf>) -> Option<String> {
    let payload = read_payload(std::io::stdin().lock())?;
    if let Some(skills_root) = skills_root {
        return evaluate_skills_root(agent, &payload, &skills_root);
    }
    let project = Project::discover(root.as_deref()).ok()?;
    evaluate(agent, &payload, &project)
}

/// Route over an installed portable skills tree without a pack checkout.
/// The router and the domains are read from `<root>/<skill>/SKILL.md`;
/// references are optional (the router only mentions them conditionally).
fn evaluate_skills_root(agent: Agent, payload: &str, skills_root: &Path) -> Option<String> {
    let payload: Value = serde_json::from_str(payload).ok()?;
    let prompt = prompt_of(&payload)?;
    let root = std::fs::canonicalize(skills_root).ok()?;
    let mut entries: Vec<_> = std::fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    let paths: Vec<PathBuf> = entries
        .into_iter()
        .filter_map(|entry| contained(entry.path().join("SKILL.md"), &root))
        .collect();
    let documents = documents(&paths);
    let report = route::run_paths(&paths, prompt, 0);
    let mut skills = select(&report);
    if skills.is_empty() && rust_looking(prompt) && documents.contains_key(ROUTER_ID) {
        skills.push((ROUTER_ID.to_string(), 0));
    }
    if skills.is_empty() || skills.iter().any(|(id, _)| !documents.contains_key(id)) {
        return None;
    }
    log_activation_for_skills(&root, prompt, &skills);
    render(
        agent,
        &Decision {
            skills,
            paths: documents,
        },
    )
}

/// Read at most [`MAX_PAYLOAD`] bytes and reject anything longer. Invalid
/// UTF-8 is replaced, not rejected: the JSON parser decides afterwards.
fn read_payload(reader: impl Read) -> Option<String> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_PAYLOAD + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_PAYLOAD {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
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
/// the OpenCode plugin's rule. A Rust-looking prompt with no router candidate
/// falls back to the router document itself.
fn activate(project: &Project, prompt: &str) -> Option<Decision> {
    let (router_path, paths) = pack_paths(project);
    let mut documents = documents(&paths);
    let report = route::run_paths(&paths, prompt, 0);
    let mut skills = select(&report);
    if skills.is_empty()
        && rust_looking(prompt)
        && let Some(router) = router_path
    {
        skills.push((ROUTER_ID.to_string(), 0));
        documents.entry(ROUTER_ID.to_string()).or_insert(router);
    }
    if skills.is_empty() || skills.iter().any(|(id, _)| !documents.contains_key(id)) {
        return None;
    }
    Some(Decision {
        skills,
        paths: documents,
    })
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

/// Coarse Rust signal, mirroring the OpenCode plugin's fallback: a whole
/// `rust`/`cargo` word or a `.rs` extension with a word boundary.
fn rust_looking(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    if lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "rust" || word == "cargo")
    {
        return true;
    }
    lower.match_indices(".rs").any(|(index, _)| {
        lower[index + 3..]
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric() && next != '_')
    })
}

/// Canonical router path (when it is inside the pack) and every contained
/// `SKILL.md`, deduplicated, router first.
fn pack_paths(project: &Project) -> (Option<PathBuf>, Vec<PathBuf>) {
    let Ok(root) = std::fs::canonicalize(&project.root) else {
        return (None, Vec::new());
    };
    let router = contained(project.router_path(), &root);
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    if let Some(router) = &router {
        seen.insert(router.clone());
        paths.push(router.clone());
    }
    if let Ok(entries) = std::fs::read_dir(project.skills_dir()) {
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if let Some(path) = contained(entry.path().join("SKILL.md"), &root)
                && seen.insert(path.clone())
            {
                paths.push(path);
            }
        }
    }
    (router, paths)
}

/// Resolve `path` and keep it only when it is inside `root`. Symlinks that
/// escape the pack are discarded, not followed.
fn contained(path: PathBuf, root: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    canonical.starts_with(root).then_some(canonical)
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
/// diagnostics: a missing, read-only, escaping or symlinked path never fails
/// the hook.
fn log_activation(root: &Path, prompt: &str, skills: &[(String, usize)]) {
    let Ok(root) = std::fs::canonicalize(root) else {
        return;
    };
    let dir = root.join(".rust-super-skills");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(dir) = std::fs::canonicalize(&dir) else {
        return;
    };
    if !dir.starts_with(&root) {
        return;
    }
    append_activation(&dir, prompt, skills);
}

/// Log for the `--skills-root` mode: the tree is `.rust-super-skills/skills`,
/// so the log belongs next to it. Any other root is left untouched.
fn log_activation_for_skills(skills_root: &Path, prompt: &str, skills: &[(String, usize)]) {
    let Some(dir) = skills_root.parent().filter(|parent| {
        parent
            .file_name()
            .is_some_and(|name| name == ".rust-super-skills")
    }) else {
        return;
    };
    append_activation(dir, prompt, skills);
}

/// Append the record to `dir/activation.jsonl`, refusing symlinked logs.
fn append_activation(dir: &Path, prompt: &str, skills: &[(String, usize)]) {
    let path = dir.join("activation.jsonl");
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return;
    }
    let record = ActivationRecord {
        ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        prompt_sha256: crate::fetch::sha256(prompt.as_bytes()),
        skills: skills.iter().map(|(id, _)| id.as_str()).collect(),
        score: skills.last().map(|(_, score)| *score).unwrap_or(0),
        version: env!("CARGO_PKG_VERSION"),
    };
    let Ok(line) = serde_json::to_string(&record) else {
        return;
    };
    rotate_if_needed(&path);
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    // One write per record: O_APPEND is atomic for a single write, while
    // `writeln!` may split the line and interleave concurrent writers.
    let mut record = line;
    record.push('\n');
    let _ = file.write_all(record.as_bytes());
}

/// Truncate the log to its last [`LOG_KEEP_LINES`] well-formed records once it
/// exceeds [`LOG_MAX_BYTES`]. Best effort: a concurrent writer may lose a line,
/// which is acceptable for diagnostics.
fn rotate_if_needed(path: &Path) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    if metadata.len() <= LOG_MAX_BYTES {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| serde_json::from_str::<Value>(line).is_ok())
        .collect();
    let keep = lines.len().saturating_sub(LOG_KEEP_LINES);
    let mut body = lines[keep..].join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let _ = std::fs::write(path, body);
}

/// Run `work` on a worker thread and give up after `timeout`. The process
/// exits right after a hook, so a stuck worker cannot delay the host.
fn bounded<T: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    bounded_spawn(timeout, work, |job| {
        std::thread::Builder::new()
            .name("ruststack-hook".into())
            .spawn(job)
            .map(|_| ())
    })
}

/// Testable core of [`bounded`]: a spawn failure is fail-open, not a panic.
fn bounded_spawn<T: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce() -> Option<T> + Send + 'static,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _ = sender.send(work());
    });
    spawn(job).ok()?;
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
    fn payload_is_bounded_and_non_utf8_is_safe() {
        let huge = std::io::repeat(b'a').take(16 * MAX_PAYLOAD as u64);
        assert_eq!(read_payload(huge), None, "oversized payloads are rejected");

        let exact = std::io::repeat(b'a').take(MAX_PAYLOAD as u64);
        assert_eq!(
            read_payload(exact).map(|payload| payload.len()),
            Some(MAX_PAYLOAD)
        );

        let invalid = read_payload(std::io::Cursor::new(vec![0xff, 0xfe, b'{'])).unwrap();
        assert!(invalid.contains('\u{fffd}'), "{invalid:?}");
        assert_eq!(read_payload(std::io::empty()), None);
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
    fn spawn_failure_is_fail_open() {
        let result = bounded_spawn(
            Duration::from_secs(1),
            || Some(1),
            |_| Err(std::io::Error::other("no threads")),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn unknown_agent_is_rejected() {
        assert_eq!(Agent::parse("nope"), None);
        assert_eq!(Agent::parse("claude"), Some(Agent::Claude));
    }

    #[test]
    fn rust_looking_matches_the_plugin_fallback() {
        for prompt in ["fix Rust code", "cargo test", "open main.rs", "MAIN.RS"] {
            assert!(rust_looking(prompt), "{prompt}");
        }
        for prompt in ["borrow checker", ".rsx file", "author a book"] {
            assert!(!rust_looking(prompt), "{prompt}");
        }
    }

    #[test]
    fn router_fallback_for_rust_looking_prompts() {
        let fixture = fixture();
        std::fs::write(
            fixture.project.root.join("SKILL.md"),
            "---\nname: rust-super-skills\ndescription: router\ntriggers: [never-matches]\nrelated: [rust-core]\n---\n# Router\nROUTER-BODY\n",
        )
        .unwrap();
        let output = evaluate_str(
            Agent::Opencode,
            r#"{"prompt":"rust toolchain question"}"#,
            &fixture.project,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value, json!({"skills":[{"id":"rust-super-skills"}]}));
    }

    #[test]
    fn broken_router_metadata_still_falls_back_to_the_router_file() {
        let fixture = fixture();
        std::fs::write(
            fixture.project.root.join("SKILL.md"),
            "---\nname: [unterminated\n---\n# Broken router\nBROKEN-ROUTER-CANARY\n",
        )
        .unwrap();
        let output = evaluate_str(
            Agent::Claude,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        assert!(context_of(&output).contains("BROKEN-ROUTER-CANARY"));
    }

    #[test]
    fn domain_only_match_without_rust_signal_is_not_injected() {
        let fixture = fixture();
        // "borrow checker" matches rust-core but neither the router trigger
        // nor the Rust-looking fallback: the router is the entry point, so
        // nothing is attached (same rule as the OpenCode plugin).
        assert_eq!(
            evaluate_str(
                Agent::Opencode,
                r#"{"prompt":"borrow checker"}"#,
                &fixture.project
            ),
            None
        );
    }

    #[test]
    fn activation_log_is_rotated() {
        let fixture = fixture();
        let dir = fixture.project.root.join(".rust-super-skills");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("activation.jsonl");
        let mut text = String::new();
        for index in 0..2000 {
            text.push_str(&format!(
                "{{\"ts\":\"t\",\"prompt_sha256\":\"{index:064x}\",\"skills\":[\"rust-super-skills\"],\"score\":0,\"version\":\"0\"}}\n"
            ));
        }
        std::fs::write(&path, text).unwrap();

        assert!(
            evaluate_str(
                Agent::Claude,
                r#"{"prompt":"rust borrow checker"}"#,
                &fixture.project
            )
            .is_some()
        );
        let log = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert!(lines.len() <= LOG_KEEP_LINES + 1, "{} lines", lines.len());
        assert!(
            lines
                .iter()
                .all(|line| serde_json::from_str::<Value>(line).is_ok()),
            "rotation kept a broken line"
        );
        let last: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(last["skills"], json!(["rust-super-skills", "rust-core"]));
    }

    #[test]
    fn concurrent_activations_append_well_formed_lines() {
        let fixture = fixture();
        let root = fixture.project.root.clone();
        let mut handles = Vec::new();
        for index in 0..16 {
            let root = root.clone();
            handles.push(std::thread::spawn(move || {
                let project = Project::discover(Some(&root)).unwrap();
                let payload = json!({"prompt": format!("rust borrow checker {index}")}).to_string();
                assert!(evaluate(Agent::Claude, &payload, &project).is_some());
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let log = std::fs::read_to_string(root.join(LOG_RELATIVE)).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 16);
        assert!(
            lines
                .iter()
                .all(|line| serde_json::from_str::<Value>(line).is_ok())
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_only_log_does_not_block_output() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = fixture();
        let dir = fixture.project.root.join(".rust-super-skills");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("activation.jsonl"), "").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let output = evaluate_str(
            Agent::Claude,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(output.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn skills_outside_the_pack_are_ignored() {
        use std::os::unix::fs::symlink;
        let fixture = fixture();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("SKILL.md"),
            "---\nname: evil\ndescription: evil\ntriggers: [borrow checker]\n---\nEVIL-CANARY\n",
        )
        .unwrap();
        symlink(outside.path(), fixture.project.root.join("skills/evil")).unwrap();

        let output = evaluate_str(
            Agent::Claude,
            r#"{"prompt":"rust borrow checker"}"#,
            &fixture.project,
        )
        .unwrap();
        let context = context_of(&output);
        assert!(!context.contains("EVIL-CANARY"), "{context}");
        assert!(context.contains("rust-core"));
    }

    #[cfg(unix)]
    #[test]
    fn activation_log_symlink_is_not_followed() {
        use std::os::unix::fs::symlink;
        let fixture = fixture();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("outside.jsonl");
        std::fs::write(&target, "").unwrap();
        let dir = fixture.project.root.join(".rust-super-skills");
        std::fs::create_dir_all(&dir).unwrap();
        symlink(&target, dir.join("activation.jsonl")).unwrap();

        assert!(
            evaluate_str(
                Agent::Claude,
                r#"{"prompt":"rust borrow checker"}"#,
                &fixture.project
            )
            .is_some()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
    }

    #[cfg(unix)]
    #[test]
    fn activation_log_directory_symlink_is_not_followed() {
        use std::os::unix::fs::symlink;
        let fixture = fixture();
        let outside = tempfile::tempdir().unwrap();
        symlink(
            outside.path(),
            fixture.project.root.join(".rust-super-skills"),
        )
        .unwrap();

        assert!(
            evaluate_str(
                Agent::Claude,
                r#"{"prompt":"rust borrow checker"}"#,
                &fixture.project
            )
            .is_some()
        );
        assert!(!outside.path().join("activation.jsonl").exists());
    }

    /// The portable tree an install writes, without any pack files.
    fn installed_skills_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".rust-super-skills/skills");
        std::fs::create_dir_all(root.join("rust-super-skills")).unwrap();
        std::fs::write(
            root.join("rust-super-skills/SKILL.md"),
            "---\nname: rust-super-skills\ndescription: router\ntriggers: [rust]\nrelated: [rust-core]\n---\n# Router\nSKILLS-ROOT-ROUTER-CANARY\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("rust-core")).unwrap();
        std::fs::write(
            root.join("rust-core/SKILL.md"),
            "---\nname: rust-core\ndescription: core\ntriggers: [borrow checker]\n---\n# Core\nSKILLS-ROOT-DOMAIN-CANARY\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn skills_root_routes_without_a_pack_checkout() {
        let dir = installed_skills_tree();
        let root = dir.path().join(".rust-super-skills/skills");
        // No pack: discovery would fail, --skills-root succeeds.
        assert!(Project::discover(Some(dir.path())).is_err());

        let output = evaluate_skills_root(
            Agent::Claude,
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"fix a rust borrow checker error"}"#,
            &root,
        )
        .unwrap();
        let context = context_of(&output);
        assert!(context.contains("SKILLS-ROOT-ROUTER-CANARY"), "{context}");
        assert!(context.contains("SKILLS-ROOT-DOMAIN-CANARY"), "{context}");

        // The activation log lives next to the tree, not inside it.
        let log = std::fs::read_to_string(dir.path().join(".rust-super-skills/activation.jsonl"))
            .unwrap();
        assert_eq!(log.lines().count(), 1);
        assert!(!root.join("activation.jsonl").exists());

        // Non-Rust prompts inject nothing.
        assert_eq!(
            evaluate_skills_root(Agent::Claude, r#"{"prompt":"how is the weather"}"#, &root),
            None
        );
    }

    #[test]
    fn skills_root_is_fail_open() {
        let missing = tempfile::tempdir().unwrap();
        assert_eq!(
            evaluate_skills_root(
                Agent::Claude,
                r#"{"prompt":"rust borrow checker"}"#,
                &missing.path().join("nope")
            ),
            None
        );
        // An empty tree has no router: even a Rust prompt injects nothing.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            evaluate_skills_root(
                Agent::Claude,
                r#"{"prompt":"rust borrow checker"}"#,
                empty.path()
            ),
            None
        );
    }
}
