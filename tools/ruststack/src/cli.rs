use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Global CLI definition. Every command is rooted in a knowledge pack
/// discovered from `--root` or the current directory.
#[derive(Debug, Parser)]
#[command(
    name = "ruststack",
    version,
    about = "Knowledge pipeline for Rust-Super-Skills",
    long_about = "Fetch, validate, index, install and audit the Rust fullstack knowledge pack."
)]
pub struct Cli {
    /// Project root (defaults to the nearest ancestor containing SKILL.md).
    #[arg(long, global = true)]
    pub root: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Validate sources, skills, router, adapters and evals.
    Validate,

    /// Fetch canonical knowledge into references/.
    Fetch {
        /// Only fetch these source ids (repeatable).
        #[arg(long)]
        source: Vec<String>,
        /// Show what would be fetched without touching disk or network.
        #[arg(long)]
        dry_run: bool,
        /// Use cached data only; never hit the network.
        #[arg(long)]
        offline: bool,
        /// Keep going (exit 0) when some sources fail.
        #[arg(long)]
        allow_partial: bool,
        /// Append a Markdown summary to this file (SYNC_LOG.md in CI).
        #[arg(long)]
        report: Option<PathBuf>,
    },

    /// Generate or verify references/INDEX.md and llms.txt.
    Index {
        /// Fail when generated files are stale instead of writing them.
        #[arg(long)]
        check: bool,
    },

    /// Install skills and adapters into an agent layout.
    Install {
        /// Targets: all, opencode, claude, codex, gemini, cursor, copilot.
        #[arg(long, value_delimiter = ',', default_value = "all")]
        target: Vec<String>,
        /// Destination root (defaults to the project root).
        #[arg(long)]
        dest: Option<PathBuf>,
        /// Overwrite files that differ.
        #[arg(long)]
        force: bool,
        /// Verify the destination matches the pack instead of writing.
        #[arg(long)]
        check: bool,
        /// Also copy the knowledge snapshot next to the adapters.
        #[arg(long)]
        with_references: bool,
    },

    /// Show freshness and inventory of the knowledge pack.
    Status {
        /// Exit 1 when any source is stale.
        #[arg(long)]
        fail_on_stale: bool,
    },

    /// Diagnose environment, structure and freshness.
    Doctor,

    /// Record agent feedback in inbox/feedback.jsonl.
    Feedback {
        /// What happened (missing knowledge, outdated doc, idea...).
        message: String,
        /// Category: gap, outdated, idea or bug.
        #[arg(long, default_value = "gap")]
        kind: String,
    },

    /// Lint authored Markdown: local links and fenced code blocks.
    Lint {
        /// Also check external http(s) links (network).
        #[arg(long)]
        online: bool,
    },

    /// Report crate version drift against a baseline lockfile.
    VersionDrift {
        /// Baseline lockfile (e.g. `git show HEAD:.ruststack/lock.json`).
        #[arg(long)]
        base: PathBuf,
        /// Exit 1 when a compatibility line changed.
        #[arg(long)]
        fail_on_drift: bool,
    },

    /// Run deterministic golden evaluations.
    Eval,
}

impl Command {
    /// Stable command name used in metrics.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Validate => "validate",
            Command::Fetch { .. } => "fetch",
            Command::Index { .. } => "index",
            Command::Install { .. } => "install",
            Command::Status { .. } => "status",
            Command::Doctor => "doctor",
            Command::Feedback { .. } => "feedback",
            Command::Lint { .. } => "lint",
            Command::VersionDrift { .. } => "version-drift",
            Command::Eval => "eval",
        }
    }
}
