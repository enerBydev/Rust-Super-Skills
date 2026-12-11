//! Model Context Protocol server over stdio.
//!
//! Implements the JSON-RPC core an agent client needs: `initialize`,
//! `tools/list`, `tools/call` (search, route, status) and `ping`, with one
//! JSON message per line on stdin/stdout. Logs stay on stderr, so stdout is a
//! clean protocol stream. No network and no extra dependency: MCP's stdio
//! transport is newline-delimited JSON-RPC 2.0.

use std::io::{BufRead, Write};

use anyhow::Result;
use serde_json::{Value, json};

use crate::project::Project;
use crate::route;
use crate::search::{self, SearchOptions};
use crate::status;

/// Protocol revision this server implements by default.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Older revision accepted for clients that still request it.
const OLD_PROTOCOL_VERSION: &str = "2024-11-05";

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
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "ruststack", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Search, route and inspect the Rust-Super-Skills knowledge pack."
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
    let result = match name {
        "search" => tool_search(project, &args),
        "route" => tool_route(project, &args),
        "status" => {
            status::status(project).map(|report| serde_json::to_value(report).unwrap_or_default())
        }
        other => return Err((-32602, format!("unknown tool: {other}"))),
    };
    Ok(match result {
        Ok(value) => json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
            "isError": false
        }),
        Err(err) => json!({
            "content": [{ "type": "text", "text": format!("{err:#}") }],
            "isError": true
        }),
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

        let response = handle_request(
            &fixture.project,
            &request(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#),
        )
        .unwrap();
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
    }

    #[test]
    fn tools_list_exposes_search_route_and_status() {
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
        assert_eq!(names, vec!["search", "route", "status"]);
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
