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
            "all" => Self::All,
            other => bail!(
                "unknown target `{other}` (use: all, opencode, claude, codex, gemini, cursor, copilot)"
            ),
        })
    }

    pub fn all() -> [Target; 6] {
        [
            Self::Opencode,
            Self::Claude,
            Self::Codex,
            Self::Gemini,
            Self::Cursor,
            Self::Copilot,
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
}

impl InstallReport {
    pub fn ok(&self) -> bool {
        self.conflicts.is_empty() && self.missing.is_empty()
    }

    /// When the manifest is the file in conflict, the drift is often just a
    /// mismatched `--with-references`; point at the flag that reconciles it.
    fn note_references_hint(&mut self, relative: &Path, existing: &[u8], with_references: bool) {
        if relative != Path::new(MANIFEST_PATH) {
            return;
        }
        let installed = serde_json::from_slice::<serde_json::Value>(existing)
            .ok()
            .and_then(|manifest| manifest.get("references").and_then(|value| value.as_bool()));
        let hint = match installed {
            Some(true) if !with_references => {
                "installed with references: re-run with --with-references"
            }
            Some(false) if with_references => {
                "installed without references: re-run without --with-references"
            }
            _ => return,
        };
        self.hints.push(format!("{MANIFEST_PATH}: {hint}"));
    }
}

/// Plan and apply an installation.
pub fn install(project: &Project, options: &InstallOptions) -> Result<InstallReport> {
    if options.targets.is_empty() {
        bail!("no install target selected");
    }
    let plan = plan(project, options)?;
    let mut report = InstallReport {
        dest: options.dest.display().to_string(),
        check: options.check,
        ..InstallReport::default()
    };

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
                report.unchanged.push(display);
                continue;
            }
            Some(existing) if options.check => {
                report.conflicts.push(display);
                report.note_references_hint(&relative, &existing, options.with_references);
                continue;
            }
            Some(existing) if !options.force => {
                report.conflicts.push(display);
                report.note_references_hint(&relative, &existing, options.with_references);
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
        report.written.push(display);
    }
    Ok(report)
}

/// Build the complete relative-path -> content plan, de-duplicating files that
/// several targets share (e.g. `AGENTS.md` for OpenCode and Codex).
fn plan(project: &Project, options: &InstallOptions) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut actions: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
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
    let manifest = serde_json::json!({
        "pack": "Rust-Super-Skills",
        "version": pack_version(project),
        "targets": labels,
        "references": options.with_references,
    });
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    actions.insert(PathBuf::from(MANIFEST_PATH), manifest_bytes);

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
    }
    Ok(actions)
}

fn pack_version(project: &Project) -> String {
    fs::read_to_string(project.path("VERSION"))
        .map(|text| text.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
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
        }
    }

    #[test]
    fn expands_all_and_deduplicates() {
        let targets = Target::expand(&["all".to_string(), "claude".to_string()]).unwrap();
        assert_eq!(targets.len(), 6);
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
}
