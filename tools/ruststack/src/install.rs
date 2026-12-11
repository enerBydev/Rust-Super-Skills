//! Materializing the pack for each agent CLI: one portable skill tree, thin
//! platform adapters. `--check` makes the installation verifiable in CI.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use walkdir::WalkDir;

use crate::project::Project;

/// Machine-readable record of what was installed.
const MANIFEST_PATH: &str = ".rust-super-skills/manifest.json";

/// Supported agent layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Opencode,
    Claude,
    Codex,
    Gemini,
    Cursor,
    Copilot,
    Zed,
    Windsurf,
    Continue,
    Aider,
    Amp,
    All,
}

impl Target {
    pub fn parse(raw: &str) -> Result<Self> {
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "opencode" => Self::Opencode,
            "claude" | "claude-code" => Self::Claude,
            "codex" => Self::Codex,
            "gemini" | "gemini-cli" => Self::Gemini,
            "cursor" => Self::Cursor,
            "copilot" => Self::Copilot,
            "zed" => Self::Zed,
            "windsurf" => Self::Windsurf,
            "continue" => Self::Continue,
            "aider" => Self::Aider,
            "amp" => Self::Amp,
            "all" => Self::All,
            other => bail!(
                "unknown target `{other}` (use: all, opencode, claude, codex, gemini, cursor, \
                 copilot, zed, windsurf, continue, aider, amp)"
            ),
        })
    }

    pub fn all() -> [Target; 11] {
        [
            Self::Opencode,
            Self::Claude,
            Self::Codex,
            Self::Gemini,
            Self::Cursor,
            Self::Copilot,
            Self::Zed,
            Self::Windsurf,
            Self::Continue,
            Self::Aider,
            Self::Amp,
        ]
    }

    /// Stable name used in manifests and reports.
    pub fn label(self) -> &'static str {
        match self {
            Self::Opencode => "opencode",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
            Self::Zed => "zed",
            Self::Windsurf => "windsurf",
            Self::Continue => "continue",
            Self::Aider => "aider",
            Self::Amp => "amp",
            Self::All => "all",
        }
    }

    /// Expand `all` and de-duplicate repeated targets, preserving order.
    pub fn expand(raws: &[String]) -> Result<Vec<Target>> {
        let mut expanded: Vec<Target> = Vec::new();
        for raw in raws {
            match Self::parse(raw)? {
                Self::All => {
                    for target in Self::all() {
                        if !expanded.contains(&target) {
                            expanded.push(target);
                        }
                    }
                }
                target if !expanded.contains(&target) => expanded.push(target),
                _ => {}
            }
        }
        if expanded.is_empty() {
            bail!("no install target selected");
        }
        Ok(expanded)
    }
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub targets: Vec<Target>,
    pub dest: PathBuf,
    pub force: bool,
    pub check: bool,
    pub with_references: bool,
    pub with_cli: bool,
    /// Restrict the copied snapshot to these domains (or skill domains).
    /// Empty means the whole snapshot.
    pub references_for: Vec<String>,
    /// Overrides `settings.max_bundle_bytes` for this run.
    pub max_bundle_bytes: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
pub struct InstallReport {
    pub dest: String,
    pub check: bool,
    pub written: Vec<String>,
    pub unchanged: Vec<String>,
    pub missing: Vec<String>,
    pub conflicts: Vec<String>,
    /// Extra guidance for conflicts the user can resolve by changing flags.
    pub hints: Vec<String>,
    /// Bytes of the references snapshot included in the bundle
    /// (`--with-references` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_bytes: Option<u64>,
}

impl InstallReport {
    pub fn ok(&self) -> bool {
        self.conflicts.is_empty() && self.missing.is_empty()
    }

    /// When the manifest is the file in conflict, the drift is often just a
    /// mismatched flag; point at the flags that reconcile it.
    fn note_manifest_hints(
        &mut self,
        relative: &Path,
        existing: &[u8],
        with_references: bool,
        with_cli: bool,
        references_for: &[String],
    ) {
        if relative != Path::new(MANIFEST_PATH) {
            return;
        }
        let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(existing) else {
            return;
        };
        let installed = |key: &str| manifest.get(key).and_then(|value| value.as_bool());
        let hint = match installed("references") {
            Some(true) if !with_references => {
                Some("installed with references: re-run with --with-references")
            }
            Some(false) if with_references => {
                Some("installed without references: re-run without --with-references")
            }
            _ => None,
        };
        if let Some(hint) = hint {
            self.hints.push(format!("{MANIFEST_PATH}: {hint}"));
        }
        let hint = match installed("cli") {
            Some(true) if !with_cli => Some("installed with the CLI: re-run with --with-cli"),
            Some(false) | None if with_cli => {
                Some("installed without the CLI: re-run without --with-cli")
            }
            _ => None,
        };
        if let Some(hint) = hint {
            self.hints.push(format!("{MANIFEST_PATH}: {hint}"));
        }
        let mut installed_scope: Vec<String> = manifest
            .get("references_for")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        installed_scope.sort();
        installed_scope.dedup();
        let mut current: Vec<String> = references_for.to_vec();
        current.sort();
        current.dedup();
        let hint = if installed_scope != current {
            if installed_scope.is_empty() {
                Some("installed without --references-for: re-run without it".to_string())
            } else {
                Some(format!(
                    "installed with --references-for {}: re-run with the same scope",
                    installed_scope.join(",")
                ))
            }
        } else {
            None
        };
        if let Some(hint) = hint {
            self.hints.push(format!("{MANIFEST_PATH}: {hint}"));
        }
    }
}

/// Plan and apply an installation.
pub fn install(project: &Project, options: &InstallOptions) -> Result<InstallReport> {
    if options.targets.is_empty() {
        bail!("no install target selected");
    }
    if !options.references_for.is_empty() && !options.with_references {
        bail!("--references-for requires --with-references");
    }
    let plan = plan(project, options)?;
    // Budget the self-contained bundle before touching the destination: a
    // rejected install must leave no partial writes behind.
    let bundle_bytes = if options.with_references {
        Some(
            plan.iter()
                .filter(|(relative, _)| relative.starts_with("references"))
                .map(|(_, bytes)| bytes.len() as u64)
                .sum(),
        )
    } else {
        None
    };
    if let Some(bytes) = bundle_bytes {
        let budget = options
            .max_bundle_bytes
            .unwrap_or(project.sources.settings.max_bundle_bytes);
        if bytes > budget {
            bail!(
                "references snapshot is {bytes} bytes, over the bundle budget of {budget} \
                 bytes; raise max_bundle_bytes in sources/sources.toml or pass \
                 --max-bundle-bytes <bytes>"
            );
        }
    }
    let mut report = InstallReport {
        dest: options.dest.display().to_string(),
        check: options.check,
        bundle_bytes,
        ..InstallReport::default()
    };

    let cli_bin = cli_bin_path();
    for (relative, bytes) in plan {
        let path = options.dest.join(&relative);
        let display = relative.display().to_string();
        let existing = match fs::read(&path) {
            Ok(existing) => Some(existing),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(err).with_context(|| format!("reading {}", path.display()));
            }
        };
        match existing {
            Some(existing) if existing == bytes => {
                if options.check && relative == cli_bin && !is_executable(&path) {
                    report.conflicts.push(format!("{display} (not executable)"));
                    continue;
                }
                report.unchanged.push(display);
                continue;
            }
            Some(existing) if options.check => {
                report.conflicts.push(display);
                report.note_manifest_hints(
                    &relative,
                    &existing,
                    options.with_references,
                    options.with_cli,
                    &options.references_for,
                );
                continue;
            }
            Some(existing) if !options.force => {
                report.conflicts.push(display);
                report.note_manifest_hints(
                    &relative,
                    &existing,
                    options.with_references,
                    options.with_cli,
                    &options.references_for,
                );
                continue;
            }
            None if options.check => {
                report.missing.push(display);
                continue;
            }
            _ => {}
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
        if relative == cli_bin {
            set_executable(&path)?;
        }
        report.written.push(display);
    }
    Ok(report)
}

/// Build the complete relative-path -> content plan, de-duplicating files that
/// several targets share (e.g. `AGENTS.md` for OpenCode and Codex).
fn plan(project: &Project, options: &InstallOptions) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut actions: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
    let reference_domains = resolve_reference_domains(project, &options.references_for)?;
    let skills: Vec<(String, Vec<u8>)> = skill_files(project)?
        .into_iter()
        .map(|(name, path)| {
            let bytes =
                fs::read(&path).with_context(|| format!("reading skill {}", path.display()))?;
            Ok((name, bytes))
        })
        .collect::<Result<_>>()?;

    // Portable location every adapter can reference, whatever the CLI.
    for (name, bytes) in &skills {
        actions.insert(
            PathBuf::from(".rust-super-skills/skills")
                .join(name)
                .join("SKILL.md"),
            bytes.clone(),
        );
    }

    // Machine-readable record of what was installed (verified by --check).
    let mut labels: Vec<&str> = options
        .targets
        .iter()
        .map(|target| target.label())
        .collect();
    labels.sort_unstable();
    labels.dedup();
    let mut manifest = serde_json::json!({
        "pack": "Rust-Super-Skills",
        "version": pack_version(project),
        "targets": labels,
        "references": options.with_references,
    });
    if options.with_cli {
        manifest["cli"] = serde_json::Value::Bool(true);
    }
    if let Some(domains) = &reference_domains {
        manifest["references_for"] = serde_json::json!(domains);
    }
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    actions.insert(PathBuf::from(MANIFEST_PATH), manifest_bytes);

    if options.with_cli {
        let exe = std::env::current_exe().context("locating the running ruststack binary")?;
        let bytes = fs::read(&exe).with_context(|| format!("reading {}", exe.display()))?;
        actions.insert(cli_bin_path(), bytes);
    }

    for target in &options.targets {
        if let Some(skills_root) = skills_root(*target) {
            for (name, bytes) in &skills {
                actions.insert(
                    PathBuf::from(skills_root).join(name).join("SKILL.md"),
                    bytes.clone(),
                );
            }
        }
        for (destination, source) in adapter_files(project, *target) {
            let bytes =
                fs::read(&source).with_context(|| format!("reading {}", source.display()))?;
            actions.insert(destination, bytes);
        }
    }

    if options.with_references {
        let references = project.references_dir();
        if references.is_dir() {
            match &reference_domains {
                None => {
                    for entry in WalkDir::new(&references) {
                        let entry = entry?;
                        if !entry.file_type().is_file() {
                            continue;
                        }
                        let relative = entry.path().strip_prefix(&references)?;
                        actions.insert(
                            PathBuf::from("references").join(relative),
                            fs::read(entry.path())?,
                        );
                    }
                }
                Some(domains) => {
                    // Copy only the selected domains and regenerate the
                    // manifests for exactly that scope: no manifest links to a
                    // snapshot that is not in the bundle.
                    let readme = references.join("README.md");
                    if readme.is_file() {
                        actions.insert(PathBuf::from("references/README.md"), fs::read(&readme)?);
                    }
                    for domain in domains {
                        let dir = references.join(domain);
                        if !dir.is_dir() {
                            continue;
                        }
                        for entry in WalkDir::new(&dir) {
                            let entry = entry?;
                            if !entry.file_type().is_file() {
                                continue;
                            }
                            let relative = entry.path().strip_prefix(&references)?;
                            actions.insert(
                                PathBuf::from("references").join(relative),
                                fs::read(entry.path())?,
                            );
                        }
                    }
                    let manifests = crate::index::render_filtered(project, domains)?;
                    actions.insert(
                        PathBuf::from("references/INDEX.md"),
                        manifests.index.into_bytes(),
                    );
                    actions.insert(
                        PathBuf::from("references/llms.txt"),
                        manifests.llms.into_bytes(),
                    );
                    for (domain, summary) in manifests.summaries {
                        actions.insert(
                            PathBuf::from("references").join(domain).join("SUMMARY.md"),
                            summary.into_bytes(),
                        );
                    }
                }
            }
        }
    }
    Ok(actions)
}

/// Resolve `--references-for` values to source domains. A value is either a
/// skill name (its frontmatter `domain`) or a domain declared by a source.
fn resolve_reference_domains(
    project: &Project,
    values: &[String],
) -> Result<Option<std::collections::BTreeSet<String>>> {
    if values.is_empty() {
        return Ok(None);
    }
    let known: std::collections::BTreeSet<String> = project
        .sources
        .sources
        .iter()
        .map(|source| source.domain.clone())
        .collect();
    let mut domains = std::collections::BTreeSet::new();
    for value in values {
        let skill = project.skills_dir().join(value).join("SKILL.md");
        if skill.is_file() {
            let text = fs::read_to_string(&skill)
                .with_context(|| format!("reading {}", skill.display()))?;
            let fm = crate::frontmatter::parse(&text)
                .with_context(|| format!("parsing {}", skill.display()))?;
            match fm.str("domain") {
                Some(domain) => {
                    domains.insert(domain.to_string());
                    continue;
                }
                None => bail!("skill `{value}` declares no domain"),
            }
        }
        if known.contains(value) || project.references_dir().join(value).is_dir() {
            domains.insert(value.clone());
            continue;
        }
        bail!(
            "unknown --references-for value `{value}`: use a skill name or one of [{}]",
            known.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    Ok(Some(domains))
}

fn pack_version(project: &Project) -> String {
    fs::read_to_string(project.path("VERSION"))
        .map(|text| text.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

/// Installed location of the CLI binary copied by `--with-cli`.
fn cli_bin_path() -> PathBuf {
    PathBuf::from(".rust-super-skills/bin")
        .join(format!("ruststack{}", std::env::consts::EXE_SUFFIX))
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).with_context(|| format!("chmod {}", path.display()))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

fn skills_root(target: Target) -> Option<&'static str> {
    match target {
        Target::Opencode => Some(".opencode/skills"),
        Target::Claude => Some(".claude/skills"),
        _ => None,
    }
}

fn adapter_files(project: &Project, target: Target) -> Vec<(PathBuf, PathBuf)> {
    match target {
        Target::Opencode => vec![
            (
                PathBuf::from("AGENTS.md"),
                project.path("adapters/AGENTS.md"),
            ),
            (
                PathBuf::from(".opencode/command/rust-sync.md"),
                project.path("adapters/commands/rust-sync.md"),
            ),
        ],
        Target::Codex => vec![(
            PathBuf::from("AGENTS.md"),
            project.path("adapters/AGENTS.md"),
        )],
        Target::Claude => vec![
            (
                PathBuf::from("CLAUDE.md"),
                project.path("adapters/CLAUDE.md"),
            ),
            (
                PathBuf::from(".claude/commands/rust-sync.md"),
                project.path("adapters/commands/rust-sync.md"),
            ),
        ],
        Target::Gemini => vec![(
            PathBuf::from("GEMINI.md"),
            project.path("adapters/GEMINI.md"),
        )],
        Target::Cursor => vec![(
            PathBuf::from(".cursor/rules/rust-super-skills.mdc"),
            project.path("adapters/cursor/rust-super-skills.mdc"),
        )],
        Target::Copilot => vec![(
            PathBuf::from(".github/copilot-instructions.md"),
            project.path("adapters/copilot/copilot-instructions.md"),
        )],
        Target::Zed => vec![(
            PathBuf::from(".rules"),
            project.path("adapters/zed/rules.md"),
        )],
        Target::Windsurf => vec![(
            PathBuf::from(".windsurf/rules/rust-super-skills.md"),
            project.path("adapters/windsurf/rust-super-skills.md"),
        )],
        Target::Continue => vec![(
            PathBuf::from(".continue/rules/rust-super-skills.md"),
            project.path("adapters/continue/rust-super-skills.md"),
        )],
        Target::Aider => vec![(
            PathBuf::from("CONVENTIONS.md"),
            project.path("adapters/aider/CONVENTIONS.md"),
        )],
        // Amp reads the same AGENTS.md as Codex/OpenCode.
        Target::Amp => vec![(
            PathBuf::from("AGENTS.md"),
            project.path("adapters/AGENTS.md"),
        )],
        Target::All => Vec::new(),
    }
}

fn skill_files(project: &Project) -> Result<Vec<(String, PathBuf)>> {
    let mut skills = vec![(
        crate::validate::ROUTER_NAME.to_string(),
        project.router_path(),
    )];
    if project.skills_dir().is_dir() {
        let mut entries: Vec<_> = fs::read_dir(project.skills_dir())?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() && path.join("SKILL.md").is_file() {
                skills.push((
                    entry.file_name().to_string_lossy().into_owned(),
                    path.join("SKILL.md"),
                ));
            }
        }
    }
    Ok(skills)
}

/// Human-readable install report.
pub fn render_human(report: &InstallReport) -> String {
    let mode = if report.check {
        "install --check"
    } else {
        "install"
    };
    let mut out = format!(
        "{mode}: {} written, {} unchanged, {} conflicts, {} missing -> {}\n",
        report.written.len(),
        report.unchanged.len(),
        report.conflicts.len(),
        report.missing.len(),
        report.dest
    );
    for conflict in &report.conflicts {
        out.push_str(&format!("  [conflict] {conflict}\n"));
    }
    for hint in &report.hints {
        out.push_str(&format!("  [hint]     {hint}\n"));
    }
    for missing in &report.missing {
        out.push_str(&format!("  [missing]  {missing}\n"));
    }
    if let Some(bytes) = report.bundle_bytes {
        out.push_str(&format!(
            "  [bundle]   {bytes} bytes ({:.1} MiB) of references\n",
            bytes as f64 / (1024.0 * 1024.0)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn options(targets: Vec<Target>, check: bool, force: bool) -> InstallOptions {
        InstallOptions {
            targets,
            dest: PathBuf::new(),
            force,
            check,
            with_references: false,
            with_cli: false,
            references_for: Vec::new(),
            max_bundle_bytes: None,
        }
    }

    #[test]
    fn expands_all_and_deduplicates() {
        let targets = Target::expand(&["all".to_string(), "claude".to_string()]).unwrap();
        assert_eq!(targets.len(), 11);
        let targets = Target::expand(&["opencode,codex".to_string()]).unwrap_err();
        // Comma splitting belongs to clap; the API rejects the composite string.
        assert!(targets.to_string().contains("unknown target"));
    }

    #[test]
    fn installs_skills_and_adapters_per_target() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        assert!(dest.path().join("CLAUDE.md").is_file());
        assert!(
            dest.path()
                .join(".claude/skills/rust-core/SKILL.md")
                .is_file()
        );
        assert!(
            dest.path()
                .join(".claude/skills/rust-super-skills/SKILL.md")
                .is_file()
        );

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
        )
        .unwrap();
        assert!(check.ok());
        assert_eq!(check.conflicts.len(), 0);
        assert_eq!(check.missing.len(), 0);

        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dest.path().join(".rust-super-skills/manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["version"], "0.1.0-test");
        assert_eq!(manifest["targets"][0], "claude");
        assert_eq!(manifest["references"], false);
    }

    #[test]
    fn all_targets_write_every_adapter() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(Target::all().to_vec(), false, true);
        opts.dest = dest.path().to_path_buf();
        install(&fixture.project, &opts).unwrap();
        for file in [
            "AGENTS.md",
            "CLAUDE.md",
            "GEMINI.md",
            ".cursor/rules/rust-super-skills.mdc",
            ".github/copilot-instructions.md",
            ".opencode/command/rust-sync.md",
            ".claude/commands/rust-sync.md",
            ".rules",
            ".windsurf/rules/rust-super-skills.md",
            ".continue/rules/rust-super-skills.md",
            "CONVENTIONS.md",
            ".rust-super-skills/skills/rust-core/SKILL.md",
        ] {
            assert!(dest.path().join(file).is_file(), "missing {file}");
        }
    }

    #[test]
    fn conflicts_require_force_and_check_detects_drift() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        install(&fixture.project, &opts).unwrap();
        fs::write(dest.path().join("CLAUDE.md"), "changed").unwrap();

        let report = install(&fixture.project, &opts).unwrap();
        assert!(!report.ok());
        assert_eq!(report.conflicts, vec!["CLAUDE.md".to_string()]);

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(!check.ok());

        let forced = install(
            &fixture.project,
            &InstallOptions {
                force: true,
                ..opts
            },
        )
        .unwrap();
        assert!(forced.ok());
        assert_eq!(
            fs::read_to_string(dest.path().join("CLAUDE.md")).unwrap(),
            "# Rust Super Skills\n"
        );
    }

    #[test]
    fn codex_only_install_still_ships_portable_skills() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, false);
        opts.dest = dest.path().to_path_buf();
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        assert!(dest.path().join("AGENTS.md").is_file());
        assert!(
            dest.path()
                .join(".rust-super-skills/skills/rust-super-skills/SKILL.md")
                .is_file()
        );
        assert!(
            dest.path()
                .join(".rust-super-skills/skills/rust-core/SKILL.md")
                .is_file()
        );
    }

    #[test]
    fn references_are_optional() {
        let fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;
        install(&fixture.project, &opts).unwrap();
        assert!(dest.path().join("references/core/demo/doc.md").is_file());
    }

    #[test]
    fn references_for_filters_snapshot_and_manifests() {
        let fixture = project_with_sources(Vec::new());
        for (domain, source) in [("core", "demo"), ("web", "demo2")] {
            let dir = fixture.project.references_dir().join(domain).join(source);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("doc.md"), format!("{domain} doc")).unwrap();
        }
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;
        opts.references_for = vec!["core".to_string()];

        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok(), "{report:?}");
        assert!(dest.path().join("references/core/demo/doc.md").is_file());
        assert!(!dest.path().join("references/web").exists());

        let index = fs::read_to_string(dest.path().join("references/INDEX.md")).unwrap();
        assert!(index.contains("| core | demo |"), "{index}");
        assert!(!index.contains("| web | demo2 |"), "{index}");
        let llms = fs::read_to_string(dest.path().join("references/llms.txt")).unwrap();
        assert!(llms.contains("## core"), "{llms}");
        assert!(!llms.contains("## web"), "{llms}");

        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dest.path().join(".rust-super-skills/manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["references_for"][0], "core");
        assert!(report.bundle_bytes.unwrap() > 0);

        // --check succeeds only with the same scope.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(check.ok(), "{check:?}");

        let wrong_scope = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                references_for: Vec::new(),
                ..opts
            },
        )
        .unwrap();
        assert!(!wrong_scope.ok());
        assert!(
            wrong_scope
                .hints
                .iter()
                .any(|hint| hint.contains("--references-for")),
            "{wrong_scope:?}"
        );
    }

    #[test]
    fn references_for_accepts_a_skill_name() {
        let fixture = project_with_sources(Vec::new());
        let skill = fixture.project.path("skills/rust-core/SKILL.md");
        let text = fs::read_to_string(&skill)
            .unwrap()
            .replace("triggers:", "domain: core\ntriggers:");
        fs::write(&skill, text).unwrap();
        let dir = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("doc.md"), "hello").unwrap();

        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;
        opts.references_for = vec!["rust-core".to_string()];
        install(&fixture.project, &opts).unwrap();
        assert!(dest.path().join("references/core/demo/doc.md").is_file());
    }

    #[test]
    fn references_for_requires_with_references() {
        let fixture = project_with_sources(Vec::new());
        let mut opts = options(vec![Target::Codex], false, true);
        opts.references_for = vec!["core".to_string()];
        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("requires --with-references"), "{err}");
    }

    #[test]
    fn references_for_rejects_unknown_values() {
        let fixture = project_with_sources(Vec::new());
        let mut opts = options(vec![Target::Codex], false, true);
        opts.with_references = true;
        opts.references_for = vec!["nope".to_string()];
        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("unknown --references-for"), "{err}");
    }

    #[test]
    fn bundle_budget_rejects_oversized_references_before_writing() {
        let mut fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();
        fixture.project.sources.settings.max_bundle_bytes = 4;

        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;

        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("bundle budget"), "{err}");
        assert!(err.contains("5 bytes"), "{err}");
        assert!(err.contains("4 bytes"), "{err}");
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            0,
            "rejected install must not write anything"
        );
    }

    #[test]
    fn bundle_budget_allows_install_and_reports_snapshot_bytes() {
        let fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();

        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;

        let report = install(&fixture.project, &opts).unwrap();
        assert_eq!(report.bundle_bytes, Some(5));
        assert!(dest.path().join("references/core/demo/doc.md").is_file());
        let human = render_human(&report);
        assert!(human.contains("[bundle]"), "{human}");
        assert!(human.contains("5 bytes"), "{human}");

        // Without references the bundle size is not reported.
        let plain = install(
            &fixture.project,
            &InstallOptions {
                with_references: false,
                ..opts
            },
        )
        .unwrap();
        assert_eq!(plain.bundle_bytes, None);
        assert!(!render_human(&plain).contains("[bundle]"));
    }

    #[test]
    fn bundle_budget_cli_override_wins_over_settings() {
        let mut fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();
        fixture.project.sources.settings.max_bundle_bytes = 1;

        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;

        // The pack setting alone rejects the snapshot.
        assert!(install(&fixture.project, &opts).is_err());

        // The override raises the budget.
        opts.max_bundle_bytes = Some(1024);
        let report = install(&fixture.project, &opts).unwrap();
        assert_eq!(report.bundle_bytes, Some(5));
        assert!(dest.path().join("references/core/demo/doc.md").is_file());

        // ...and can lower it again.
        opts.max_bundle_bytes = Some(2);
        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("bundle budget"), "{err}");
    }

    #[test]
    fn check_hints_when_references_flag_mismatches_manifest() {
        let fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, true);
        opts.dest = dest.path().to_path_buf();
        opts.with_references = true;
        install(&fixture.project, &opts).unwrap();

        // Installed with references, checked without: suggest adding the flag.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                with_references: false,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert_eq!(
            check.conflicts,
            vec![".rust-super-skills/manifest.json".to_string()]
        );
        assert_eq!(check.hints.len(), 1);
        assert!(check.hints[0].contains("re-run with --with-references"));
        assert!(render_human(&check).contains("[hint]"));

        // Installed without references, checked with: suggest dropping the flag.
        let mut plain = opts;
        plain.with_references = false;
        install(&fixture.project, &plain).unwrap();
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                with_references: true,
                ..plain
            },
        )
        .unwrap();
        assert_eq!(
            check.conflicts,
            vec![".rust-super-skills/manifest.json".to_string()]
        );
        assert!(
            check
                .hints
                .iter()
                .any(|hint| hint.contains("re-run without --with-references"))
        );
    }

    #[test]
    fn with_cli_copies_the_running_binary_and_check_verifies_it() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, false);
        opts.dest = dest.path().to_path_buf();
        let bin = dest.path().join(cli_bin_path());

        // Without the flag nothing extra is installed.
        install(&fixture.project, &opts).unwrap();
        assert!(!bin.exists());
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dest.path().join(MANIFEST_PATH)).unwrap())
                .unwrap();
        assert!(manifest.get("cli").is_none());

        // With the flag the running binary is copied and recorded.
        opts.with_cli = true;
        opts.force = true;
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        assert!(bin.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&bin).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "copied CLI is not executable");
        }
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dest.path().join(MANIFEST_PATH)).unwrap())
                .unwrap();
        assert_eq!(manifest["cli"], true);

        // --check accepts the install and notices the missing binary.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(check.ok(), "{:?}", check.missing);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&bin).unwrap().permissions();
            permissions.set_mode(0o644);
            fs::set_permissions(&bin, permissions).unwrap();
            let check = install(
                &fixture.project,
                &InstallOptions {
                    check: true,
                    ..opts.clone()
                },
            )
            .unwrap();
            assert!(!check.ok());
            assert!(
                check
                    .conflicts
                    .iter()
                    .any(|path| path.contains("not executable"))
            );
            set_executable(&bin).unwrap();
        }

        fs::remove_file(&bin).unwrap();
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert!(check.missing.iter().any(|path| path.contains("ruststack")));
    }
}
