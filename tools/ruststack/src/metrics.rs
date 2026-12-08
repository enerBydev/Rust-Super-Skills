//! Per-run metrics: the "measure" pillar. Each command appends one JSON line,
//! so the history can be aggregated without a database.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// One command execution, persisted as a JSONL line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunMetrics {
    pub command: String,
    pub started_at: String,
    pub duration_ms: u64,
    pub counters: BTreeMap<String, u64>,
    pub errors: u64,
}

/// Builder that times a command and accumulates counters.
#[derive(Debug)]
pub struct MetricsRecorder {
    command: String,
    started: Instant,
    started_at: String,
    counters: BTreeMap<String, u64>,
    errors: u64,
}

impl MetricsRecorder {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            started: Instant::now(),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            counters: BTreeMap::new(),
            errors: 0,
        }
    }

    /// Add `amount` to a named counter.
    pub fn incr(&mut self, key: &str, amount: u64) {
        *self.counters.entry(key.to_string()).or_insert(0) += amount;
    }

    /// Record one failed unit of work.
    pub fn error(&mut self) {
        self.errors += 1;
    }

    /// Close the run and produce an immutable snapshot.
    pub fn finish(self) -> RunMetrics {
        let duration_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        RunMetrics {
            command: self.command,
            started_at: self.started_at,
            duration_ms,
            counters: self.counters,
            errors: self.errors,
        }
    }
}

impl RunMetrics {
    /// Append the metrics line, creating parent directories as needed.
    pub fn write(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating metrics dir {}", parent.display()))?;
        }
        let mut line = serde_json::to_string(self).context("serializing metrics")?;
        line.push('\n');
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening metrics file {}", path.display()))?;
        file.write_all(line.as_bytes())
            .with_context(|| format!("appending metrics to {}", path.display()))
    }

    /// Read the most recent metrics line, if any.
    pub fn latest(path: &Path) -> Option<RunMetrics> {
        let content = fs::read_to_string(path).ok()?;
        content
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| serde_json::from_str(line).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_counts_and_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/metrics.jsonl");
        let mut recorder = MetricsRecorder::new("fetch");
        recorder.incr("sources", 2);
        recorder.incr("sources", 1);
        recorder.error();
        let metrics = recorder.finish();
        assert_eq!(metrics.counters.get("sources"), Some(&3));
        assert_eq!(metrics.errors, 1);
        metrics.write(&path).unwrap();
        metrics.write(&path).unwrap();

        let latest = RunMetrics::latest(&path).expect("latest metrics");
        assert_eq!(latest.command, "fetch");
        assert_eq!(latest.counters.get("sources"), Some(&3));
        let lines = fs::read_to_string(&path).unwrap().lines().count();
        assert_eq!(lines, 2);
    }
}
