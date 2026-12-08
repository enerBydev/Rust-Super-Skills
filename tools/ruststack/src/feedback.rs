//! Agent feedback channel: the learning loop's input. Entries are appended as
//! JSONL to `inbox/feedback.jsonl` for later curation into issues or docs.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::project::Project;

/// Accepted feedback categories.
pub const KINDS: &[&str] = &["gap", "outdated", "idea", "bug"];

#[derive(Debug, Serialize)]
pub struct FeedbackEntry {
    pub ts: String,
    pub kind: String,
    pub message: String,
}

/// Append one feedback entry and return the JSONL path.
pub fn record(project: &Project, kind: &str, message: &str) -> Result<PathBuf> {
    let kind = kind.trim().to_ascii_lowercase();
    if !KINDS.contains(&kind.as_str()) {
        bail!(
            "unknown feedback kind `{kind}` (allowed: {})",
            KINDS.join(", ")
        );
    }
    let message = message.trim();
    if message.is_empty() {
        bail!("feedback message must not be empty");
    }

    let path = project.path("inbox/feedback.jsonl");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let entry = FeedbackEntry {
        ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        kind,
        message: message.to_string(),
    };
    let mut line = serde_json::to_string(&entry)?;
    line.push('\n');
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.write_all(line.as_bytes())
        .with_context(|| format!("appending feedback to {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn records_valid_feedback_as_jsonl() {
        let fixture = project_with_sources(Vec::new());
        let path = record(&fixture.project, "outdated", "axum router docs stale").unwrap();
        record(&fixture.project, "gap", "missing sqlx migration guide").unwrap();
        let content = fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["kind"], "outdated");
        assert_eq!(first["message"], "axum router docs stale");
        assert!(first["ts"].as_str().unwrap().contains('T'));
    }

    #[test]
    fn rejects_unknown_kind_and_empty_message() {
        let fixture = project_with_sources(Vec::new());
        assert!(record(&fixture.project, "nope", "x").is_err());
        assert!(record(&fixture.project, "gap", "   ").is_err());
    }
}
