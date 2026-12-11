//! Optional semantic retrieval.
//!
//! The pack ships **no** embedding model: pretending to rank by meaning with a
//! bag of words would be dishonest. Instead this module defines the integration
//! seam:
//!
//! - `.ruststack/embeddings.json` (override with `RUSTSTACK_EMBEDDINGS`) holds
//!   vectors produced by *any* external embedding pipeline, one entry per
//!   indexed line.
//! - `RUSTSTACK_EMBED_CMD` is a program (plus optional arguments) that receives
//!   the query as its last argument and prints a JSON array of numbers.
//!
//! When either piece is missing, `search --semantic` falls back to BM25 and
//! says why in the report note.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::project::Project;
use crate::search::{SearchHit, SearchOptions, SearchReport, estimate_tokens};

pub const EMBEDDINGS_ENV: &str = "RUSTSTACK_EMBEDDINGS";
pub const EMBED_CMD_ENV: &str = "RUSTSTACK_EMBED_CMD";
/// Default vector file, relative to the pack root.
pub const EMBEDDINGS_FILE: &str = ".ruststack/embeddings.json";

#[derive(Debug, Deserialize)]
pub struct EmbeddingsFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub model: String,
    pub entries: Vec<EmbeddingEntry>,
}

#[derive(Debug, Deserialize)]
pub struct EmbeddingEntry {
    /// Project-relative path (`references/<domain>/<source>/...`).
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    pub text: String,
    pub vector: Vec<f32>,
}

fn default_version() -> u32 {
    1
}

/// What `search --semantic` got: a ranked report or the reason to fall back.
pub enum Outcome {
    Report(SearchReport),
    Fallback(String),
}

/// Try semantic ranking; every missing piece degrades to a documented fallback.
pub fn run(project: &Project, options: &SearchOptions) -> Result<Outcome> {
    let path = std::env::var(EMBEDDINGS_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|_| project.path(EMBEDDINGS_FILE));
    if !path.is_file() {
        return Ok(Outcome::Fallback(format!(
            "no embeddings file at {}",
            path.display()
        )));
    }
    let text = fs::read_to_string(&path)
        .with_context(|| format!("reading embeddings from {}", path.display()))?;
    let embeddings: EmbeddingsFile = serde_json::from_str(&text)
        .with_context(|| format!("parsing embeddings from {}", path.display()))?;
    let query = match embed_query(&options.query) {
        Ok(vector) => vector,
        Err(reason) => return Ok(Outcome::Fallback(reason)),
    };
    if embeddings
        .entries
        .iter()
        .any(|entry| entry.vector.len() != query.len())
    {
        return Ok(Outcome::Fallback(format!(
            "query vector has dimension {}, embeddings disagree",
            query.len()
        )));
    }
    Ok(Outcome::Report(rank(&embeddings, &query, options)))
}

/// Embed the query with the configured external command.
fn embed_query(query: &str) -> std::result::Result<Vec<f32>, String> {
    let command =
        std::env::var(EMBED_CMD_ENV).map_err(|_| format!("{EMBED_CMD_ENV} is not set"))?;
    let mut parts = command.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| format!("{EMBED_CMD_ENV} is empty"))?;
    let output = Command::new(program)
        .args(parts)
        .arg(query)
        .output()
        .map_err(|err| format!("{EMBED_CMD_ENV} could not run: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "{EMBED_CMD_ENV} exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("{EMBED_CMD_ENV} must print a JSON array of numbers: {err}"))
}

/// Cosine-similarity ranking with the same dedupe/limit/token budget as text
/// search. Public for tests and for embedding pipelines that want to reuse it.
pub fn rank(embeddings: &EmbeddingsFile, query: &[f32], options: &SearchOptions) -> SearchReport {
    let mut candidates: Vec<(f64, &EmbeddingEntry)> = embeddings
        .entries
        .iter()
        .filter(|entry| filters_match(&entry.path, options))
        .filter(|entry| entry.vector.len() == query.len())
        .map(|entry| (cosine(query, &entry.vector), entry))
        .filter(|(score, _)| *score > 0.0)
        .collect();
    candidates.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.path.cmp(&b.1.path))
            .then_with(|| a.1.line.cmp(&b.1.line))
    });

    let mut per_file: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut ranked = Vec::new();
    for (score, entry) in candidates {
        let seen = per_file.entry(entry.path.as_str()).or_default();
        if options.max_per_file > 0 && *seen >= options.max_per_file {
            continue;
        }
        *seen += 1;
        ranked.push((score, entry));
    }

    let limit = if options.limit == 0 {
        usize::MAX
    } else {
        options.limit
    };
    let total_matches = ranked.len();
    let mut truncated = total_matches > limit;
    let mut hits = Vec::new();
    let mut used = 0usize;
    for (score, entry) in ranked.into_iter().take(limit) {
        let text: String = entry
            .text
            .chars()
            .take(crate::search::MAX_EXCERPT_CHARS)
            .collect();
        let cost = estimate_tokens(&entry.path) + estimate_tokens(&text);
        if options.token_budget > 0 && !hits.is_empty() && used + cost > options.token_budget {
            truncated = true;
            break;
        }
        used += cost;
        hits.push(SearchHit {
            path: entry.path.clone(),
            line: entry.line,
            text,
            score,
            context: Vec::new(),
        });
    }

    SearchReport {
        query: options.query.clone(),
        mode: "semantic",
        note: if embeddings.model.is_empty() {
            None
        } else {
            Some(format!("model: {}", embeddings.model))
        },
        hits,
        total_matches,
        files_scanned: 0,
        estimated_tokens: used,
        truncated,
    }
}

/// The same domain/source filters as text search, applied to a snapshot path.
fn filters_match(path: &str, options: &SearchOptions) -> bool {
    let relative = path.strip_prefix("references/").unwrap_or(path);
    if let Some(domain) = &options.domain
        && !relative.starts_with(&format!("{domain}/"))
    {
        return false;
    }
    if let Some(source) = &options.source
        && relative.split('/').nth(1) != Some(source.as_str())
    {
        return false;
    }
    true
}

/// Cosine similarity; zero when either vector is empty or zero-length.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (x, y) in a.iter().zip(b) {
        dot += f64::from(*x) * f64::from(*y);
        norm_a += f64::from(*x) * f64::from(*x);
        norm_b += f64::from(*y) * f64::from(*y);
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a.sqrt() * norm_b.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn embeddings() -> EmbeddingsFile {
        EmbeddingsFile {
            version: 1,
            model: "test".to_string(),
            entries: vec![
                EmbeddingEntry {
                    path: "references/core/demo/ownership.md".to_string(),
                    line: 3,
                    text: "ownership prevents data races".to_string(),
                    vector: vec![1.0, 0.0],
                },
                EmbeddingEntry {
                    path: "references/core/demo/threads.md".to_string(),
                    line: 7,
                    text: "spawn a thread".to_string(),
                    vector: vec![0.0, 1.0],
                },
            ],
        }
    }

    #[test]
    fn cosine_scores_direction_not_magnitude() {
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine(&[], &[]), 0.0);
    }

    #[test]
    fn rank_orders_by_similarity_and_honours_limit() {
        let options = SearchOptions {
            query: "memory safety".to_string(),
            limit: 1,
            ..SearchOptions::default()
        };
        let report = rank(&embeddings(), &[0.9, 0.1], &options);
        assert_eq!(report.mode, "semantic");
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.ends_with("ownership.md"));
        assert!(report.truncated);
    }

    #[test]
    fn rank_applies_domain_and_source_filters() {
        let options = SearchOptions {
            query: "threads".to_string(),
            source: Some("demo".to_string()),
            ..SearchOptions::default()
        };
        let report = rank(&embeddings(), &[0.1, 0.9], &options);
        assert_eq!(report.hits.len(), 2);

        let options = SearchOptions {
            query: "threads".to_string(),
            domain: Some("web".to_string()),
            ..SearchOptions::default()
        };
        assert!(rank(&embeddings(), &[0.1, 0.9], &options).hits.is_empty());
    }

    #[test]
    fn run_without_embeddings_file_falls_back() {
        let fixture = project_with_sources(Vec::new());
        let options = SearchOptions {
            query: "anything".to_string(),
            semantic: true,
            ..SearchOptions::default()
        };
        match run(&fixture.project, &options).unwrap() {
            Outcome::Fallback(reason) => assert!(reason.contains("no embeddings file")),
            Outcome::Report(_) => panic!("expected a fallback"),
        }
    }
}
