//! Knowledge ingestion: the "living pipeline" core.
//!
//! Each source is fetched into a staging directory, hashed, and atomically
//! swapped into `references/<domain>/<id>/`. A lockfile records provenance so
//! `status` can measure freshness and `eval` can trust the snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use globset::{Glob, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::config::{FetchSpec, Source};
use crate::metrics::MetricsRecorder;
use crate::project::Project;

/// HTTP boundary. Injectable so ingestion is fully testable without network.
pub trait HttpTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

/// Real transport with an identifying user agent (crates.io requires one),
/// a per-request timeout and bounded retries with exponential backoff.
pub struct UreqTransport {
    pub attempts: u32,
    pub timeout: std::time::Duration,
    pub backoff: std::time::Duration,
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self {
            attempts: 3,
            timeout: std::time::Duration::from_secs(30),
            backoff: std::time::Duration::from_millis(300),
        }
    }
}

impl HttpTransport for UreqTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        retry(|| self.attempt(url), self.attempts, self.backoff)
    }
}

impl UreqTransport {
    fn attempt(&self, url: &str) -> Result<Vec<u8>> {
        let response = ureq::get(url)
            .set(
                "User-Agent",
                "ruststack/0.1 (+https://github.com/enerBydev/Rust-Super-Skills)",
            )
            .timeout(self.timeout)
            .call()
            .with_context(|| format!("GET {url}"))?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .read_to_end(&mut bytes)
            .with_context(|| format!("reading response body from {url}"))?;
        Ok(bytes)
    }
}

/// Retry an operation with exponential backoff, returning the last error.
pub fn retry<T>(
    mut operation: impl FnMut() -> Result<T>,
    attempts: u32,
    backoff: std::time::Duration,
) -> Result<T> {
    let attempts = attempts.max(1);
    let mut last_error = None;
    for attempt in 1..=attempts {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) => {
                tracing::warn!(attempt, attempts, error = %error, "attempt failed");
                last_error = Some(error);
                if attempt < attempts && !backoff.is_zero() {
                    std::thread::sleep(backoff * 2u32.pow(attempt - 1));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("retry: no attempt executed")))
}

/// Options for one `fetch` invocation.
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub sources: Vec<String>,
    pub dry_run: bool,
    pub offline: bool,
    pub allow_partial: bool,
    pub report: Option<std::path::PathBuf>,
    pub prune: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchStatus {
    Fetched,
    Unchanged,
    Skipped,
    Failed,
}

#[derive(Debug, Serialize)]
pub struct SourceOutcome {
    pub id: String,
    pub domain: String,
    pub mode: String,
    pub status: FetchStatus,
    pub files: u64,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_files: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crate_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct FetchReport {
    pub outcomes: Vec<SourceOutcome>,
    /// Source ids whose references tree and lock entry were removed (or, under
    /// `--dry-run`, would be removed) by `--prune`.
    pub pruned: Vec<String>,
    pub files: u64,
    pub bytes: u64,
}

impl FetchReport {
    pub fn failures(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.status == FetchStatus::Failed)
            .count()
    }

    pub fn fetched(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.status == FetchStatus::Fetched)
            .count()
    }

    pub fn unchanged(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.status == FetchStatus::Unchanged)
            .count()
    }
}

/// One source's normalized artifacts and provenance.
struct FetchedSource {
    files: u64,
    bytes: u64,
    hash: String,
    crate_version: Option<String>,
    message: Option<String>,
}

/// Provenance for one source, persisted in `.ruststack/lock.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockEntry {
    pub fetched_at: String,
    pub hash: String,
    pub files: u64,
    pub bytes: u64,
    #[serde(default)]
    pub crate_version: Option<String>,
}

/// Entire lockfile. Committed so freshness is auditable in git history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockFile {
    pub version: u32,
    #[serde(default)]
    pub sources: BTreeMap<String, LockEntry>,
}

impl Default for LockFile {
    fn default() -> Self {
        Self {
            version: 1,
            sources: BTreeMap::new(),
        }
    }
}

impl LockFile {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        fs::write(path, text).with_context(|| format!("writing {}", path.display()))
    }
}

/// Fetch every selected source, updating the lockfile and metrics.
pub fn run(
    project: &Project,
    options: &FetchOptions,
    transport: &dyn HttpTransport,
    metrics: &mut MetricsRecorder,
) -> Result<FetchReport> {
    for id in &options.sources {
        if project.sources.source(id).is_none() {
            bail!("unknown source id `{id}`");
        }
    }

    let mut lock = LockFile::load(&project.lock_path())?;
    let mut report = FetchReport::default();
    let selected: Vec<&Source> = project
        .sources
        .sources
        .iter()
        .filter(|source| options.sources.is_empty() || options.sources.contains(&source.id))
        .collect();
    metrics.incr("sources_selected", selected.len() as u64);

    for source in selected {
        let base = SourceOutcome {
            id: source.id.clone(),
            domain: source.domain.clone(),
            mode: source.fetch.mode().to_string(),
            status: FetchStatus::Skipped,
            files: 0,
            bytes: 0,
            crate_version: None,
            previous_files: None,
            previous_bytes: None,
            message: None,
        };
        if !source.enabled {
            report.outcomes.push(SourceOutcome {
                message: Some("disabled in sources.toml".to_string()),
                ..base
            });
            continue;
        }
        if options.dry_run {
            report.outcomes.push(SourceOutcome {
                message: Some(format!(
                    "dry-run: would fetch `{}` into references/{}/{}",
                    source.fetch.mode(),
                    source.domain,
                    source.id
                )),
                ..base
            });
            continue;
        }

        tracing::info!(source = %source.id, mode = %source.fetch.mode(), "fetching source");
        let started = std::time::Instant::now();
        let fetched = match &source.fetch {
            FetchSpec::RawGit {
                repo,
                include,
                branch,
            } => fetch_raw_git(
                project,
                source,
                repo,
                include,
                branch.as_deref(),
                options.offline,
            ),
            FetchSpec::Http {
                url,
                dest,
                version_from,
            } => resolve_http_url(
                project,
                &lock,
                url,
                version_from.as_deref(),
                transport,
                options.offline,
            )
            .and_then(|url| fetch_http(project, source, &url, dest, transport, options.offline)),
            FetchSpec::CratesApi { krate } => {
                fetch_crates_api(project, source, krate, transport, options.offline)
            }
        };

        match fetched {
            Ok(data) => {
                let previous = lock.sources.get(&source.id).cloned();
                let unchanged = previous
                    .as_ref()
                    .map(|entry| entry.hash == data.hash)
                    .unwrap_or(false);
                let (status, message) = if unchanged {
                    (
                        FetchStatus::Unchanged,
                        Some("content unchanged".to_string()),
                    )
                } else {
                    lock.sources.insert(
                        source.id.clone(),
                        LockEntry {
                            fetched_at: now_iso(),
                            hash: data.hash.clone(),
                            files: data.files,
                            bytes: data.bytes,
                            crate_version: data.crate_version.clone(),
                        },
                    );
                    (FetchStatus::Fetched, data.message)
                };
                report.files += data.files;
                report.bytes += data.bytes;
                metrics.incr("files_fetched", data.files);
                metrics.incr("bytes_fetched", data.bytes);
                report.outcomes.push(SourceOutcome {
                    status,
                    files: data.files,
                    bytes: data.bytes,
                    previous_files: previous.as_ref().map(|entry| entry.files),
                    previous_bytes: previous.as_ref().map(|entry| entry.bytes),
                    crate_version: data.crate_version,
                    message,
                    ..base
                });
                tracing::debug!(
                    source = %source.id,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "source ready"
                );
            }
            Err(err) => {
                metrics.error();
                tracing::warn!(source = %source.id, error = %err, "source failed");
                report.outcomes.push(SourceOutcome {
                    status: FetchStatus::Failed,
                    message: Some(format!("{err:#}")),
                    ..base
                });
            }
        }
    }

    if options.prune {
        report.pruned = prune_sources(project, &mut lock, options.dry_run)?;
    }

    if !options.dry_run {
        lock.save(&project.lock_path())?;
        if let Some(path) = &options.report
            && (report.fetched() > 0 || report.failures() > 0 || !report.pruned.is_empty())
        {
            append_report(path, &report)?;
        }
    }
    metrics.incr("sources_fetched", report.fetched() as u64);
    metrics.incr("sources_failed", report.failures() as u64);
    metrics.incr("sources_unchanged", report.unchanged() as u64);
    metrics.incr("sources_pruned", report.pruned.len() as u64);
    Ok(report)
}

/// Remove `references/<domain>/<id>` trees and lockfile entries for sources
/// that are no longer declared in `sources.toml` or are disabled. With
/// `dry_run` nothing is deleted; the returned ids are what would be pruned.
fn prune_sources(project: &Project, lock: &mut LockFile, dry_run: bool) -> Result<Vec<String>> {
    let active: BTreeSet<(&str, &str)> = project
        .sources
        .sources
        .iter()
        .filter(|source| source.enabled)
        .map(|source| (source.domain.as_str(), source.id.as_str()))
        .collect();
    let active_ids: BTreeSet<&str> = active.iter().map(|(_, id)| *id).collect();
    let mut pruned = BTreeSet::new();

    let references = project.references_dir();
    if references.is_dir() {
        for domain in fs::read_dir(&references)
            .with_context(|| format!("reading {}", references.display()))?
        {
            let domain = domain?;
            if !domain.file_type()?.is_dir() {
                continue;
            }
            let domain_name = domain.file_name().to_string_lossy().into_owned();
            for entry in fs::read_dir(domain.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                // A leftover staging tree belongs to the same source id.
                let id = name.strip_suffix(".staging").unwrap_or(&name);
                if active.contains(&(domain_name.as_str(), id)) {
                    continue;
                }
                if !dry_run {
                    fs::remove_dir_all(entry.path())
                        .with_context(|| format!("removing {}", entry.path().display()))?;
                }
                pruned.insert(id.to_string());
            }
        }
    }

    let stale_ids: Vec<String> = lock
        .sources
        .keys()
        .filter(|id| !active_ids.contains(id.as_str()))
        .cloned()
        .collect();
    for id in stale_ids {
        lock.sources.remove(&id);
        pruned.insert(id);
    }

    Ok(pruned.into_iter().collect())
}

/// Human-readable report for the CLI.
pub fn render_human(report: &FetchReport) -> String {
    let mut out = format!(
        "fetch: {} fetched, {} unchanged, {} failed ({} files, {})\n",
        report.fetched(),
        report.unchanged(),
        report.failures(),
        report.files,
        crate::index::human_bytes(report.bytes)
    );
    for outcome in &report.outcomes {
        let state = match outcome.status {
            FetchStatus::Fetched => "fetched",
            FetchStatus::Unchanged => "unchanged",
            FetchStatus::Skipped => "skipped",
            FetchStatus::Failed => "FAILED",
        };
        out.push_str(&format!(
            "  [{state}] {} ({}): {} files, {}",
            outcome.id,
            outcome.domain,
            outcome.files,
            crate::index::human_bytes(outcome.bytes)
        ));
        if let Some(version) = &outcome.crate_version {
            out.push_str(&format!(", version {version}"));
        }
        if let (Some(previous_files), Some(previous_bytes)) =
            (outcome.previous_files, outcome.previous_bytes)
        {
            out.push_str(&format!(
                " (was {previous_files} files, {})",
                crate::index::human_bytes(previous_bytes)
            ));
        }
        if let Some(message) = &outcome.message {
            out.push_str(&format!(" - {message}"));
        }
        out.push('\n');
    }
    if !report.pruned.is_empty() {
        out.push_str(&format!("  prune: {}\n", report.pruned.join(", ")));
    }
    out
}

/// Append a Markdown entry to a sync log (used by CI with `SYNC_LOG.md`).
pub fn append_report(path: &Path, report: &FetchReport) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = format!(
        "\n## {}\n\n- {} fetched, {} unchanged, {} failed ({} files, {})\n",
        now_iso(),
        report.fetched(),
        report.unchanged(),
        report.failures(),
        report.files,
        crate::index::human_bytes(report.bytes)
    );
    for outcome in &report.outcomes {
        let state = match outcome.status {
            FetchStatus::Fetched => "fetched",
            FetchStatus::Unchanged => "unchanged",
            FetchStatus::Skipped => "skipped",
            FetchStatus::Failed => "failed",
        };
        text.push_str(&format!(
            "- [{state}] `{}` ({})",
            outcome.id, outcome.domain
        ));
        if let Some(version) = &outcome.crate_version {
            text.push_str(&format!(" version {version}"));
        }
        if let (Some(previous_files), Some(previous_bytes)) =
            (outcome.previous_files, outcome.previous_bytes)
        {
            text.push_str(&format!(
                " (was {previous_files} files, {})",
                crate::index::human_bytes(previous_bytes)
            ));
        }
        if let Some(message) = &outcome.message {
            text.push_str(&format!(" - {message}"));
        }
        text.push('\n');
    }
    if !report.pruned.is_empty() {
        text.push_str(&format!("- pruned: {}\n", report.pruned.join(", ")));
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening sync log {}", path.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("appending sync log {}", path.display()))
}

/// Effective per-file byte cap: the source override, else the pack setting.
fn effective_max_file_bytes(source: &Source, project: &Project) -> u64 {
    source
        .max_file_bytes
        .unwrap_or(project.sources.settings.max_file_bytes)
}

/// Warn when a kept file is close to the cap (strictly above 90% of it).
fn warn_if_near_max_file_bytes(source: &Source, path: &str, bytes: u64, limit: u64) {
    if u128::from(bytes) * 10 > u128::from(limit) * 9 {
        tracing::warn!(
            source = %source.id,
            path,
            bytes,
            limit,
            "file is above 90% of max_file_bytes"
        );
    }
}

fn fetch_raw_git(
    project: &Project,
    source: &Source,
    repo: &str,
    include: &[String],
    branch: Option<&str>,
    offline: bool,
) -> Result<FetchedSource> {
    let cache = project
        .path(&project.sources.settings.cache_dir)
        .join("git")
        .join(&source.id);
    if !cache.exists() {
        if offline {
            bail!("offline mode: no cached clone at {}", cache.display());
        }
        if let Some(parent) = cache.parent() {
            fs::create_dir_all(parent)?;
        }
        // `--filter=blob:none --sparse` downloads commits and trees but skips
        // blobs until the sparse patterns below ask for them. Servers without
        // filter support warn and clone everything, which still works.
        let mut args = vec![
            "clone".to_string(),
            "--depth".to_string(),
            "1".to_string(),
            "--filter=blob:none".to_string(),
            "--sparse".to_string(),
        ];
        if let Some(branch) = branch {
            args.push("--branch".to_string());
            args.push(branch.to_string());
        }
        args.push(repo.to_string());
        args.push(cache.to_string_lossy().into_owned());
        if let Err(err) = run_git(&args) {
            fs::remove_dir_all(&cache).ok();
            return Err(err);
        }
        set_sparse_checkout(&cache, include)?;
    } else if !offline {
        let cache_arg = cache.to_string_lossy().into_owned();
        run_git(&[
            "-C".to_string(),
            cache_arg.clone(),
            "fetch".to_string(),
            "--depth".to_string(),
            "1".to_string(),
            "origin".to_string(),
        ])?;
        run_git(&[
            "-C".to_string(),
            cache_arg.clone(),
            "reset".to_string(),
            "--hard".to_string(),
            "FETCH_HEAD".to_string(),
        ])?;
        set_sparse_checkout(&cache, include)?;
    }

    let globs = include_globs(include)?;

    let mut matches: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(&cache)
        .into_iter()
        .filter_entry(|entry| entry.file_name() != ".git")
    {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&cache)?
            .to_string_lossy()
            .replace('\\', "/");
        if globs.is_match(&relative) {
            matches.push(entry.path().to_path_buf());
        }
    }
    matches.sort();
    if matches.is_empty() {
        bail!("no files matched include globs for source `{}`", source.id);
    }

    let dest_root = project
        .references_dir()
        .join(&source.domain)
        .join(&source.id);
    let staging = staging_dir(&dest_root, &source.id);
    reset_dir(&staging)?;

    let mut oversized = 0u64;
    let limit = effective_max_file_bytes(source, project);
    for file in matches {
        let relative = file.strip_prefix(&cache)?.to_path_buf();
        let metadata = fs::metadata(&file)?;
        if metadata.len() > limit {
            oversized += 1;
            tracing::warn!(path = %relative.display(), bytes = metadata.len(), limit, "skipping oversized file");
            continue;
        }
        warn_if_near_max_file_bytes(source, &relative.to_string_lossy(), metadata.len(), limit);
        let data = fs::read(&file)?;
        let destination = staging.join(&relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&destination, &data)?;
    }

    let (files, bytes, hash) = hash_tree(&staging)?;
    if files == 0 {
        fs::remove_dir_all(&staging).ok();
        bail!("all matched files exceeded max_file_bytes");
    }
    replace_dir(&staging, &dest_root)?;

    Ok(FetchedSource {
        files,
        bytes,
        hash,
        crate_version: None,
        message: (oversized > 0).then(|| format!("{oversized} oversized file(s) skipped")),
    })
}

/// Materialize only the paths matching `include` in the cached clone.
/// `--no-cone` keeps the globs as-is instead of reinterpreting them as
/// directories, so a pattern like `src/*.md` stays a file pattern.
fn set_sparse_checkout(cache: &Path, include: &[String]) -> Result<()> {
    if include.is_empty() {
        return Ok(());
    }
    let globs = include_globs(include)?;
    let cache_arg = cache.to_string_lossy().into_owned();
    let output = Command::new("git")
        .args(["-C", &cache_arg, "ls-tree", "-r", "--name-only", "HEAD"])
        .output()
        .context("failed to list the git tree for sparse checkout")?;
    if !output.status.success() {
        bail!(
            "git ls-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    // Use the exact matching paths instead of the globs: `--no-cone` follows
    // gitignore rules where `*` does not cross `/`, while globset lets it
    // match separators. Exact paths are precise, keep nested matches, and are
    // recomputed on every update (so changing `include` is safe).
    let paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|path| globs.is_match(path))
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut args = vec![
        "-C".to_string(),
        cache_arg,
        "sparse-checkout".to_string(),
        "set".to_string(),
        "--no-cone".to_string(),
    ];
    args.extend(paths);
    run_git(&args)
}

fn include_globs(include: &[String]) -> Result<globset::GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in include {
        builder
            .add(Glob::new(pattern).with_context(|| format!("invalid include glob `{pattern}`"))?);
    }
    Ok(builder.build()?)
}

fn fetch_http(
    project: &Project,
    source: &Source,
    url: &str,
    dest_file: &str,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<FetchedSource> {
    let dest_root = project
        .references_dir()
        .join(&source.domain)
        .join(&source.id);
    let destination = dest_root.join(dest_file);
    let bytes = if offline {
        fs::read(&destination)
            .with_context(|| format!("offline mode: no cached file at {}", destination.display()))?
    } else {
        transport.get(url)?
    };
    let limit = effective_max_file_bytes(source, project);
    if bytes.len() as u64 > limit {
        bail!(
            "{} is {} bytes, above max_file_bytes ({})",
            url,
            bytes.len(),
            limit
        );
    }
    warn_if_near_max_file_bytes(source, url, bytes.len() as u64, limit);
    if !offline {
        write_atomic(&dest_root, &source.id, dest_file, &bytes)?;
    }
    Ok(FetchedSource {
        files: 1,
        bytes: bytes.len() as u64,
        hash: sha256(&bytes),
        crate_version: None,
        message: None,
    })
}

/// Expand `{version}` and `{line}` in an HTTP source URL from the crate
/// version behind `version_from`. URLs without placeholders pass through.
fn resolve_http_url(
    project: &Project,
    lock: &LockFile,
    url: &str,
    version_from: Option<&str>,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<String> {
    match version_from {
        Some(krate) if url.contains("{version}") || url.contains("{line}") => {
            let version = resolve_crate_version(project, lock, krate, transport, offline)?;
            Ok(url
                .replace("{version}", &version)
                .replace("{line}", &crate::versions::version_line(&version)))
        }
        _ => Ok(url.to_string()),
    }
}

/// Resolve the crate version behind an HTTP source's `version_from`.
///
/// Prefers the `crate_version` recorded in the lockfile for a matching
/// `crates-api` source, so a normal fetch never re-asks crates.io. Without a
/// locked version it queries crates.io (`max_stable_version`, falling back to
/// `max_version`). Offline mode never touches the network.
fn resolve_crate_version(
    project: &Project,
    lock: &LockFile,
    krate: &str,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<String> {
    let locked = project
        .sources
        .sources
        .iter()
        .filter(|source| {
            matches!(&source.fetch, FetchSpec::CratesApi { krate: k } if k.as_str() == krate)
        })
        .filter_map(|source| {
            lock.sources
                .get(&source.id)
                .and_then(|entry| entry.crate_version.clone())
        })
        .next();
    if let Some(version) = locked {
        return Ok(version);
    }
    if offline {
        bail!("offline mode: no locked version for crate `{krate}` (needed by version_from)");
    }
    let payload = transport
        .get(&format!("https://crates.io/api/v1/crates/{krate}"))
        .with_context(|| format!("resolving version for crate `{krate}` from crates.io"))?;
    let value: serde_json::Value = serde_json::from_slice(&payload)
        .with_context(|| format!("parsing crates.io JSON for `{krate}`"))?;
    crates_api_version(&value, krate)
}

fn fetch_crates_api(
    project: &Project,
    source: &Source,
    krate: &str,
    transport: &dyn HttpTransport,
    offline: bool,
) -> Result<FetchedSource> {
    let dest_root = project
        .references_dir()
        .join(&source.domain)
        .join(&source.id);
    let destination = dest_root.join("crate.json");
    let payload = if offline {
        fs::read(&destination)
            .with_context(|| format!("offline mode: no cached file at {}", destination.display()))?
    } else {
        transport.get(&format!("https://crates.io/api/v1/crates/{krate}"))?
    };
    let limit = effective_max_file_bytes(source, project);
    if payload.len() as u64 > limit {
        bail!(
            "crates.io response for `{krate}` is {} bytes, above max_file_bytes ({limit})",
            payload.len()
        );
    }
    let value: serde_json::Value = serde_json::from_slice(&payload)
        .with_context(|| format!("parsing crates.io JSON for `{krate}`"))?;
    warn_if_near_max_file_bytes(source, krate, payload.len() as u64, limit);
    // Offline: hash the bytes actually cached, so the recorded hash matches
    // what `verify` will read. Online: persist the canonical form.
    let (bytes, version) = if offline {
        let version = crates_api_version(&value, krate)?;
        (payload, version)
    } else {
        normalize_crates_api(&value, krate)?
    };
    if !offline {
        write_atomic(&dest_root, &source.id, "crate.json", &bytes)?;
    }
    Ok(FetchedSource {
        files: 1,
        bytes: bytes.len() as u64,
        hash: sha256(&bytes),
        crate_version: Some(version),
        message: None,
    })
}

/// Reduce a crates.io crate payload to the fields the pipeline cares about.
///
/// The raw response carries volatile fields (`downloads`, `crates_cnt`,
/// `updated_at`, the version id list...) that change even when no version
/// does; hashing it produced spurious sync PRs. `serde_json::Map` is a
/// `BTreeMap` by default, so keys come out sorted and the bytes are
/// deterministic. Returns the canonical bytes (pretty JSON plus a trailing
/// newline) and the effective crate version (`max_stable_version`, falling
/// back to `max_version`).
fn normalize_crates_api(value: &serde_json::Value, krate: &str) -> Result<(Vec<u8>, String)> {
    let krate_json = value
        .get("crate")
        .with_context(|| format!("crates.io response for `{krate}` has no `crate` object"))?;
    let id = krate_json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(krate);
    let max_stable_version = krate_json
        .get("max_stable_version")
        .and_then(serde_json::Value::as_str);
    let max_version = krate_json
        .get("max_version")
        .and_then(serde_json::Value::as_str);
    let version = crates_api_version(value, krate)?;
    let canonical = serde_json::json!({
        "crate": {
            "id": id,
            "max_stable_version": max_stable_version,
            "max_version": max_version,
        }
    });
    let mut bytes = serde_json::to_vec_pretty(&canonical)?;
    bytes.push(b'\n');
    Ok((bytes, version))
}

/// Effective crate version: `max_stable_version`, falling back to
/// `max_version`.
fn crates_api_version(value: &serde_json::Value, krate: &str) -> Result<String> {
    let krate_json = value
        .get("crate")
        .with_context(|| format!("crates.io response for `{krate}` has no `crate` object"))?;
    krate_json
        .get("max_stable_version")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            krate_json
                .get("max_version")
                .and_then(serde_json::Value::as_str)
        })
        .map(str::to_string)
        .with_context(|| {
            format!("crates.io response for `{krate}` has no max_stable_version or max_version")
        })
}

fn write_atomic(dest_root: &Path, id: &str, relative: &str, bytes: &[u8]) -> Result<()> {
    let staging = staging_dir(dest_root, id);
    reset_dir(&staging)?;
    let destination = staging.join(relative);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&destination, bytes)?;
    replace_dir(&staging, dest_root)
}

fn staging_dir(dest_root: &Path, id: &str) -> PathBuf {
    dest_root.with_file_name(format!("{id}.staging"))
}

fn reset_dir(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    fs::create_dir_all(path)?;
    Ok(())
}

fn replace_dir(staging: &Path, destination: &Path) -> Result<()> {
    if destination.exists() {
        fs::remove_dir_all(destination)?;
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(staging, destination)?;
    Ok(())
}

fn run_git(args: &[String]) -> Result<()> {
    let output = Command::new("git")
        .args(args)
        .output()
        .context("failed to run git (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Hash a directory tree: sorted relative paths + NUL + content. Returns
/// `(files, bytes, sha256)`. Shared by ingestion (after staging) and `verify`.
pub(crate) fn hash_tree(root: &Path) -> Result<(u64, u64, String)> {
    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    files.sort();
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    for file in &files {
        let relative = file.strip_prefix(root)?;
        let data = fs::read(file)?;
        hasher.update(relative.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update([0u8]);
        hasher.update(&data);
        bytes += data.len() as u64;
    }
    Ok((files.len() as u64, bytes, hex(&hasher.finalize())))
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FetchSpec, Source};
    use crate::test_support::{http_source, project_with_sources};

    struct FakeTransport {
        body: Vec<u8>,
    }

    impl HttpTransport for FakeTransport {
        fn get(&self, _url: &str) -> Result<Vec<u8>> {
            Ok(self.body.clone())
        }
    }

    fn source_with(fetch: FetchSpec, domain: &str) -> Source {
        Source {
            id: "demo".to_string(),
            name: "Demo".to_string(),
            kind: "docs".to_string(),
            domain: domain.to_string(),
            url: "https://example.com".to_string(),
            license: "MIT".to_string(),
            priority: 1,
            tags: Vec::new(),
            enabled: true,
            max_file_bytes: None,
            fetch,
        }
    }

    fn metrics() -> MetricsRecorder {
        MetricsRecorder::new("fetch")
    }

    fn lock_with(ids: &[&str]) -> LockFile {
        LockFile {
            version: 1,
            sources: ids
                .iter()
                .map(|id| {
                    (
                        id.to_string(),
                        LockEntry {
                            fetched_at: "2026-01-01T00:00:00Z".to_string(),
                            hash: "h".to_string(),
                            files: 1,
                            bytes: 1,
                            crate_version: None,
                        },
                    )
                })
                .collect(),
        }
    }

    fn write_reference(project: &Project, domain: &str, id: &str, file: &str) {
        let dir = project.references_dir().join(domain).join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), "content").unwrap();
    }

    /// Portable `file://` URL for a local repository (works on Windows too).
    fn file_url(path: &Path) -> String {
        let text = path.to_string_lossy().replace('\\', "/");
        if text.starts_with('/') {
            format!("file://{text}")
        } else {
            format!("file:///{text}")
        }
    }

    #[test]
    fn http_source_is_stored_hashed_and_locked() {
        let source = http_source("demo");
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport {
            body: b"# Hello\n".to_vec(),
        };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();
        assert_eq!(report.failures(), 0);
        assert_eq!(report.fetched(), 1);
        let stored =
            fs::read_to_string(fixture.project.references_dir().join("core/demo/x.md")).unwrap();
        assert_eq!(stored, "# Hello\n");
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        let entry = lock.sources.get("demo").unwrap();
        assert_eq!(entry.hash, sha256(b"# Hello\n"));
        assert_eq!(entry.files, 1);
    }

    /// Transport that records every requested URL, so tests can assert which
    /// endpoints were (not) hit.
    struct RecordingTransport {
        body: Vec<u8>,
        requested: std::cell::RefCell<Vec<String>>,
    }

    impl RecordingTransport {
        fn new(body: &[u8]) -> Self {
            Self {
                body: body.to_vec(),
                requested: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn requested(&self) -> Vec<String> {
            self.requested.borrow().clone()
        }
    }

    impl HttpTransport for RecordingTransport {
        fn get(&self, url: &str) -> Result<Vec<u8>> {
            self.requested.borrow_mut().push(url.to_string());
            Ok(self.body.clone())
        }
    }

    fn versioned_http_source(url: &str, krate: &str) -> Source {
        source_with(
            FetchSpec::Http {
                url: url.to_string(),
                dest: "llms.txt".to_string(),
                version_from: Some(krate.to_string()),
            },
            "ui",
        )
    }

    fn lock_with_crate_version(id: &str, version: &str) -> LockFile {
        LockFile {
            version: 1,
            sources: [(
                id.to_string(),
                LockEntry {
                    fetched_at: "2026-01-01T00:00:00Z".to_string(),
                    hash: "h".to_string(),
                    files: 1,
                    bytes: 1,
                    crate_version: Some(version.to_string()),
                },
            )]
            .into_iter()
            .collect(),
        }
    }

    #[test]
    fn http_version_from_uses_locked_crate_version() {
        let docs = versioned_http_source("https://dioxuslabs.com/learn/{line}/llms.txt", "dioxus");
        let mut krate = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        krate.id = "dioxus-crate".to_string();
        let fixture = project_with_sources(vec![docs, krate]);
        lock_with_crate_version("dioxus-crate", "0.7.10")
            .save(&fixture.project.lock_path())
            .unwrap();

        let transport = RecordingTransport::new(b"# Dioxus\n");
        let options = FetchOptions {
            sources: vec!["demo".to_string()],
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();

        assert_eq!(report.failures(), 0, "{report:?}");
        assert_eq!(
            transport.requested(),
            vec!["https://dioxuslabs.com/learn/0.7/llms.txt".to_string()]
        );
    }

    #[test]
    fn http_version_from_queries_crates_io_once_without_lock() {
        let docs = versioned_http_source(
            "https://dioxuslabs.com/learn/{line}/llms-{version}.txt",
            "dioxus",
        );
        let mut krate = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        krate.id = "dioxus-crate".to_string();
        let fixture = project_with_sources(vec![docs, krate]);

        let transport = RecordingTransport::new(
            br#"{"crate":{"max_stable_version":"0.7.10","max_version":"0.8.0"}}"#,
        );
        let options = FetchOptions {
            sources: vec!["demo".to_string()],
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();

        assert_eq!(report.failures(), 0, "{report:?}");
        assert_eq!(
            transport.requested(),
            vec![
                "https://crates.io/api/v1/crates/dioxus".to_string(),
                "https://dioxuslabs.com/learn/0.7/llms-0.7.10.txt".to_string(),
            ]
        );
    }

    #[test]
    fn http_version_from_unknown_crate_fails_naming_it() {
        let docs = versioned_http_source(
            "https://dioxuslabs.com/learn/{line}/llms.txt",
            "not-a-crate",
        );
        let fixture = project_with_sources(vec![docs]);
        let transport = RecordingTransport::new(br#"{"crate":{"id":"not-a-crate"}}"#);
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();

        assert_eq!(report.failures(), 1, "{report:?}");
        let message = report.outcomes[0].message.as_deref().unwrap();
        assert!(message.contains("not-a-crate"), "{message}");
        assert_eq!(
            transport.requested(),
            vec!["https://crates.io/api/v1/crates/not-a-crate".to_string()]
        );
        assert!(
            !fixture
                .project
                .references_dir()
                .join("ui/demo/llms.txt")
                .exists()
        );
    }

    #[test]
    fn unchanged_content_keeps_original_timestamp() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        let transport = FakeTransport {
            body: b"same".to_vec(),
        };
        let mut first = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut first,
        )
        .unwrap();
        let lock_before = LockFile::load(&fixture.project.lock_path()).unwrap();
        let fetched_at = lock_before.sources.get("demo").unwrap().fetched_at.clone();

        let mut second = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut second,
        )
        .unwrap();
        assert_eq!(report.unchanged(), 1);
        let lock_after = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert_eq!(
            lock_after.sources.get("demo").unwrap().fetched_at,
            fetched_at
        );
    }

    #[test]
    fn crates_api_extracts_version() {
        let source = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport {
            body: br#"{"crate":{"max_version":"0.9.0","max_stable_version":"0.8.2"}}"#.to_vec(),
        };
        let mut metrics = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert_eq!(
            lock.sources.get("demo").unwrap().crate_version.as_deref(),
            Some("0.8.2")
        );
    }

    #[test]
    fn crates_api_ignores_volatile_fields_when_hashing() {
        let source = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        let fixture = project_with_sources(vec![source]);
        let first = FakeTransport {
            body: br#"{"crate":{"id":"dioxus","max_stable_version":"0.7.10","max_version":"0.8.0","downloads":123,"crates_cnt":45,"updated_at":"2026-01-01T00:00:00Z"}}"#.to_vec(),
        };
        let mut first_metrics = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &first,
            &mut first_metrics,
        )
        .unwrap();

        let second = FakeTransport {
            body: br#"{"crate":{"id":"dioxus","max_stable_version":"0.7.10","max_version":"0.8.0","downloads":999,"crates_cnt":46,"updated_at":"2026-02-02T00:00:00Z"}}"#.to_vec(),
        };
        let mut second_metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &second,
            &mut second_metrics,
        )
        .unwrap();

        assert_eq!(report.unchanged(), 1, "{report:?}");
        let stored = fs::read_to_string(
            fixture
                .project
                .references_dir()
                .join("meta/demo/crate.json"),
        )
        .unwrap();
        assert!(!stored.contains("downloads"), "{stored}");
        assert!(!stored.contains("crates_cnt"), "{stored}");
    }

    #[test]
    fn crates_api_lock_hash_is_sha256_of_normalized_json() {
        let source = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport {
            body: br#"{"crate":{"id":"dioxus","max_stable_version":"0.8.2","max_version":"0.9.0","downloads":7}}"#
                .to_vec(),
        };
        let mut metrics = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();

        let expected = "{\n  \"crate\": {\n    \"id\": \"dioxus\",\n    \"max_stable_version\": \"0.8.2\",\n    \"max_version\": \"0.9.0\"\n  }\n}\n";
        let stored = fs::read(
            fixture
                .project
                .references_dir()
                .join("meta/demo/crate.json"),
        )
        .unwrap();
        assert_eq!(String::from_utf8(stored.clone()).unwrap(), expected);
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        let entry = lock.sources.get("demo").unwrap();
        assert_eq!(entry.hash, sha256(expected.as_bytes()));
        assert_eq!(entry.hash, sha256(&stored));
        assert_eq!(entry.bytes, stored.len() as u64);
        assert_eq!(entry.crate_version.as_deref(), Some("0.8.2"));
    }

    #[test]
    fn crates_api_without_versions_fails_naming_the_crate() {
        let source = source_with(
            FetchSpec::CratesApi {
                krate: "broken-crate".to_string(),
            },
            "meta",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport {
            body: br#"{"crate":{"id":"broken-crate","downloads":1}}"#.to_vec(),
        };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();

        assert_eq!(report.failures(), 1);
        let message = report.outcomes[0].message.as_deref().unwrap();
        assert!(message.contains("broken-crate"), "{message}");
        assert!(message.contains("max_stable_version"), "{message}");
        assert!(
            !fixture
                .project
                .references_dir()
                .join("meta/demo/crate.json")
                .exists()
        );
    }

    #[test]
    fn offline_crates_api_hashes_the_cached_bytes() {
        let source = source_with(
            FetchSpec::CratesApi {
                krate: "dioxus".to_string(),
            },
            "meta",
        );
        let fixture = project_with_sources(vec![source]);
        let destination = fixture.project.references_dir().join("meta/demo");
        fs::create_dir_all(&destination).unwrap();
        let raw = br#"{"crate":{"id":"dioxus","max_stable_version":"0.7.10","max_version":"0.8.0","downloads":1}}"#
            .to_vec();
        fs::write(destination.join("crate.json"), &raw).unwrap();

        let transport = FakeTransport { body: Vec::new() };
        let options = FetchOptions {
            offline: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();
        assert_eq!(report.failures(), 0, "{report:?}");

        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        let entry = lock.sources.get("demo").unwrap();
        assert_eq!(entry.hash, sha256(&raw));
        assert_eq!(entry.crate_version.as_deref(), Some("0.7.10"));

        // The recorded hash must agree with what verify reads from disk.
        let verification = crate::verify::run(&fixture.project, None).unwrap();
        assert!(verification.ok(), "{:?}", verification.issues);
    }

    #[test]
    fn offline_without_cache_reports_failure() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        let transport = FakeTransport { body: Vec::new() };
        let options = FetchOptions {
            offline: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();
        assert_eq!(report.failures(), 1);
        let message = report.outcomes[0].message.as_deref().unwrap();
        assert!(message.contains("offline mode"), "{message}");
    }

    #[test]
    fn dry_run_writes_nothing() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let options = FetchOptions {
            dry_run: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();
        assert_eq!(report.outcomes[0].status, FetchStatus::Skipped);
        assert!(!fixture.project.lock_path().exists());
        assert!(!fixture.project.references_dir().exists());
    }

    #[test]
    fn report_option_appends_a_markdown_entry() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let log = fixture.project.path("SYNC_LOG.md");
        let options = FetchOptions {
            report: Some(log.clone()),
            ..FetchOptions::default()
        };
        let mut first = metrics();
        run(&fixture.project, &options, &transport, &mut first).unwrap();
        let content = fs::read_to_string(&log).unwrap();
        assert!(content.contains("## "), "{content}");
        assert!(content.contains("`demo` (core)"), "{content}");
        assert!(content.contains("1 fetched"), "{content}");

        // A second run is unchanged: the log must not grow with noise.
        let mut second = metrics();
        run(&fixture.project, &options, &transport, &mut second).unwrap();
        let content_after = fs::read_to_string(&log).unwrap();
        assert_eq!(content, content_after);
    }

    #[test]
    fn retry_recovers_from_transient_failures() {
        let mut calls = 0;
        let value = retry(
            || {
                calls += 1;
                if calls < 3 {
                    anyhow::bail!("transient");
                }
                Ok(42)
            },
            3,
            std::time::Duration::ZERO,
        )
        .unwrap();
        assert_eq!(value, 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn retry_exhausts_attempts_and_returns_last_error() {
        let mut calls = 0;
        let error = retry::<()>(
            || {
                calls += 1;
                anyhow::bail!("still down");
            },
            2,
            std::time::Duration::ZERO,
        )
        .unwrap_err();
        assert!(error.to_string().contains("still down"));
        assert_eq!(calls, 2);
    }

    #[test]
    fn raw_git_copies_only_matching_files() {
        let repo = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join("src")).unwrap();
        fs::write(repo.path().join("src/a.md"), "# A").unwrap();
        fs::write(repo.path().join("src/b.txt"), "B").unwrap();
        for args in [
            vec!["init"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ],
        ] {
            let output = Command::new("git")
                .current_dir(repo.path())
                .args(&args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let source = source_with(
            FetchSpec::RawGit {
                repo: file_url(repo.path()),
                include: vec!["src/*.md".to_string()],
                branch: None,
            },
            "core",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport { body: Vec::new() };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();
        assert_eq!(report.failures(), 0, "{report:?}");
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/demo/src/a.md")
                .is_file()
        );
        assert!(
            !fixture
                .project
                .references_dir()
                .join("core/demo/src/b.txt")
                .exists()
        );
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn commit_files(repo: &Path, files: &[(&str, &str)], message: &str) {
        for (path, contents) in files {
            let path = repo.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        git(repo, &["add", "."]);
        git(
            repo,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                message,
            ],
        );
    }

    #[test]
    fn raw_git_sparse_checkout_leaves_excluded_files_unmaterialized() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init"]);
        commit_files(
            repo.path(),
            &[
                ("src/a.md", "# A"),
                ("src/b.txt", "B"),
                ("src/sub/deep.md", "# Deep"),
                ("src/sub/deep.txt", "nope"),
                ("notes/c.md", "# C"),
            ],
            "init",
        );
        let source = source_with(
            FetchSpec::RawGit {
                repo: file_url(repo.path()),
                include: vec!["src/*.md".to_string()],
                branch: None,
            },
            "core",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport { body: Vec::new() };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();
        assert_eq!(report.failures(), 0, "{report:?}");

        let cache = fixture
            .project
            .path(&fixture.project.sources.settings.cache_dir)
            .join("git/demo");
        assert!(cache.join(".git/info/sparse-checkout").is_file());
        assert!(cache.join("src/a.md").is_file());
        // Excluded paths must not be materialized in the checkout at all,
        // not merely skipped when copying to references/.
        assert!(!cache.join("src/b.txt").exists());
        assert!(!cache.join("notes").exists());
        // globset lets `*` cross `/`, so a nested match must be materialized;
        // exact sparse paths make gitignore semantics irrelevant.
        assert!(cache.join("src/sub/deep.md").is_file());
        assert!(!cache.join("src/sub/deep.txt").exists());

        let stored = fixture.project.references_dir().join("core/demo");
        assert!(stored.join("src/a.md").is_file());
        assert!(!stored.join("src/b.txt").exists());
        assert!(stored.join("src/sub/deep.md").is_file());
    }

    #[test]
    fn raw_git_update_reapplies_sparse_checkout() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init"]);
        commit_files(
            repo.path(),
            &[("src/a.md", "# A"), ("src/b.txt", "B")],
            "init",
        );
        let source = source_with(
            FetchSpec::RawGit {
                repo: file_url(repo.path()),
                include: vec!["src/*.md".to_string()],
                branch: None,
            },
            "core",
        );
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport { body: Vec::new() };
        let mut first = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut first,
        )
        .unwrap();

        commit_files(
            repo.path(),
            &[("src/new.md", "# New"), ("src/new.txt", "N")],
            "more",
        );
        let mut second = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut second,
        )
        .unwrap();
        assert_eq!(report.failures(), 0, "{report:?}");

        let cache = fixture
            .project
            .path(&fixture.project.sources.settings.cache_dir)
            .join("git/demo");
        assert!(cache.join("src/new.md").is_file());
        assert!(!cache.join("src/new.txt").exists());
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/demo/src/new.md")
                .is_file()
        );
    }

    #[test]
    fn per_source_max_file_bytes_override_rejects_large_file() {
        let mut source = http_source("demo");
        source.max_file_bytes = Some(4);
        let fixture = project_with_sources(vec![source]);
        let transport = FakeTransport {
            body: b"12345".to_vec(),
        };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();
        assert_eq!(report.failures(), 1);
        let message = report.outcomes[0].message.as_deref().unwrap();
        assert!(message.contains("max_file_bytes"), "{message}");
        assert!(
            !fixture
                .project
                .references_dir()
                .join("core/demo/x.md")
                .exists()
        );
    }

    #[test]
    fn raw_git_honours_per_source_max_file_bytes_override() {
        let mut source = source_with(
            FetchSpec::RawGit {
                repo: "https://example.com/repo.git".to_string(),
                include: vec!["*.md".to_string()],
                branch: None,
            },
            "core",
        );
        source.max_file_bytes = Some(4);
        let fixture = project_with_sources(vec![source]);
        // Seed the clone cache so offline mode reads it without git.
        let cache = fixture
            .project
            .path(&fixture.project.sources.settings.cache_dir)
            .join("git/demo");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("small.md"), "ok").unwrap();
        fs::write(cache.join("big.md"), "too big").unwrap();
        let transport = FakeTransport { body: Vec::new() };
        let options = FetchOptions {
            offline: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();
        assert_eq!(report.failures(), 0, "{report:?}");
        let stored = fixture.project.references_dir().join("core/demo");
        assert!(stored.join("small.md").is_file());
        assert!(!stored.join("big.md").exists());
        assert!(
            report.outcomes[0]
                .message
                .as_deref()
                .unwrap()
                .contains("oversized")
        );
    }
    #[test]
    fn prune_removes_undeclared_sources_from_references_and_lock() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        write_reference(&fixture.project, "core", "gone", "old.md");
        write_reference(&fixture.project, "web", "ghost", "old.md");
        lock_with(&["demo", "gone"])
            .save(&fixture.project.lock_path())
            .unwrap();

        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let options = FetchOptions {
            prune: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();

        assert_eq!(report.pruned, vec!["ghost".to_string(), "gone".to_string()]);
        assert!(!fixture.project.references_dir().join("core/gone").exists());
        assert!(!fixture.project.references_dir().join("web/ghost").exists());
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert!(lock.sources.contains_key("demo"));
        assert!(!lock.sources.contains_key("gone"));
    }

    #[test]
    fn prune_removes_disabled_sources() {
        let mut source = http_source("demo");
        source.enabled = false;
        let fixture = project_with_sources(vec![source]);
        write_reference(&fixture.project, "core", "demo", "x.md");
        lock_with(&["demo"])
            .save(&fixture.project.lock_path())
            .unwrap();

        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let options = FetchOptions {
            prune: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();

        assert_eq!(report.pruned, vec!["demo".to_string()]);
        assert!(!fixture.project.references_dir().join("core/demo").exists());
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert!(lock.sources.is_empty());
    }

    #[test]
    fn prune_keeps_declared_enabled_sources() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let mut first = metrics();
        run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut first,
        )
        .unwrap();
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/demo/x.md")
                .is_file()
        );

        let options = FetchOptions {
            prune: true,
            ..FetchOptions::default()
        };
        let mut second = metrics();
        let report = run(&fixture.project, &options, &transport, &mut second).unwrap();

        assert!(report.pruned.is_empty(), "{:?}", report.pruned);
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/demo/x.md")
                .is_file()
        );
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert!(lock.sources.contains_key("demo"));
    }

    #[test]
    fn prune_dry_run_reports_without_deleting() {
        let fixture = project_with_sources(Vec::new());
        write_reference(&fixture.project, "core", "gone", "old.md");
        lock_with(&["gone"])
            .save(&fixture.project.lock_path())
            .unwrap();
        let lock_before = fs::read_to_string(fixture.project.lock_path()).unwrap();

        let transport = FakeTransport { body: Vec::new() };
        let options = FetchOptions {
            prune: true,
            dry_run: true,
            ..FetchOptions::default()
        };
        let mut metrics = metrics();
        let report = run(&fixture.project, &options, &transport, &mut metrics).unwrap();

        assert_eq!(report.pruned, vec!["gone".to_string()]);
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/gone/old.md")
                .is_file()
        );
        assert_eq!(
            fs::read_to_string(fixture.project.lock_path()).unwrap(),
            lock_before
        );
    }

    #[test]
    fn without_prune_stale_references_and_lock_entries_are_kept() {
        let fixture = project_with_sources(vec![http_source("demo")]);
        write_reference(&fixture.project, "core", "gone", "old.md");
        lock_with(&["demo", "gone"])
            .save(&fixture.project.lock_path())
            .unwrap();

        let transport = FakeTransport {
            body: b"x".to_vec(),
        };
        let mut metrics = metrics();
        let report = run(
            &fixture.project,
            &FetchOptions::default(),
            &transport,
            &mut metrics,
        )
        .unwrap();

        assert!(report.pruned.is_empty());
        assert!(
            fixture
                .project
                .references_dir()
                .join("core/gone/old.md")
                .is_file()
        );
        let lock = LockFile::load(&fixture.project.lock_path()).unwrap();
        assert!(lock.sources.contains_key("gone"));
    }
}
