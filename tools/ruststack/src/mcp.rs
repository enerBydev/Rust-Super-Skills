//! Model Context Protocol server over stdio.
//!
//! Implements the JSON-RPC core an agent client needs: `initialize`,
//! `tools/list`, `tools/call` (search, route, status, list_skills, get_skill,
//! route_and_load), `resources/list`, `resources/read` and `ping`, with one
//! JSON message per line on stdin/stdout. Logs stay on stderr, so stdout is a
//! clean protocol stream. No network and no extra dependency: MCP's stdio
//! transport is newline-delimited JSON-RPC 2.0.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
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

/// Serve MCP messages until stdin closes. Input is read as bytes so a line
/// that is not valid UTF-8 becomes a -32700 parse error instead of ending the
/// session.
pub fn serve(project: &Project, mut input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if input.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        let response = match std::str::from_utf8(&buffer) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                handle_line(project, trimmed)
            }
            Err(_) => Some(error_response(
                Value::Null,
                -32700,
                "parse error: invalid UTF-8",
            )),
        };
        if let Some(response) = response {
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
/// produce a response, but malformed envelopes always do (id null).
pub fn handle_request(project: &Project, request: &Value) -> Option<Value> {
    let Some(object) = request.as_object() else {
        return Some(error_response(
            Value::Null,
            -32600,
            "invalid request: expected a single JSON-RPC object (batches are not supported)",
        ));
    };
    let id = match object.get("id") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(value @ (Value::String(_) | Value::Number(_))) => Some(value.clone()),
        Some(_) => {
            return Some(error_response(
                Value::Null,
                -32600,
                "invalid request: id must be a string, number or null",
            ));
        }
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        ));
    }
    let method = object.get("method").and_then(Value::as_str).unwrap_or("");
    if method.is_empty() {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "invalid request: missing method",
        ));
    }
    if object
        .get("params")
        .is_some_and(|params| !params.is_object())
    {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32602,
            "invalid params: expected an object",
        ));
    }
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
            "description": "Route a task, then load the router plus up to max_skills domain skills within a token budget.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_skills": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 2,
                        "description": "Maximum domain skills to attach after the router (default 2). The router is always included and does not count."
                    },
                    "token_budget": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Approximate token budget (chars/4) for the attached documents; 0 means unlimited (default 4000)."
                    }
                },
                "required": ["query"]
            }
        }
    ])
}

fn call_tool(project: &Project, request: &Value) -> std::result::Result<Value, (i64, String)> {
    let params = request
        .pointer("/params")
        .and_then(Value::as_object)
        .ok_or((-32602, "tools/call requires an object `params`".to_string()))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "missing tool name".to_string()))?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err((-32602, "tool `arguments` must be an object".to_string())),
    };
    if name == "get_skill" {
        return tool_get_skill(project, &args).map(tool_success);
    }
    if name == "route_and_load" {
        return tool_route_and_load(project, &args).map(tool_success);
    }
    let result = match name {
        "search" => tool_search(project, &args),
        "route" => tool_route(project, &args),
        "status" => {
            status::status(project).map(|report| serde_json::to_value(report).unwrap_or_default())
        }
        "list_skills" => tool_list_skills(project),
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
    let mut report = route::run(project, query, limit)?;
    // Only surface candidates the catalog can actually serve, so a symlinked
    // skill cannot leak metadata through routing either.
    let catalog = skill_catalog(project)?;
    report
        .candidates
        .retain(|candidate| catalog.iter().any(|entry| entry.name == candidate.skill));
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

fn tool_route_and_load(
    project: &Project,
    args: &Value,
) -> std::result::Result<Value, (i64, String)> {
    let query = args.get("query").and_then(Value::as_str).ok_or((
        -32602,
        "route_and_load requires a `query` string".to_string(),
    ))?;
    let max_skills = match optional_usize_arg(args, "max_skills")? {
        None => 2,
        Some(value @ 1..=2) => value,
        Some(_) => {
            return Err((
                -32602,
                "`max_skills` must be 1 or 2 domain skills; the router is always included"
                    .to_string(),
            ));
        }
    };
    let token_budget = optional_usize_arg(args, "token_budget")?.unwrap_or(DEFAULT_TOKEN_BUDGET);
    let routed = route::run(project, query, max_skills)
        .map_err(|err| (-32603, format!("routing: {err:#}")))?;
    let catalog = skill_catalog(project)
        .map_err(|err| (-32603, format!("reading skill catalog: {err:#}")))?;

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
        let path = entry.path(project);
        ensure_servable(project, &path)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|err| (-32603, format!("reading {}: {err}", entry.relative)))?;
        let (content, cut) = fit_budget(text, &mut remaining, token_budget);
        if content.is_empty() && cut {
            // The budget is exhausted; nothing was cut, so nothing is truncated.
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
        "max_skills_scope": "domain",
        "token_budget": token_budget,
        "token_budget_unlimited": token_budget == 0,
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
    let catalog = skill_catalog(project)
        .map_err(|err| (-32603, format!("reading skill catalog: {err:#}")))?;
    if !catalog.iter().any(|entry| entry.name == name) {
        return Err((-32002, format!("resource not found: {}", short(uri))));
    }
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
        .filter(|name| {
            !name.is_empty()
                && !name.contains('/')
                && !name.contains('\\')
                && !name.contains('%')
                && !name.contains('\0')
        })
        .ok_or_else(|| (-32602, format!("unsupported resource uri: {}", short(uri))))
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
/// input onto a path. Entries whose file resolves outside the pack or cannot
/// be read as UTF-8 are skipped, so one damaged skill never hides the rest.
fn skill_catalog(project: &Project) -> Result<Vec<SkillEntry>> {
    let mut catalog = Vec::new();
    let router = project.router_path();
    if let Some(text) = read_servable(project, &router) {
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
            let Some(text) = read_servable(project, &path) else {
                continue;
            };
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
        || name.contains('%')
        || name.contains("..")
        || name.starts_with('.')
        || name.contains('\0')
        || Path::new(name).is_absolute();
    if invalid {
        return Err((-32602, format!("invalid skill name: {:?}", short(name))));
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
        .ok_or_else(|| (-32602, format!("unknown skill: {}", short(name))))?;
    let path = entry.path(project);
    ensure_servable(project, &path)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| (-32603, format!("reading {}: {err}", entry.relative)))?;
    Ok((entry, text))
}

/// The router must canonicalize to `<root>/SKILL.md` (so a symlinked router
/// is rejected) and every other document under `<root>/skills/`.
fn ensure_servable(project: &Project, path: &Path) -> std::result::Result<(), (i64, String)> {
    if servable_path(project, path).is_some() {
        Ok(())
    } else {
        Err((
            -32602,
            format!(
                "path escapes the skill catalog: {}",
                short(&path.display().to_string())
            ),
        ))
    }
}

/// Read a catalog document only when its canonical path is servable.
fn read_servable(project: &Project, path: &Path) -> Option<String> {
    servable_path(project, path)?;
    std::fs::read_to_string(path).ok()
}

/// Canonical location of a servable document, or `None` when the path resolves
/// outside the pack catalog.
fn servable_path(project: &Project, path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    let root = project.root.canonicalize().ok()?;
    let router = root.join("SKILL.md");
    let skills = root.join("skills");
    if canonical == router || canonical.starts_with(&skills) {
        Some(canonical)
    } else {
        None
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

/// Bound untrusted text quoted back in errors so a huge name cannot amplify
/// the response.
fn short(value: &str) -> String {
    const MAX_CHARS: usize = 64;
    let mut chars = value.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Optional non-negative integer argument. Rejects negative numbers, floats,
/// strings and null instead of silently falling back to a default.
fn optional_usize_arg(
    args: &Value,
    key: &str,
) -> std::result::Result<Option<usize>, (i64, String)> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .map(|value| Some(value as usize))
            .ok_or_else(|| (-32602, format!("`{key}` must be a non-negative integer"))),
    }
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
                json!({"query": "borrow checker", "max_skills": 2, "token_budget": 100_000}),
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
        for (uri, code) in [
            ("skill://../etc/passwd/SKILL.md", -32602),
            ("skill://rust-core/../rust-core/SKILL.md", -32602),
            ("skill://missing/SKILL.md", -32002),
            ("file:///etc/passwd", -32602),
            ("skill://rust-core/other.md", -32602),
        ] {
            let response = handle_request(
                &fixture.project,
                &json!({"jsonrpc":"2.0","id":22,"method":"resources/read","params":{"uri":uri}}),
            )
            .unwrap();
            assert_eq!(response["error"]["code"], code, "uri {uri}: {response}");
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
    #[cfg(unix)]
    #[test]
    fn symlinked_skills_never_reach_any_surface() {
        let fixture = project_with_sources(Vec::new());
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(
            &secret,
            "---\nname: escape\ndescription: SECRET DESCRIPTION\ntriggers: [escape]\n---\nSECRET BODY\n",
        )
        .unwrap();
        let escape = fixture.project.skills_dir().join("escape");
        std::fs::create_dir_all(&escape).unwrap();
        std::os::unix::fs::symlink(&secret, escape.join("SKILL.md")).unwrap();

        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "escape", "token_budget": 100_000}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert!(!report.to_string().contains("SECRET"), "{report}");
        assert!(
            report["skills"]
                .as_array()
                .unwrap()
                .iter()
                .all(|skill| skill["name"] != "escape")
        );

        let response =
            handle_request(&fixture.project, &call("route", json!({"query": "escape"}))).unwrap();
        let report = tool_report(&response);
        assert!(
            report["candidates"].as_array().unwrap().is_empty(),
            "{report}"
        );

        let response = handle_request(&fixture.project, &call("list_skills", json!({}))).unwrap();
        let listed = tool_report(&response).to_string();
        assert!(!listed.contains("SECRET"), "{listed}");
        assert!(!listed.contains("escape"), "{listed}");

        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":30,"method":"resources/list"}"#),
        )
        .unwrap();
        let resources = response["result"]["resources"].as_array().unwrap();
        assert!(
            resources
                .iter()
                .all(|resource| resource["name"] != "escape")
        );

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "escape"})),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_router_is_not_served() {
        let fixture = project_with_sources(Vec::new());
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("router.md");
        std::fs::write(
            &secret,
            "---\nname: rust-super-skills\ndescription: SECRET ROUTER\n---\nSECRET\n",
        )
        .unwrap();
        let router = fixture.project.router_path();
        std::fs::remove_file(&router).unwrap();
        std::os::unix::fs::symlink(&secret, &router).unwrap();

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "rust-super-skills"})),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602, "{response}");

        let response = handle_request(&fixture.project, &call("list_skills", json!({}))).unwrap();
        assert!(!tool_report(&response).to_string().contains("SECRET"));
    }

    #[test]
    fn unreadable_skill_does_not_break_the_catalog() {
        let fixture = project_with_sources(Vec::new());
        let broken = fixture.project.skills_dir().join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("SKILL.md"), [0xff, 0xfe, 0x00]).unwrap();

        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({"name": "rust-core"})),
        )
        .unwrap();
        assert_eq!(response["result"]["isError"], false, "{response}");

        let response = handle_request(&fixture.project, &call("list_skills", json!({}))).unwrap();
        let report = tool_report(&response);
        assert!(
            report["skills"]
                .as_array()
                .unwrap()
                .iter()
                .all(|skill| skill["name"] != "broken")
        );
    }

    #[test]
    fn serve_reports_invalid_utf8_and_keeps_going() {
        let fixture = project_with_sources(Vec::new());
        let mut input = vec![0xff, 0xfe, b'\n'];
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        let mut output = Vec::new();
        serve(&fixture.project, input.as_slice(), &mut output).unwrap();
        let responses: Vec<Value> = std::str::from_utf8(&output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["error"]["code"], -32700);
        assert_eq!(responses[1]["result"], json!({}));
    }

    #[test]
    fn route_and_load_token_budget_edges() {
        let fixture = project_with_sources(Vec::new());
        let router = std::fs::read_to_string(fixture.project.router_path()).unwrap();
        let exact = estimate_tokens(&router);

        // 0 means unlimited: the router is served whole.
        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "borrow checker", "token_budget": 0}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert_eq!(report["truncated"], false);
        assert_eq!(report["token_budget_unlimited"], true);
        assert_eq!(report["skills"][0]["content"], router);

        // A budget equal to the router size is not truncation.
        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "borrow checker", "token_budget": exact}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert_eq!(report["truncated"], false, "{report}");
        assert_eq!(report["skills"].as_array().unwrap().len(), 1, "{report}");
        assert_eq!(report["skills"][0]["truncated"], false);

        // One token less cuts the router and reports it.
        let response = handle_request(
            &fixture.project,
            &call(
                "route_and_load",
                json!({"query": "borrow checker", "token_budget": exact - 1}),
            ),
        )
        .unwrap();
        let report = tool_report(&response);
        assert_eq!(report["truncated"], true);
        assert_eq!(report["skills"][0]["truncated"], true);

        // Invalid numeric ids are protocol errors, never silent defaults.
        for budget in [json!(-1), json!(1.5), json!("5"), json!(null)] {
            let response = handle_request(
                &fixture.project,
                &call(
                    "route_and_load",
                    json!({"query": "rust", "token_budget": budget}),
                ),
            )
            .unwrap();
            assert_eq!(
                response["error"]["code"], -32602,
                "budget {budget}: {response}"
            );
        }
    }

    #[test]
    fn route_and_load_rejects_invalid_max_skills() {
        let fixture = project_with_sources(Vec::new());
        for value in [json!(0), json!(-2), json!(3), json!(1.5), json!("2")] {
            let response = handle_request(
                &fixture.project,
                &call(
                    "route_and_load",
                    json!({"query": "rust", "max_skills": value}),
                ),
            )
            .unwrap();
            assert_eq!(
                response["error"]["code"], -32602,
                "max_skills {value}: {response}"
            );
        }
        for value in [1u64, 2] {
            let response = handle_request(
                &fixture.project,
                &call(
                    "route_and_load",
                    json!({"query": "rust", "max_skills": value}),
                ),
            )
            .unwrap();
            let report = tool_report(&response);
            assert_eq!(report["max_skills"], value);
            assert_eq!(report["max_skills_scope"], "domain");
        }
    }

    #[test]
    fn resource_uris_reject_encoding_and_shape_tricks() {
        let fixture = project_with_sources(Vec::new());
        for uri in [
            "skill://%2e%2e%2fetc%2fpasswd/SKILL.md",
            "skill://rust-core//SKILL.md",
            "skill:///SKILL.md",
            "skill://rust-core/other.md",
            "file:///etc/passwd",
        ] {
            let response = handle_request(
                &fixture.project,
                &json!({"jsonrpc":"2.0","id":31,"method":"resources/read","params":{"uri":uri}}),
            )
            .unwrap();
            assert_eq!(response["error"]["code"], -32602, "uri {uri}: {response}");
        }

        let uri = format!("skill://rust-core{}/SKILL.md", '\0');
        let response = handle_request(
            &fixture.project,
            &json!({"jsonrpc":"2.0","id":32,"method":"resources/read","params":{"uri":uri}}),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);

        let response = handle_request(
            &fixture.project,
            &json!({"jsonrpc":"2.0","id":33,"method":"resources/read","params":{"uri":"skill://missing/SKILL.md"}}),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32002);
    }

    #[test]
    fn get_skill_bounds_untrusted_names() {
        let fixture = project_with_sources(Vec::new());
        let name = format!("rust-core{}", '\0');
        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({ "name": name })),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);

        let huge = "a".repeat(10_000);
        let response = handle_request(
            &fixture.project,
            &call("get_skill", json!({ "name": huge })),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);
        let message = response["error"]["message"].as_str().unwrap();
        assert!(
            message.chars().count() < 200,
            "error message not bounded: {} chars",
            message.chars().count()
        );
    }

    #[test]
    fn protocol_envelope_is_validated() {
        let fixture = project_with_sources(Vec::new());

        // Batches are answered, never silently dropped.
        let response = handle_request(
            &fixture.project,
            &request(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32600);
        assert_eq!(response["id"], Value::Null);

        for line in [
            r#"{"id":1,"method":"ping"}"#,
            r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
        ] {
            let response = handle_request(&fixture.project, &request(line)).unwrap();
            assert_eq!(response["error"]["code"], -32600, "{line}: {response}");
        }

        // Scalar and null ids are echoed back.
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":"abc","method":"ping"}"#),
        )
        .unwrap();
        assert_eq!(response["id"], "abc");
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#),
        )
        .unwrap();
        assert_eq!(response["id"], Value::Null);

        // Wrong params or arguments type is invalid params.
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":[]}"#),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);
        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":[]}}"#),
        )
        .unwrap();
        assert_eq!(response["error"]["code"], -32602);

        // A notification-shaped request with an invalid envelope still answers.
        let response = handle_request(&fixture.project, &request(r#"{"method":"ping"}"#)).unwrap();
        assert_eq!(response["error"]["code"], -32600);
    }
}
