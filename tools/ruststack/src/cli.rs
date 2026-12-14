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

    /// Scaffold a new domain skill, its router entry and a golden eval case.
    NewSkill {
        /// Skill name: lowercase slug (a-z, 0-9, -).
        name: String,
        /// Skill domain: core, async, web, ui, data or tooling.
        #[arg(long, default_value = "core")]
        domain: String,
    },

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
        /// Remove references trees and lock entries for sources that are no
        /// longer declared in sources.toml or are disabled.
        #[arg(long)]
        prune: bool,
        /// Maximum number of sources fetched concurrently.
        #[arg(long, default_value_t = 4)]
        jobs: usize,
    },

    /// Generate or verify references/INDEX.md and llms.txt.
    Index {
        /// Fail when generated files are stale instead of writing them.
        #[arg(long)]
        check: bool,
    },

    /// Generate or verify NOTICE.md (third-party licenses).
    Notice {
        /// Fail when NOTICE.md is stale instead of writing it.
        #[arg(long)]
        check: bool,
    },

    /// Install skills and adapters into an agent layout.
    Install {
        /// Targets: all, opencode, claude, codex, gemini, cursor, copilot,
        /// zed, windsurf, continue, aider, amp.
        #[arg(long, value_delimiter = ',', default_value = "all")]
        target: Vec<String>,
        /// Destination root (defaults to the project root).
        #[arg(long, conflicts_with = "global")]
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
        /// With --with-references, copy only these domains (or the domains of
        /// these skills). Repeatable and comma-separated.
        #[arg(
            long,
            value_name = "SKILL|DOMAIN",
            value_delimiter = ',',
            requires = "with_references"
        )]
        references_for: Vec<String>,
        /// Also install the running `ruststack` binary under
        /// `.rust-super-skills/bin/` so agents can search/route without PATH.
        #[arg(long)]
        with_cli: bool,
        /// Merge the prompt-hook configuration of each CLI into its settings
        /// file (opt-in). Only CLIs with a verified hook mechanism are
        /// touched; the rest are reported as skipped.
        #[arg(long)]
        hooks: bool,
        /// Install into each CLI's global config directory ($HOME,
        /// $XDG_CONFIG_HOME, $CLAUDE_CONFIG_DIR, $CODEX_HOME, $COPILOT_HOME).
        /// Targets without a verified global path (Cursor, Zed, Windsurf,
        /// Continue, Aider, Amp) are skipped.
        #[arg(long)]
        global: bool,
        /// Symlink installed files to the pack sources instead of copying
        /// (Unix only).
        #[arg(long)]
        link: bool,
        /// Byte budget for the snapshot copied by `--with-references`
        /// (overrides `settings.max_bundle_bytes`).
        #[arg(long, value_name = "BYTES")]
        max_bundle_bytes: Option<u64>,
    },

    /// Render the capability matrix documentation (per-CLI instructions,
    /// skills, global roots, hooks and MCP configuration).
    Capabilities {
        /// Fail when docs/reference/agents.md is stale instead of writing it.
        #[arg(long)]
        check: bool,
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

    /// Search the knowledge snapshot for a term.
    Search {
        /// Term to look for (case-insensitive, BM25-ranked).
        query: String,
        /// Restrict to a domain (core, async, web, ui, data, tooling, meta).
        #[arg(long)]
        domain: Option<String>,
        /// Restrict to a source id.
        #[arg(long)]
        source: Option<String>,
        /// Maximum hits (0 = all).
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Lines of surrounding context per hit.
        #[arg(long, default_value_t = 0)]
        context: usize,
        /// Approximate token budget for hits (0 = unlimited).
        #[arg(long, default_value_t = 4000)]
        token_budget: usize,
        /// Maximum hits kept per file (0 = unlimited).
        #[arg(long, default_value_t = 3)]
        max_per_file: usize,
        /// Use external embeddings when available, else fall back to BM25.
        #[arg(long)]
        semantic: bool,
    },

    /// Retrieve minimal context for a question and render an agent prompt.
    Ask {
        /// Question or task description.
        query: String,
        /// Restrict retrieval to a domain.
        #[arg(long)]
        domain: Option<String>,
        /// Restrict retrieval to a source id.
        #[arg(long)]
        source: Option<String>,
        /// Maximum retrieved snippets.
        #[arg(long, default_value_t = 6)]
        limit: usize,
        /// Lines of surrounding context per snippet.
        #[arg(long, default_value_t = 1)]
        context: usize,
        /// Approximate token budget for retrieved context.
        #[arg(long, default_value_t = 2000)]
        token_budget: usize,
    },

    /// Serve the knowledge pack over the Model Context Protocol (stdio).
    Mcp,

    /// Build or query the symbol index (rustdoc JSON, Markdown fallback).
    Symbols {
        #[command(subcommand)]
        action: SymbolsAction,
    },

    /// Prompt hook for agent CLIs: read the host payload as JSON on stdin
    /// and print the routing attachment for that host on stdout.
    ///
    /// Fail-open: invalid input, an unknown agent, a non-Rust prompt, a
    /// missing pack or a timeout exit 0 with no output. Never uses the
    /// network or a shell; the only write is the activation log under
    /// .rust-super-skills/activation.jsonl.
    Hook {
        /// Agent CLI: claude, codex, gemini, copilot or opencode.
        agent: String,
        /// Route over this installed skills tree
        /// (`.rust-super-skills/skills`) instead of discovering a full pack.
        #[arg(long)]
        skills_root: Option<PathBuf>,
    },

    /// Rank domain skills for a query using trigger metadata.
    ///
    /// Without --skill this ranks the pack's domain skills (the skills/ tree,
    /// not the root router). With --skill it ranks exactly the given documents
    /// and applies the router's `related` list when a router is among them;
    /// --root is then ignored and no pack is discovered.
    Route {
        /// Task description (omit with --stdin).
        #[arg(conflicts_with = "stdin")]
        query: Option<String>,
        /// Maximum candidates (default follows the router's two-skill rule).
        #[arg(long, default_value_t = 2)]
        limit: usize,
        /// Read these SKILL.md files instead of discovering a pack on disk.
        /// Repeatable; adapters that only know installed skill paths use it.
        #[arg(long = "skill", value_name = "SKILL.md")]
        skill: Vec<PathBuf>,
        /// With --skill, the skill id of the authoritative router when
        /// several packs share a skills/ directory.
        #[arg(long, value_name = "SKILL")]
        router: Option<String>,
        /// Read the query from stdin instead of the command line, so long
        /// prompts stay out of argv (and out of `ps`).
        #[arg(long)]
        stdin: bool,
    },

    /// Heuristically scan fetched knowledge for prompt-injection markers.
    Scan {
        /// Exit 1 when high-risk markers are found.
        #[arg(long)]
        strict: bool,
    },

    /// Show aggregated run metrics (runs, errors, latency percentiles).
    Metrics,

    /// Re-hash the knowledge snapshot against the lockfile.
    Verify {
        /// Expected canonical lockfile digest (external anchor). Falls back
        /// to the RUSTSTACK_LOCK_DIGEST environment variable.
        #[arg(long)]
        digest: Option<String>,
    },

    /// Run deterministic golden evaluations.
    Eval,
}

#[derive(Debug, Subcommand)]
pub enum SymbolsAction {
    /// Build `.ruststack/symbols.json` from rustdoc JSON (or Markdown headings).
    Build,
    /// Look up a symbol by full path, `::` suffix or substring.
    Query {
        /// Symbol to find, e.g. `axum::middleware::from_fn`.
        symbol: String,
        /// Maximum matches.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

impl Command {
    /// Stable command name used in metrics.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Validate => "validate",
            Command::NewSkill { .. } => "new-skill",
            Command::Fetch { .. } => "fetch",
            Command::Index { .. } => "index",
            Command::Notice { .. } => "notice",
            Command::Install { .. } => "install",
            Command::Capabilities { .. } => "capabilities",
            Command::Status { .. } => "status",
            Command::Doctor => "doctor",
            Command::Feedback { .. } => "feedback",
            Command::Lint { .. } => "lint",
            Command::VersionDrift { .. } => "version-drift",
            Command::Search { .. } => "search",
            Command::Ask { .. } => "ask",
            Command::Mcp => "mcp",
            Command::Symbols { .. } => "symbols",
            Command::Hook { .. } => "hook",
            Command::Route { .. } => "route",
            Command::Scan { .. } => "scan",
            Command::Metrics => "metrics",
            Command::Verify { .. } => "verify",
            Command::Eval => "eval",
        }
    }
}
