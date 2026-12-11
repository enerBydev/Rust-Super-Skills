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
    /// Version of the persisted record schema. `0` means the line was written
    /// before the field existed and should be read as version 1.
    #[serde(default)]
    pub schema_version: u32,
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
            schema_version: crate::schema::VERSION,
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

/// Aggregated statistics for one command.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CommandStats {
    pub schema_version: u32,
    pub command: String,
    pub runs: usize,
    pub errors: u64,
    pub total_ms: u64,
    pub avg_ms: u64,
    pub p50_ms: u64,
    pub p95_ms: u64,
}

/// Read every metrics line, ignoring malformed entries.
pub fn read_all(path: &Path) -> Vec<RunMetrics> {
    fs::read_to_string(path)
        .map(|content| {
            content
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Aggregate metrics per command, sorted by command name.
pub fn aggregate(path: &Path) -> Vec<CommandStats> {
    let mut by_command: BTreeMap<String, Vec<RunMetrics>> = BTreeMap::new();
    for run in read_all(path) {
        by_command.entry(run.command.clone()).or_default().push(run);
    }
    by_command
        .into_iter()
        .map(|(command, runs)| {
            let mut durations: Vec<u64> = runs.iter().map(|run| run.duration_ms).collect();
            durations.sort_unstable();
            let total_ms: u64 = durations.iter().sum();
            CommandStats {
                schema_version: crate::schema::VERSION,
                command,
                runs: runs.len(),
                errors: runs.iter().map(|run| run.errors).sum(),
                total_ms,
                avg_ms: total_ms / runs.len() as u64,
                p50_ms: percentile(&durations, 50),
                p95_ms: percentile(&durations, 95),
            }
        })
        .collect()
}

/// Nearest-rank percentile over a sorted slice.
fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

/// Human-readable aggregate table.
pub fn render_aggregate(stats: &[CommandStats]) -> String {
    if stats.is_empty() {
        return "metrics: no runs recorded yet\n".to_string();
    }
    let mut out = format!(
        "{:<14} {:>5} {:>7} {:>10} {:>8} {:>8} {:>8}\n",
        "COMMAND", "RUNS", "ERRORS", "TOTAL_MS", "AVG_MS", "P50_MS", "P95_MS"
    );
    for stat in stats {
        out.push_str(&format!(
            "{:<14} {:>5} {:>7} {:>10} {:>8} {:>8} {:>8}\n",
            stat.command,
            stat.runs,
            stat.errors,
            stat.total_ms,
            stat.avg_ms,
            stat.p50_ms,
            stat.p95_ms
        ));
    }
    out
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
        assert_eq!(latest.schema_version, crate::schema::VERSION);
        assert_eq!(latest.command, "fetch");
        assert_eq!(latest.counters.get("sources"), Some(&3));
        let lines = fs::read_to_string(&path).unwrap().lines().count();
        assert_eq!(lines, 2);
    }

    #[test]
    fn legacy_metrics_lines_without_schema_version_still_parse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metrics.jsonl");
        fs::write(
            &path,
            "{\"command\":\"fetch\",\"started_at\":\"2026-01-01T00:00:00Z\",\"duration_ms\":1,\"counters\":{},\"errors\":0}\n",
        )
        .unwrap();
        let latest = RunMetrics::latest(&path).expect("legacy line");
        assert_eq!(latest.schema_version, 0);
        assert_eq!(latest.command, "fetch");
    }

    #[test]
    fn aggregate_computes_percentiles_per_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metrics.jsonl");
        for (command, duration, errors) in [
            ("fetch", 10u64, 0u64),
            ("fetch", 20, 1),
            ("fetch", 30, 0),
            ("validate", 5, 0),
        ] {
            RunMetrics {
                schema_version: crate::schema::VERSION,
                command: command.to_string(),
                started_at: "2026-01-01T00:00:00Z".to_string(),
                duration_ms: duration,
                counters: BTreeMap::new(),
                errors,
            }
            .write(&path)
            .unwrap();
        }
        let stats = aggregate(&path);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].schema_version, crate::schema::VERSION);
        let fetch = &stats[0];
        assert_eq!(fetch.command, "fetch");
        assert_eq!(fetch.runs, 3);
        assert_eq!(fetch.errors, 1);
        assert_eq!(fetch.total_ms, 60);
        assert_eq!(fetch.avg_ms, 20);
        assert_eq!(fetch.p50_ms, 20);
        assert_eq!(fetch.p95_ms, 30);
        assert_eq!(stats[1].command, "validate");
        assert!(render_aggregate(&stats).contains("P95_MS"));
    }
}
