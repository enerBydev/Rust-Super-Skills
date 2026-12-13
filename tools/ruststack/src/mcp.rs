//! Model Context Protocol server over stdio.
//!
//! Implements the JSON-RPC core an agent client needs: `initialize`,
//! `tools/list`, `tools/call` (search, route, status, list_skills, get_skill,
//! route_and_load), `resources/list`, `resources/read` and `ping`, with one
//! JSON message per line on stdin/stdout. Logs stay on stderr, so stdout is a
//! clean protocol stream. No network and no extra dependency: MCP's stdio
//! transport is newline-delimited JSON-RPC 2.0.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::frontmatter;
use crate::project::Project;
use crate::route;
use crate::search::{self, SearchOptions};
use crate::status;
use crate::validate::ROUTER_NAME;

/// Protocol revision this server implements by default.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Older revision accepted for clients that still request it.
const OLD_PROTOCOL_VERSION: &str = "2024-11-05";
/// Default token budget for `route_and_load`.
const DEFAULT_TOKEN_BUDGET: usize = 4000;
/// URI scheme for skill resources: `skill://<name>/SKILL.md`.
const RESOURCE_PREFIX: &str = "skill://";
const RESOURCE_SUFFIX: &str = "/SKILL.md";
/// MIME type of every served document.
const MARKDOWN: &str = "text/markdown";

/// Serve MCP messages until stdin closes.
pub fn serve(project: &Project, mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_line(project, trimmed) {
            writeln!(output, "{}", serde_json::to_string(&response)?)?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Handle one raw line, including JSON parse errors (-32700).
pub fn handle_line(project: &Project, line: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(request) => handle_request(project, &request),
        Err(err) => Some(error_response(
            Value::Null,
            -32700,
            &format!("parse error: {err}"),
        )),
    }
}

/// Handle one JSON-RPC request or notification. Notifications (no `id`) never
/// produce a response.
pub fn handle_request(project: &Project, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let outcome = match method {
        "initialize" => Ok(initialize(request)),
        "notifications/initialized" => Ok(Value::Null),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => call_tool(project, request),
        "resources/list" => {
            list_resources(project).map_err(|err| (-32603, format!("listing resources: {err:#}")))
        }
        "resources/read" => read_resource(project, request),
        "" => Err((-32600, "invalid request: missing method".to_string())),
        other => Err((-32601, format!("method not found: {other}"))),
    };
    let id = id?;
    Some(match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => error_response(id, code, &message),
    })
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn initialize(request: &Value) -> Value {
    let requested = request
        .pointer("/params/protocolVersion")
        .and_then(Value::as_str);
    let protocol = match requested {
        Some(version) if version == PROTOCOL_VERSION || version == OLD_PROTOCOL_VERSION => version,
        _ => PROTOCOL_VERSION,
    };
    json!({
        "protocolVersion": protocol,
        "capabilities": {
            "tools": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false }
        },
        "serverInfo": { "name": "ruststack", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Search, route and load Rust-Super-Skills skills and inspect the knowledge pack."
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "search",
            "description": "Ranked full-text search (BM25) over the knowledge snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "domain": { "type": "string" },
                    "source": { "type": "string" },
                    "limit": { "type": "integer" },
                    "context": { "type": "integer" },
                    "token_budget": { "type": "integer" },
                    "max_per_file": { "type": "integer" },
                    "semantic": { "type": "boolean" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "route",
            "description": "Rank domain skills for a task description.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "status",
            "description": "Freshness and inventory of the knowledge pack.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_skills",
            "description": "Catalog of every skill: name, description, triggers and domain.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_skill",
            "description": "Full SKILL.md document for one skill plus its domain reference paths.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "route_and_load",
            "description": "Route a task, then load the router and winning skills within a token budget.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_skills": { "type": "integer", "minimum": 1, "maximum": 2 },
                    "token_budget": { "type": "integer", "minimum": 0 }
                },
                "required": ["query"]
            }
        }
    ])
}

fn call_tool(project: &Project, request: &Value) -> std::result::Result<Value, (i64, String)> {
    let name = request
        .pointer("/params/name")
        .and_then(Value::as_str)
        .ok_or((-32602, "missing tool name".to_string()))?;
    let args = request
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if name == "get_skill" {
        return tool_get_skill(project, &args).map(tool_success);
    }
    let result = match name {
        "search" => tool_search(project, &args),
        "route" => tool_route(project, &args),
        "status" => {
            status::status(project).map(|report| serde_json::to_value(report).unwrap_or_default())
        }
        "list_skills" => tool_list_skills(project),
        "route_and_load" => tool_route_and_load(project, &args),
        other => return Err((-32602, format!("unknown tool: {other}"))),
    };
    Ok(match result {
        Ok(value) => tool_success(value),
        Err(err) => tool_failure(err),
    })
}

fn tool_success(value: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
        "isError": false
    })
}

fn tool_failure(err: anyhow::Error) -> Value {
    json!({
        "content": [{ "type": "text", "text": format!("{err:#}") }],
        "isError": true
    })
}

fn tool_search(project: &Project, args: &Value) -> Result<Value> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("search requires a `query` string"))?;
    let options = SearchOptions {
        query: query.to_string(),
        domain: string_arg(args, "domain"),
        source: string_arg(args, "source"),
        limit: usize_arg(args, "limit").unwrap_or(50),
        context: usize_arg(args, "context").unwrap_or(0),
        token_budget: usize_arg(args, "token_budget").unwrap_or(4000),
        max_per_file: usize_arg(args, "max_per_file").unwrap_or(3),
        semantic: args
            .get("semantic")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    let report = search::run(project, &options)?;
    Ok(serde_json::to_value(report)?)
}

fn tool_route(project: &Project, args: &Value) -> Result<Value> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("route requires a `query` string"))?;
    let limit = usize_arg(args, "limit").unwrap_or(2);
    let report = route::run(project, query, limit)?;
    Ok(serde_json::to_value(report)?)
}

fn tool_list_skills(project: &Project) -> Result<Value> {
    let catalog = skill_catalog(project)?;
    let skills: Vec<Value> = catalog
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "description": entry.description,
                "triggers": entry.triggers,
                "domain": entry.domain,
                "path": entry.relative,
                "uri": entry.uri(),
            })
        })
        .collect();
    Ok(json!({ "skills": skills }))
}

fn tool_get_skill(project: &Project, args: &Value) -> std::result::Result<Value, (i64, String)> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "get_skill requires a `name` string".to_string()))?;
    let (entry, content) = load_skill(project, name)?;
    let references = domain_references(project, &entry.domain)
        .map_err(|err| (-32603, format!("listing references: {err:#}")))?;
    Ok(json!({
        "name": entry.name,
        "description": entry.description,
        "domain": entry.domain,
        "path": entry.relative,
        "content": content,
        "estimated_tokens": estimate_tokens(&content),
        "references": references,
    }))
}

fn tool_route_and_load(project: &Project, args: &Value) -> Result<Value> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("route_and_load requires a `query` string"))?;
    let max_skills = usize_arg(args, "max_skills").unwrap_or(2).clamp(1, 2);
    let token_budget = usize_arg(args, "token_budget").unwrap_or(DEFAULT_TOKEN_BUDGET);
    let routed = route::run(project, query, max_skills)?;
    let catalog = skill_catalog(project)?;

    let mut names = vec![ROUTER_NAME.to_string()];
    names.extend(
        routed
            .candidates
            .iter()
            .map(|candidate| candidate.skill.clone()),
    );

    let mut remaining = token_budget;
    let mut skills = Vec::new();
    let mut truncated = false;
    let mut used = 0usize;
    for name in names {
        let Some(entry) = catalog.iter().find(|entry| entry.name == name) else {
            continue;
        };
        let text = std::fs::read_to_string(entry.path(project))
            .with_context(|| format!("reading {}", entry.relative))?;
        let (content, cut) = fit_budget(text, &mut remaining, token_budget);
        if content.is_empty() && cut {
            truncated = true;
            break;
        }
        let tokens = estimate_tokens(&content);
        used += tokens;
        truncated |= cut;
        skills.push(json!({
            "name": entry.name,
            "role": if entry.is_router() { "router" } else { "domain" },
            "path": entry.relative,
            "content": content,
            "estimated_tokens": tokens,
            "truncated": cut,
        }));
        if cut {
            break;
        }
    }
    Ok(json!({
        "query": routed.query,
        "max_skills": max_skills,
        "token_budget": token_budget,
        "skills": skills,
        "estimated_tokens": used,
        "truncated": truncated,
    }))
}

/// Fit a document into the remaining token budget. A budget of 0 means
/// unlimited (the same convention as `search`); otherwise the text is cut on a
/// character boundary and the caller learns it was truncated.
fn fit_budget(text: String, remaining: &mut usize, token_budget: usize) -> (String, bool) {
    if token_budget == 0 {
        return (text, false);
    }
    let cost = estimate_tokens(&text);
    if cost <= *remaining {
        *remaining -= cost;
        return (text, false);
    }
    let max_chars = remaining.saturating_mul(4);
    *remaining = 0;
    (text.chars().take(max_chars).collect(), true)
}

fn list_resources(project: &Project) -> Result<Value> {
    let catalog = skill_catalog(project)?;
    let resources: Vec<Value> = catalog
        .iter()
        .map(|entry| {
            json!({
                "uri": entry.uri(),
                "name": entry.name,
                "description": entry.description,
                "mimeType": MARKDOWN,
            })
        })
        .collect();
    Ok(json!({ "resources": resources }))
}

fn read_resource(project: &Project, request: &Value) -> std::result::Result<Value, (i64, String)> {
    let uri = request
        .pointer("/params/uri")
        .and_then(Value::as_str)
        .ok_or((-32602, "resources/read requires a `uri` string".to_string()))?;
    let name = parse_resource_uri(uri)?;
    let (entry, content) = load_skill(project, name)?;
    Ok(json!({
        "contents": [{
            "uri": entry.uri(),
            "mimeType": MARKDOWN,
            "text": content,
        }]
    }))
}

/// Parse `skill://<name>/SKILL.md`; anything else is rejected before touching
/// the filesystem.
fn parse_resource_uri(uri: &str) -> std::result::Result<&str, (i64, String)> {
    uri.strip_prefix(RESOURCE_PREFIX)
        .and_then(|rest| rest.strip_suffix(RESOURCE_SUFFIX))
        .filter(|name| !name.is_empty() && !name.contains('/') && !name.contains('\\'))
        .ok_or_else(|| (-32602, format!("unsupported resource uri: {uri}")))
}

/// One servable skill document from the pack catalog.
struct SkillEntry {
    name: String,
    description: String,
    triggers: Vec<String>,
    domain: String,
    /// Path relative to the pack root.
    relative: String,
}

impl SkillEntry {
    fn uri(&self) -> String {
        format!("{RESOURCE_PREFIX}{}{RESOURCE_SUFFIX}", self.name)
    }

    fn path(&self, project: &Project) -> std::path::PathBuf {
        project.path(&self.relative)
    }

    fn is_router(&self) -> bool {
        self.relative == "SKILL.md"
    }
}

/// Discover every servable skill: the root router plus `skills/<name>/SKILL.md`.
/// Directory names are the canonical skill names, so lookups never join user
/// input onto a path.
fn skill_catalog(project: &Project) -> Result<Vec<SkillEntry>> {
    let mut catalog = Vec::new();
    let router = project.router_path();
    if router.is_file() {
        let text = std::fs::read_to_string(&router)
            .with_context(|| format!("reading {}", router.display()))?;
        let metadata = frontmatter::parse(&text).ok();
        catalog.push(SkillEntry {
            name: metadata
                .as_ref()
                .and_then(|fm| fm.str("name"))
                .unwrap_or(ROUTER_NAME)
                .to_string(),
            description: metadata
                .as_ref()
                .and_then(|fm| fm.str("description"))
                .unwrap_or_default()
                .to_string(),
            triggers: metadata
                .as_ref()
                .map(|fm| fm.list("triggers").to_vec())
                .unwrap_or_default(),
            domain: metadata
                .as_ref()
                .and_then(|fm| fm.str("domain"))
                .unwrap_or("router")
                .to_string(),
            relative: "SKILL.md".to_string(),
        });
    }
    let skills_dir = project.skills_dir();
    if skills_dir.is_dir() {
        let mut children: Vec<_> = std::fs::read_dir(&skills_dir)?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            if !child.path().is_dir() {
                continue;
            }
            let name = child.file_name().to_string_lossy().into_owned();
            let relative = format!("skills/{name}/SKILL.md");
            let path = project.path(&relative);
            if !path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let metadata = frontmatter::parse(&text).ok();
            catalog.push(SkillEntry {
                name,
                description: metadata
                    .as_ref()
                    .and_then(|fm| fm.str("description"))
                    .unwrap_or_default()
                    .to_string(),
                triggers: metadata
                    .as_ref()
                    .map(|fm| fm.list("triggers").to_vec())
                    .unwrap_or_default(),
                domain: metadata
                    .as_ref()
                    .and_then(|fm| fm.str("domain"))
                    .unwrap_or_default()
                    .to_string(),
                relative,
            });
        }
    }
    Ok(catalog)
}

/// Reject names that could ever be interpreted as a path. The catalog
/// allowlist already makes traversal impossible; this keeps the contract
/// explicit and the error message obvious.
fn validate_skill_name(name: &str) -> std::result::Result<(), (i64, String)> {
    let invalid = name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.starts_with('.')
        || name.contains('\0')
        || Path::new(name).is_absolute();
    if invalid {
        return Err((-32602, format!("invalid skill name: {name:?}")));
    }
    Ok(())
}

/// Resolve a skill through the catalog allowlist, verify the canonical path
/// stays inside the pack's skill tree (or is the router) and read it.
fn load_skill(
    project: &Project,
    name: &str,
) -> std::result::Result<(SkillEntry, String), (i64, String)> {
    validate_skill_name(name)?;
    let catalog = skill_catalog(project)
        .map_err(|err| (-32603, format!("reading skill catalog: {err:#}")))?;
    let entry = catalog
        .into_iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| (-32602, format!("unknown skill: {name}")))?;
    let path = entry.path(project);
    ensure_servable(project, &path)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| (-32603, format!("reading {}: {err}", entry.relative)))?;
    Ok((entry, text))
}

/// The router lives at the pack root; every other document must canonicalize
/// under `skills/`, so symlinks cannot escape the catalog.
fn ensure_servable(project: &Project, path: &Path) -> std::result::Result<(), (i64, String)> {
    let canonical = path
        .canonicalize()
        .map_err(|err| (-32602, format!("cannot resolve {}: {err}", path.display())))?;
    let is_router = project
        .router_path()
        .canonicalize()
        .is_ok_and(|router| router == canonical);
    let inside_skills = project
        .skills_dir()
        .canonicalize()
        .is_ok_and(|skills| canonical.starts_with(skills));
    if is_router || inside_skills {
        Ok(())
    } else {
        Err((
            -32602,
            format!("path escapes the skill catalog: {}", path.display()),
        ))
    }
}

/// Reference directories available for a skill's domain: the source folders
/// under `references/<domain>/` (individual files would be thousands of
/// paths).
fn domain_references(project: &Project, domain: &str) -> Result<Vec<String>> {
    if domain.is_empty()
        || domain == "."
        || domain == ".."
        || domain.contains('/')
        || domain.contains('\\')
    {
        return Ok(Vec::new());
    }
    let references = project.references_dir();
    let domain_dir = references.join(domain);
    if !domain_dir.is_dir() {
        return Ok(Vec::new());
    }
    let root = references.canonicalize()?;
    if !domain_dir.canonicalize()?.starts_with(&root) {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = std::fs::read_dir(&domain_dir)?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries
        .into_iter()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            format!(
                "references/{domain}/{}",
                entry.file_name().to_string_lossy()
            )
        })
        .collect())
}

/// Approximate tokens of a document (chars / 4), matching `search`.
fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn string_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn usize_arg(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|value| value as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn request(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    fn call(name: &str, arguments: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
    }

    fn tool_report(response: &Value) -> Value {
        assert_eq!(response["result"]["isError"], false, "{response}");
        serde_json::from_str(
            response["result"]["content"][0]["text"]
                .as_str()
                .expect("tool text"),
        )
        .unwrap()
    }

    #[test]
    fn initialize_negotiates_the_protocol_version() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#),
        )
        .unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(response["result"]["serverInfo"]["name"], "ruststack");
        assert!(response["result"]["capabilities"]["tools"].is_object());
        assert!(response["result"]["capabilities"]["resources"].is_object());

        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        )
        .unwrap();
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
    }

    #[test]
    fn tools_list_exposes_every_tool() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#),
        )
        .unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "search",
                "route",
                "status",
                "list_skills",
                "get_skill",
                "route_and_load"
            ]
        );
        assert!(tools[0]["inputSchema"]["required"][0] == "query");
    }

    #[test]
    fn tools_call_dispatches_search_and_route() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "signal drives the ui\n").unwrap();

        let response = handle_request(
            &fixture.project,
            &request(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"signal"}}}"#,
            ),
        )
        .unwrap();
        assert_eq!(response["result"]["isError"], false);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let report: Value = serde_json::from_str(text).unwrap();
        assert_eq!(report["hits"].as_array().unwrap().len(), 1);

        let response = handle_request(
            &fixture.project,
            &request(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"route","arguments":{"query":"borrow checker"}}}"#,
            ),
        )
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let report: Value = serde_json::from_str(text).unwrap();
        assert_eq!(report["candidates"][0]["skill"], "rust-core");

        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"status","arguments":{}}}"#),
        )
        .unwrap();
        assert_eq!(response["result"]["isError"], false);
    }

    #[test]
    fn list_skills_reports_metadata_for_router_and_domains() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(&fixture.project, &call("list_skills", json!({}))).unwrap();
        let report = tool_report(&response);
        let skills = report["skills"].as_array().unwrap();

        let router = skills
            .iter()
            .find(|skill| skill["name"] == "rust-super-skills")
            .expect("router listed");
        assert_eq!(router["domain"], "router");
        assert_eq!(router["path"], "SKILL.md");
        assert_eq!(router["uri"], "skill://rust-super-skills/SKILL.md");
        assert!(
            router["triggers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|trigger| trigger == "rust")
        );

        let core = skills
            .iter()
            .find(|skill| skill["name"] == "rust-core")
            .expect("domain skill listed");
        assert_eq!(core["description"], "core skill");
        assert_eq!(core["domain"], "core");
        assert!(
            core["triggers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|trigger| trigger == "borrow checker")
        );
    }

    #[test]
    fn get_skill_returns_the_full_document_and_domain_references() {
        let fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&references).unwrap();
        std::fs::write(references.join("doc.md"), "text\n").unwrap();

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "rust-core"})),
        )
        .unwrap();
        let report = tool_report(&response);
        let expected =
            std::fs::read_to_string(fixture.project.skills_dir().join("rust-core/SKILL.md"))
                .unwrap();
        assert_eq!(report["content"], expected);
        assert_eq!(report["path"], "skills/rust-core/SKILL.md");
        assert_eq!(report["domain"], "core");
        assert_eq!(report["references"], json!(["references/core/demo"]));

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "rust-super-skills"})),
        )
        .unwrap();
        let report = tool_report(&response);
        let expected = std::fs::read_to_string(fixture.project.router_path()).unwrap();
        assert_eq!(report["content"], expected);
        assert_eq!(report["path"], "SKILL.md");
    }

    #[test]
    fn get_skill_rejects_paths_and_unknown_names() {
        let fixture = project_with_sources(Vec::new());
        for name in [
            "../etc/passwd",
            "/etc/passwd",
            "rust-core/../rust-core",
            "..",
            "",
            "missing",
        ] {
            let response = handle_request(
                &fixture.project,
                &call("get_skill", json!({ "name": name })),
            )
            .unwrap();
            assert_eq!(
                response["error"]["code"], -32602,
                "name {name:?}: {response}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn get_skill_rejects_symlinks_that_escape_the_pack() {
        let fixture = project_with_sources(Vec::new());
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "outside the pack").unwrap();
        let escape = fixture.project.skills_dir().join("escape");
        std::fs::create_dir_all(&escape).unwrap();
        std::os::unix::fs::symlink(&secret, escape.join("SKILL.md")).unwrap();

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "escape"})),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }

    #[test]
    fn route_and_load_attaches_router_and_winners() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "borrow checker", "max_skills": 5, "token_budget": 100_000}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert_eq!(report["max_skills"], 2);
        assert_eq!(report["truncated"], false);
        let skills = report["skills"].as_array().unwrap();
        assert_eq!(skills[0]["name"], "rust-super-skills");
        assert_eq!(skills[0]["role"], "router");
        assert!(skills.iter().any(|skill| skill["name"] == "rust-core"));
    }

    #[test]
    fn route_and_load_truncates_and_reports_a_small_budget() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "borrow checker", "token_budget": 5}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert_eq!(report["truncated"], true);
        assert!(report["estimated_tokens"].as_u64().unwrap() <= 5);
        let skills = report["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0]["truncated"], true);
    }

    #[test]
    fn resources_list_and_read_serve_the_catalog() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":20,"method":"resources/list"}"#),
        )
        .unwrap();
        let resources = response["result"]["resources"].as_array().unwrap();
        let uris: Vec<&str> = resources
            .iter()
            .filter_map(|resource| resource["uri"].as_str())
            .collect();
        assert_eq!(
            uris,
            vec![
                "skill://rust-super-skills/SKILL.md",
                "skill://rust-core/SKILL.md"
            ]
        );

        let response = handle_request(
            &fixture.project,
            &request(
                r#"{"jsonrpc":"2.0","id":21,"method":"resources/read","params":{"uri":"skill://rust-core/SKILL.md"}}"#,
            ),
        )
        .unwrap();
        let expected =
            std::fs::read_to_string(fixture.project.skills_dir().join("rust-core/SKILL.md"))
                .unwrap();
        assert_eq!(response["result"]["contents"][0]["text"], expected);
        assert_eq!(
            response["result"]["contents"][0]["mimeType"],
            "text/markdown"
        );
    }

    #[test]
    fn resources_outside_the_catalog_are_rejected() {
        let fixture = project_with_sources(Vec::new());
        for uri in [
            "skill://../etc/passwd/SKILL.md",
            "skill://rust-core/../rust-core/SKILL.md",
            "skill://missing/SKILL.md",
            "file:///etc/passwd",
            "skill://rust-core/other.md",
        ] {
            let response = handle_request(
                &fixture.project,
                &json!({"jsonrpc":"2.0","id":22,"method":"resources/read","params":{"uri":uri}}),
            )
            .unwrap();
            assert_eq!(response["error"]["code"], -32602, "uri {uri}: {response}");
        }
    }

    #[test]
    fn unknown_methods_and_bad_json_return_jsonrpc_errors() {
        let fixture = project_with_sources(Vec::new());
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":6,"method":"nope"}"#),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32601);

        let response = handle_line(&fixture.project, "{not json").unwrap();
        assert_eq!(response["error"]["code"], -32700);

        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"missing","arguments":{}}}"#),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);
    }

    #[test]
    fn notifications_get_no_response_and_serve_roundtrips_lines() {
        let fixture = project_with_sources(Vec::new());
        assert!(
            handle_request(
                &fixture.project,
                &request(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            )
            .is_none()
        );

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n"
        );
        let mut output = Vec::new();
        serve(&fixture.project, input.as_bytes(), &mut output).unwrap();
        let lines: Vec<&str> = std::str::from_utf8(&output).unwrap().lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"protocolVersion\""));
        assert!(lines[1].contains("\"result\":{}"));
    }
}
