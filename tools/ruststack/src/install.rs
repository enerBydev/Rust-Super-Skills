//! Materializing the pack for each agent CLI: one portable skill tree, thin
//! platform adapters. `--check` makes the installation verifiable in CI.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use walkdir::WalkDir;

use crate::capabilities::{CAPABILITIES_PATH, Capabilities, Capability, HookSpec};
use crate::project::Project;

/// Machine-readable record of what was installed.
const MANIFEST_PATH: &str = ".rust-super-skills/manifest.json";

/// CLI-facing target names: parsing, `all` expansion and labels. Where each
/// CLI reads its files is declared in `adapters/capabilities.toml`, not here.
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
    /// Merge prompt-hook configuration into each CLI's settings file.
    /// Opt-in: nothing is written unless the flag is passed.
    pub hooks: bool,
    /// Restrict the copied snapshot to these domains (or skill domains).
    /// Empty means the whole snapshot.
    pub references_for: Vec<String>,
    /// Symlink installed files to their sources instead of copying (Unix).
    pub link: bool,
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
    /// Targets that were requested but have no verified location.
    pub skipped: Vec<String>,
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
    fn note_manifest_hints(&mut self, relative: &Path, existing: &[u8], options: &InstallOptions) {
        let (with_references, with_cli, hooks, link) = (
            options.with_references,
            options.with_cli,
            options.hooks,
            options.link,
        );
        let references_for = &options.references_for;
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
        let hint = match installed("hooks") {
            Some(true) if !hooks => Some("installed with hooks: re-run with --hooks"),
            Some(false) | None if hooks => Some("installed without hooks: re-run without --hooks"),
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
        let hint = match installed("link") {
            Some(true) if !link => Some("installed with --link: re-run with --link"),
            Some(false) | None if link => Some("installed without --link: re-run without --link"),
            _ => None,
        };
        if let Some(hint) = hint {
            self.hints.push(format!("{MANIFEST_PATH}: {hint}"));
        }
    }
}

/// Plan and apply an installation into `options.dest`.
pub fn install(project: &Project, options: &InstallOptions) -> Result<InstallReport> {
    if options.link && !cfg!(unix) {
        bail!("install --link needs Unix symlinks (Windows requires developer mode)");
    }
    let capabilities = Capabilities::load(&project.path(CAPABILITIES_PATH))?;
    install_at(
        project,
        options,
        &options.dest,
        Layout::Project,
        &capabilities,
        None,
    )
}

/// Environment used by `install --global`: the home directory plus the
/// overrides declared by the capability matrix.
#[derive(Debug, Clone, Default)]
pub struct GlobalEnv {
    pub home: PathBuf,
    pub vars: BTreeMap<String, PathBuf>,
}

impl GlobalEnv {
    pub fn from_env(capabilities: &Capabilities) -> Result<Self> {
        let home = home_dir().context("resolving the home directory (HOME or USERPROFILE)")?;
        let mut vars = BTreeMap::new();
        for capability in &capabilities.targets {
            let Some(name) = capability.global_root.env.as_deref() else {
                continue;
            };
            if vars.contains_key(name) {
                continue;
            }
            if let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) {
                vars.insert(name.to_string(), PathBuf::from(value));
            }
        }
        Ok(Self { home, vars })
    }

    /// Value of an environment override, when set.
    pub fn var(&self, name: &str) -> Option<PathBuf> {
        self.vars.get(name).cloned()
    }
}

/// An empty or relative HOME/USERPROFILE is not a root: it would resolve
/// every global path against the current directory.
fn home_from(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    home_from(std::env::var_os("USERPROFILE")).or_else(|| home_from(std::env::var_os("HOME")))
}

#[cfg(not(windows))]
fn home_dir() -> Option<PathBuf> {
    home_from(std::env::var_os("HOME"))
}

/// Global config root of a CLI, read from the capability matrix.
/// `All` must be expanded before calling.
pub fn global_root(
    target: Target,
    capabilities: &Capabilities,
    env: &GlobalEnv,
) -> Option<PathBuf> {
    capabilities
        .get(target)?
        .global_root
        .resolve(&env.home, |name| env.var(name))
}

/// Install every selected target into its CLI's global config directory.
/// Each root gets its own manifest, so `--check` verifies them independently.
pub fn install_global(
    project: &Project,
    options: &InstallOptions,
    env: &GlobalEnv,
) -> Result<Vec<InstallReport>> {
    if options.targets.is_empty() {
        bail!("no install target selected");
    }
    if options.link && !cfg!(unix) {
        bail!("install --link needs Unix symlinks (Windows requires developer mode)");
    }
    let capabilities = Capabilities::load(&project.path(CAPABILITIES_PATH))?;
    let mut reports = Vec::new();
    // Native skills roots outside a CLI root (Codex's ~/.agents/skills) are
    // shared: install them once with every target that reads them.
    let mut shared: BTreeMap<PathBuf, Vec<Target>> = BTreeMap::new();
    let mut roots: Vec<(Target, PathBuf)> = Vec::new();
    for target in &options.targets {
        let Some(root) = global_root(*target, &capabilities, env) else {
            reports.push(InstallReport {
                dest: target.label().to_string(),
                check: options.check,
                skipped: vec![format!(
                    "{}: no verified global instructions path; use the project-local install",
                    target.label()
                )],
                ..InstallReport::default()
            });
            continue;
        };
        if let Some(capability) = capabilities.get(*target) {
            for skills_root in capability.skills.resolve_global(&root, &env.home) {
                if !skills_root.starts_with(&root) {
                    let targets = shared.entry(skills_root).or_default();
                    if !targets.contains(target) {
                        targets.push(*target);
                    }
                }
            }
        }
        roots.push((*target, root));
    }
    // Pre-flight every root before writing any of them: an unparseable
    // settings file in one CLI must not leave another CLI half installed
    // (adapters written, hook already merged).
    for (target, root) in &roots {
        let mut single = options.clone();
        single.targets = vec![*target];
        preflight_at(
            project,
            &single,
            root,
            Layout::Global,
            &capabilities,
            Some(&env.home),
        )?;
    }
    for (root, targets) in &shared {
        let mut shared_options = options.clone();
        shared_options.targets = targets.clone();
        preflight_at(
            project,
            &shared_options,
            root,
            Layout::SharedSkills,
            &capabilities,
            Some(&env.home),
        )?;
    }
    for (target, root) in roots {
        let mut single = options.clone();
        single.targets = vec![target];
        reports.push(install_at(
            project,
            &single,
            &root,
            Layout::Global,
            &capabilities,
            Some(&env.home),
        )?);
    }
    for (root, targets) in shared {
        let mut shared_options = options.clone();
        shared_options.targets = targets;
        reports.push(install_at(
            project,
            &shared_options,
            &root,
            Layout::SharedSkills,
            &capabilities,
            Some(&env.home),
        )?);
    }
    Ok(reports)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Project,
    Global,
    /// A shared native skills directory outside any CLI root: only skills.
    SharedSkills,
}

/// Validate everything an install would touch before writing anything:
/// destination collisions, merge and hook settings and the bundle budget.
/// Returns the planned files and the references byte count.
fn preflight_at(
    project: &Project,
    options: &InstallOptions,
    dest: &Path,
    layout: Layout,
    capabilities: &Capabilities,
    home: Option<&Path>,
) -> Result<(BTreeMap<PathBuf, Planned>, Option<u64>)> {
    if options.targets.is_empty() {
        bail!("no install target selected");
    }
    if !options.references_for.is_empty() && !options.with_references {
        bail!("--references-for requires --with-references");
    }
    let plan = plan(project, options, layout, dest, capabilities, home)?;
    // A merged config file and a copied file must not share a destination.
    for target in &options.targets {
        let capability = capabilities
            .get(*target)
            .with_context(|| format!("no capability matrix entry for `{}`", target.label()))?;
        if let Some(path) = capability.merge.path() {
            matrix_path(*target, "merge config", path)?;
            if plan.contains_key(Path::new(path)) {
                bail!(
                    "install conflict: `{path}` is written by both an adapter template and the merge config of `{}`",
                    target.label()
                );
            }
            if let (Some(key), Some(value)) = (capability.merge.key(), capability.merge.value()) {
                preflight_merge(dest, path, key, value, options.check)?;
            }
        }
        // Hook settings are merged too: reject a collision or an unparseable
        // file before anything is written.
        if options.hooks
            && layout != Layout::SharedSkills
            && capability.hook.is_command()
            && let Some(path) = hook_config(&capability.hook, layout)
        {
            matrix_path(*target, "hook config", path)?;
            if plan.contains_key(Path::new(path)) {
                bail!(
                    "install conflict: `{path}` is written by both an adapter template and the hook config of `{}`",
                    target.label()
                );
            }
            if capability.merge.path() == Some(path) {
                bail!(
                    "install conflict: `{path}` is both the merge config and the hook config of `{}`",
                    target.label()
                );
            }
            ensure_hook_binary(options, std::env::var_os("PATH").as_deref())?;
            preflight_hook(dest, path, &capability.hook, options)?;
        }
    }
    // Budget the self-contained bundle before touching the destination: a
    // rejected install must leave no partial writes behind.
    let bundle_bytes = if options.with_references && layout != Layout::SharedSkills {
        Some(
            plan.iter()
                .filter(|(relative, _)| relative.starts_with("references"))
                .map(|(_, planned)| planned.bytes.len() as u64)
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
    Ok((plan, bundle_bytes))
}

fn install_at(
    project: &Project,
    options: &InstallOptions,
    dest: &Path,
    layout: Layout,
    capabilities: &Capabilities,
    home: Option<&Path>,
) -> Result<InstallReport> {
    let (plan, bundle_bytes) = preflight_at(project, options, dest, layout, capabilities, home)?;
    let mut report = InstallReport {
        dest: dest.display().to_string(),
        check: options.check,
        bundle_bytes,
        ..InstallReport::default()
    };

    let cli_bin = cli_bin_path();
    for (relative, planned) in plan {
        let path = dest.join(&relative);
        let display = relative.display().to_string();
        let expected_link = if options.link {
            planned.source.as_deref()
        } else {
            None
        };
        if let Some(target) = expected_link {
            match link_state(&path, target)? {
                LinkState::Valid => {
                    report.unchanged.push(display);
                    continue;
                }
                LinkState::Missing => {
                    if options.check {
                        report.missing.push(display);
                        continue;
                    }
                }
                LinkState::Broken => {
                    if options.check {
                        report.conflicts.push(format!("{display} (broken link)"));
                        continue;
                    }
                    // A broken link holds no data: replace it without --force.
                }
                LinkState::Wrong => {
                    if options.check {
                        report
                            .conflicts
                            .push(format!("{display} (link target differs)"));
                        continue;
                    }
                    if !options.force {
                        report.conflicts.push(display);
                        continue;
                    }
                }
                LinkState::NotLink { same_content } => {
                    if options.check {
                        report.conflicts.push(format!("{display} (not a symlink)"));
                        continue;
                    }
                    if !same_content && !options.force {
                        report.conflicts.push(display);
                        continue;
                    }
                }
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            if fs::symlink_metadata(&path).is_ok() {
                fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            }
            create_symlink(target, &path)?;
            report.written.push(display);
            continue;
        }
        let existing_is_link = fs::symlink_metadata(&path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if existing_is_link {
            if options.check {
                report.conflicts.push(format!("{display} (symlink)"));
                continue;
            }
            let existing = fs::read(&path).ok();
            if existing.as_deref() != Some(planned.bytes.as_slice()) && !options.force {
                report.conflicts.push(display);
                continue;
            }
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        let existing = match fs::read(&path) {
            Ok(existing) => Some(existing),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(err).with_context(|| format!("reading {}", path.display()));
            }
        };
        match existing {
            Some(existing) if existing == planned.bytes => {
                if options.check && relative == cli_bin && !is_executable(&path) {
                    report.conflicts.push(format!("{display} (not executable)"));
                    continue;
                }
                report.unchanged.push(display);
                continue;
            }
            Some(existing) if options.check => {
                report.conflicts.push(display);
                report.note_manifest_hints(&relative, &existing, options);
                continue;
            }
            Some(existing) if !options.force => {
                report.conflicts.push(display);
                report.note_manifest_hints(&relative, &existing, options);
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
        fs::write(&path, &planned.bytes).with_context(|| format!("writing {}", path.display()))?;
        if relative == cli_bin {
            set_executable(&path)?;
        }
        report.written.push(display);
    }
    // Always-on config merges run last and never overwrite the file: they
    // only add the declared key/value, preserving everything else.
    if layout == Layout::Project {
        let mut merged: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for target in &options.targets {
            let capability = capabilities
                .get(*target)
                .with_context(|| format!("no capability matrix entry for `{}`", target.label()))?;
            let (Some(config), Some(key), Some(value)) = (
                capability.merge.path(),
                capability.merge.key(),
                capability.merge.value(),
            ) else {
                continue;
            };
            if !merged.insert(config) {
                continue;
            }
            merge_config_at(dest, config, key, value, options.check, &mut report)?;
        }
    }
    // Prompt hooks are opt-in and last: only a verified command hook is
    // merged, everything else is reported as skipped.
    if options.hooks && layout != Layout::SharedSkills {
        for target in &options.targets {
            let capability = capabilities
                .get(*target)
                .with_context(|| format!("no capability matrix entry for `{}`", target.label()))?;
            install_hook(
                dest,
                *target,
                &capability.hook,
                options,
                layout,
                &mut report,
            )?;
        }
    }
    Ok(report)
}

/// A file to install plus the source it came from (`--link` points at it).
#[derive(Debug, Clone)]
struct Planned {
    bytes: Vec<u8>,
    source: Option<PathBuf>,
}

/// Install state of a path that should be a symlink to `expected`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkState {
    Missing,
    Valid,
    Broken,
    Wrong,
    NotLink { same_content: bool },
}

fn link_state(path: &Path, expected: &Path) -> Result<LinkState> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(LinkState::Missing),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    if !meta.file_type().is_symlink() {
        let same_content = match (fs::read(path), fs::read(expected)) {
            (Ok(existing), Ok(source)) => existing == source,
            _ => false,
        };
        return Ok(LinkState::NotLink { same_content });
    }
    match fs::canonicalize(path) {
        Ok(resolved) if resolved.as_path() == expected => Ok(LinkState::Valid),
        Ok(_) => Ok(LinkState::Wrong),
        // Dangling link: the target does not exist, whatever it points at.
        Err(_) => Ok(LinkState::Broken),
    }
}

#[cfg(unix)]
fn create_symlink(target: &Path, path: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, path)
        .with_context(|| format!("linking {} -> {}", path.display(), target.display()))
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _path: &Path) -> Result<()> {
    bail!("install --link needs Unix symlinks (Windows requires developer mode)")
}

/// Refuse two origins writing the same lexically normalized destination.
fn guard_destination(
    origins: &mut BTreeMap<String, String>,
    destination: &Path,
    origin: &str,
) -> Result<()> {
    let key = crate::capabilities::normalize_destination(&destination.to_string_lossy());
    match origins.get(&key) {
        Some(previous) if previous.as_str() != origin => bail!(
            "install conflict: `{}` would be written by both `{previous}` and `{origin}`",
            destination.display()
        ),
        Some(_) => Ok(()),
        None => {
            origins.insert(key, origin.to_string());
            Ok(())
        }
    }
}

/// Reject a matrix path that could escape the destination root, even when
/// the matrix was not validated first.
fn matrix_path(target: Target, role: &str, value: &str) -> Result<()> {
    if crate::capabilities::safe_relative(value) {
        Ok(())
    } else {
        bail!(
            "capability matrix for `{}` declares an unsafe {role} `{value}`",
            target.label()
        )
    }
}

/// Skills directories may be rooted for global installs (`~/.agents/skills`),
/// but never `..` or backslashes.
fn matrix_skills_dir(target: Target, value: &str, global: bool) -> Result<()> {
    let rooted = value.starts_with('~') || Path::new(value).is_absolute();
    let safe = if global && rooted {
        value != "~" && crate::capabilities::safe_root(value)
    } else {
        !value.starts_with('~') && crate::capabilities::safe_relative(value)
    };
    if safe {
        Ok(())
    } else {
        bail!(
            "capability matrix for `{}` declares an unsafe skills directory `{value}`",
            target.label()
        )
    }
}

/// Build the complete relative-path -> content plan, de-duplicating files that
/// several targets share (e.g. `AGENTS.md` for OpenCode and Codex).
fn plan(
    project: &Project,
    options: &InstallOptions,
    layout: Layout,
    root: &Path,
    capabilities: &Capabilities,
    home: Option<&Path>,
) -> Result<BTreeMap<PathBuf, Planned>> {
    let mut actions: BTreeMap<PathBuf, Planned> = BTreeMap::new();
    let reference_domains = resolve_reference_domains(project, &options.references_for)?;
    let skills: Vec<(String, Vec<u8>, PathBuf)> = skill_files(project)?
        .into_iter()
        .map(|(name, path)| {
            let bytes =
                fs::read(&path).with_context(|| format!("reading skill {}", path.display()))?;
            let source = fs::canonicalize(&path)
                .with_context(|| format!("resolving skill {}", path.display()))?;
            Ok((name, bytes, source))
        })
        .collect::<Result<_>>()?;

    // Portable location every adapter can reference, whatever the CLI.
    if layout != Layout::SharedSkills {
        for (name, bytes, source) in &skills {
            actions.insert(
                PathBuf::from(".rust-super-skills/skills")
                    .join(name)
                    .join("SKILL.md"),
                Planned {
                    bytes: bytes.clone(),
                    source: Some(source.clone()),
                },
            );
        }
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
    // Only claim hooks when at least one selected target actually wires one:
    // `--hooks --target codex` installs nothing hook-related.
    let hook_wired = options.hooks
        && layout != Layout::SharedSkills
        && options.targets.iter().any(|target| {
            capabilities.get(*target).is_some_and(|capability| {
                capability.hook.is_command() && hook_config(&capability.hook, layout).is_some()
            })
        });
    if hook_wired {
        manifest["hooks"] = serde_json::Value::Bool(true);
    }
    if let Some(domains) = &reference_domains {
        manifest["references_for"] = serde_json::json!(domains);
    }
    if options.link {
        manifest["link"] = serde_json::Value::Bool(true);
    }
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    // A shared skills root is not a CLI root: no manifest there, so two
    // different target selections can share it without conflicting.
    if layout != Layout::SharedSkills {
        actions.insert(
            PathBuf::from(MANIFEST_PATH),
            Planned {
                bytes: manifest_bytes,
                source: None,
            },
        );
    }

    if options.with_cli && layout != Layout::SharedSkills {
        let exe = std::env::current_exe().context("locating the running ruststack binary")?;
        let bytes = fs::read(&exe).with_context(|| format!("reading {}", exe.display()))?;
        let source = fs::canonicalize(&exe).unwrap_or(exe);
        actions.insert(
            cli_bin_path(),
            Planned {
                bytes,
                source: Some(source),
            },
        );
    }

    // Two origins must not write the same lexically normalized destination:
    // `sub//AGENTS.md` and `sub/AGENTS.md` are the same file on disk. The
    // same origin (a template shared by several targets) is de-duplicated.
    let mut origins: BTreeMap<String, String> = actions
        .keys()
        .map(|path| {
            (
                crate::capabilities::normalize_destination(&path.to_string_lossy()),
                path.display().to_string(),
            )
        })
        .collect();

    for target in &options.targets {
        let capability = capabilities
            .get(*target)
            .with_context(|| format!("no capability matrix entry for `{}`", target.label()))?;
        match layout {
            Layout::Project => {
                for skills_root in capability.skills.project() {
                    matrix_skills_dir(*target, skills_root, false)?;
                    for (name, bytes, source) in &skills {
                        let destination = PathBuf::from(skills_root).join(name).join("SKILL.md");
                        guard_destination(&mut origins, &destination, &format!("skills/{name}"))?;
                        actions.insert(
                            destination,
                            Planned {
                                bytes: bytes.clone(),
                                source: Some(source.clone()),
                            },
                        );
                    }
                }
                for adapter in &capability.adapters {
                    let Some(destination) = &adapter.project else {
                        continue;
                    };
                    matrix_path(*target, "adapter template", &adapter.template)?;
                    matrix_path(*target, "adapter destination", destination)?;
                    let destination = PathBuf::from(destination);
                    guard_destination(&mut origins, &destination, &adapter.template)?;
                    let source = project.path(&adapter.template);
                    let bytes = fs::read(&source)
                        .with_context(|| format!("reading {}", source.display()))?;
                    let source = fs::canonicalize(&source)
                        .with_context(|| format!("resolving {}", source.display()))?;
                    actions.insert(
                        destination,
                        Planned {
                            bytes,
                            source: Some(source),
                        },
                    );
                }
            }
            Layout::Global | Layout::SharedSkills => {
                let home = home.context("global install needs a home directory")?;
                let resolved = capability.skills.resolve_global(root, home);
                for (entry, path) in capability.skills.global().iter().zip(&resolved) {
                    matrix_skills_dir(*target, entry, true)?;
                    let relative = match layout {
                        Layout::Global => path.strip_prefix(root).ok(),
                        Layout::SharedSkills => (path.as_path() == root).then_some(Path::new("")),
                        Layout::Project => unreachable!(),
                    };
                    let Some(relative) = relative else {
                        continue;
                    };
                    for (name, bytes, source) in &skills {
                        let destination = relative.join(name).join("SKILL.md");
                        guard_destination(&mut origins, &destination, &format!("skills/{name}"))?;
                        actions.insert(
                            destination,
                            Planned {
                                bytes: bytes.clone(),
                                source: Some(source.clone()),
                            },
                        );
                    }
                }
                if layout == Layout::SharedSkills {
                    continue;
                }
                for adapter in &capability.adapters {
                    let Some(destination) = &adapter.global else {
                        continue;
                    };
                    matrix_path(*target, "adapter template", &adapter.template)?;
                    matrix_path(*target, "adapter destination", destination)?;
                    let destination = PathBuf::from(destination);
                    guard_destination(&mut origins, &destination, &adapter.template)?;
                    let source = project.path(&adapter.template);
                    let bytes = fs::read(&source)
                        .with_context(|| format!("reading {}", source.display()))?;
                    actions.insert(
                        destination,
                        Planned {
                            bytes: globalize(&bytes, root, capability),
                            source: None,
                        },
                    );
                }
            }
        }
    }

    if options.with_references && layout != Layout::SharedSkills {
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
                        let source = fs::canonicalize(entry.path())?;
                        actions.insert(
                            PathBuf::from("references").join(relative),
                            Planned {
                                bytes: fs::read(entry.path())?,
                                source: Some(source),
                            },
                        );
                    }
                }
                Some(domains) => {
                    // Copy only the selected domains and regenerate the
                    // manifests for exactly that scope: no manifest links to a
                    // snapshot that is not in the bundle.
                    let readme = references.join("README.md");
                    if readme.is_file() {
                        let source = fs::canonicalize(&readme)?;
                        actions.insert(
                            PathBuf::from("references/README.md"),
                            Planned {
                                bytes: fs::read(&readme)?,
                                source: Some(source),
                            },
                        );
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
                            let source = fs::canonicalize(entry.path())?;
                            actions.insert(
                                PathBuf::from("references").join(relative),
                                Planned {
                                    bytes: fs::read(entry.path())?,
                                    source: Some(source),
                                },
                            );
                        }
                    }
                    let manifests = crate::index::render_filtered(project, domains)?;
                    actions.insert(
                        PathBuf::from("references/INDEX.md"),
                        Planned {
                            bytes: manifests.index.into_bytes(),
                            source: None,
                        },
                    );
                    actions.insert(
                        PathBuf::from("references/llms.txt"),
                        Planned {
                            bytes: manifests.llms.into_bytes(),
                            source: None,
                        },
                    );
                    for (domain, summary) in manifests.summaries {
                        actions.insert(
                            PathBuf::from("references").join(domain).join("SUMMARY.md"),
                            Planned {
                                bytes: summary.into_bytes(),
                                source: None,
                            },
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

/// Rewrite project-relative pack paths in an adapter so a global install
/// points at the files actually installed under the CLI's config root.
fn globalize(bytes: &[u8], root: &Path, capability: &Capability) -> Vec<u8> {
    let root = root.display().to_string();
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    // The CLI namespace (".opencode", ".claude") is the first component of
    // the first `skills.project` entry: rewriting it makes project-relative
    // adapter paths resolve under the global root. Keep the CLI's own
    // namespace first in that list.
    if let Some(skills) = capability.skills.project().first()
        && let Some(namespace) = skills.split('/').next()
        && !namespace.is_empty()
    {
        text = text.replace(&format!("{namespace}/"), &format!("{root}/"));
    }
    text = text.replace(
        ".rust-super-skills/",
        &format!("{root}/.rust-super-skills/"),
    );
    text = text.replace("`references/", &format!("`{root}/references/"));
    text.into_bytes()
}

/// Apply `key: value` to `dest/config`, merging instead of overwriting.
fn merge_config_at(
    dest: &Path,
    config: &str,
    key: &str,
    value: &str,
    check: bool,
    report: &mut InstallReport,
) -> Result<()> {
    let path = dest.join(config);
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(err).with_context(|| format!("reading {}", path.display()));
        }
    };
    let merged = merge_yaml_key(existing.as_deref(), key, value)?;
    if existing.as_deref() == Some(merged.as_str()) {
        report.unchanged.push(config.to_string());
        return Ok(());
    }
    if check {
        report.missing.push(config.to_string());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, merged).with_context(|| format!("writing {}", path.display()))?;
    report.written.push(config.to_string());
    Ok(())
}

/// Reject an unsupported config or an unwritable file before install writes
/// anything else.
fn preflight_merge(dest: &Path, config: &str, key: &str, value: &str, check: bool) -> Result<()> {
    if check {
        return Ok(());
    }
    let path = dest.join(config);
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let merged = merge_yaml_key(existing.as_deref(), key, value)?;
    if existing.as_deref() == Some(merged.as_str()) {
        return Ok(());
    }
    if path.exists() {
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .with_context(|| {
                format!(
                    "cannot merge `{config}`: {} is not writable; make it writable or remove it",
                    path.display()
                )
            })?;
    }
    Ok(())
}

/// Settings file of a command hook for this layout: the project-relative path,
/// or the path under the CLI's global root. A target without a verified global
/// path is skipped rather than guessed.
fn hook_config(spec: &HookSpec, layout: Layout) -> Option<&str> {
    match layout {
        Layout::Project => spec.config.as_deref(),
        Layout::Global => spec.global_config.as_deref(),
        Layout::SharedSkills => None,
    }
}

/// Report or merge one target's prompt hook.
fn install_hook(
    dest: &Path,
    target: Target,
    spec: &HookSpec,
    options: &InstallOptions,
    layout: Layout,
    report: &mut InstallReport,
) -> Result<()> {
    if spec.is_plugin() {
        report.skipped.push(format!(
            "{}: hook is the plugin at {}; the adapter installs it, nothing to merge",
            target.label(),
            spec.config.as_deref().unwrap_or("-")
        ));
        return Ok(());
    }
    if !spec.is_command() {
        report.skipped.push(format!(
            "{}: hook mechanism unverified; skipped",
            target.label()
        ));
        return Ok(());
    }
    let Some(config) = hook_config(spec, layout) else {
        report.skipped.push(format!(
            "{}: no verified global hook config; use the project-local install",
            target.label()
        ));
        return Ok(());
    };
    let agent = spec
        .agent
        .as_deref()
        .context("command hook without an agent")?;
    let command = quote_argv(&hook_argv(dest, options.with_cli, agent));
    merge_hook_config_at(dest, config, spec, &command, options.check, report)
}

/// Reject an unparseable or unwritable hook settings file before install
/// writes anything else.
fn preflight_hook(
    dest: &Path,
    config: &str,
    spec: &HookSpec,
    options: &InstallOptions,
) -> Result<()> {
    if options.check {
        return Ok(());
    }
    let path = dest.join(config);
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let command = quote_argv(&hook_argv(
        dest,
        options.with_cli,
        spec.agent.as_deref().unwrap_or_default(),
    ));
    let mut merged = parse_hook_config(config, existing.as_deref())?;
    if let Err(err) = merge_hook_json(&mut merged, spec, &command) {
        return Err(err.context(format!("merging hooks into `{config}`")));
    }
    if existing
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .as_ref()
        == Some(&merged)
    {
        return Ok(());
    }
    if path.exists() {
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .with_context(|| {
                format!(
                    "cannot merge `{config}`: {} is not writable; make it writable or remove it",
                    path.display()
                )
            })?;
    }
    Ok(())
}

/// The argv a hook runs: the installed binary (absolute, `--with-cli`) or
/// `ruststack` from PATH, then the agent subcommand.
fn hook_argv(dest: &Path, with_cli: bool, agent: &str) -> Vec<String> {
    let binary = if with_cli {
        let path = dest.join(cli_bin_path());
        // Absolute: a hook may run from another working directory.
        std::path::absolute(&path)
            .unwrap_or(path)
            .display()
            .to_string()
    } else {
        "ruststack".to_string()
    };
    // The installed project has the portable skills tree but no pack
    // checkout: point the hook at it so it does not need SKILL.md or
    // sources/sources.toml at the project root.
    let skills = dest.join(".rust-super-skills/skills");
    let skills_root = std::path::absolute(&skills).unwrap_or(skills);
    vec![
        binary,
        "hook".to_string(),
        agent.to_string(),
        "--skills-root".to_string(),
        skills_root.display().to_string(),
    ]
}

/// The installed hook must be executable: the binary shipped by `--with-cli`
/// or one already on PATH. Refuse to write a hook that would exit 127.
fn ensure_hook_binary(options: &InstallOptions, path: Option<&std::ffi::OsStr>) -> Result<()> {
    if options.with_cli || ruststack_on_path(path).is_some() {
        return Ok(());
    }
    bail!(
        "install --hooks needs an executable `ruststack`: pass --with-cli to ship it, or put ruststack on PATH"
    )
}

/// Locate `ruststack` in a PATH value. Split from the process environment so
/// it is testable without mutating it.
fn ruststack_on_path(path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let name = format!("ruststack{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path?)
        .map(|dir| dir.join(&name))
        .find(|candidate| is_executable(candidate))
}

/// Serialize an argv into the single command string hosts execute. The argv
/// is never concatenated raw: every argument is quoted for the platform shell
/// the host runs it with.
fn quote_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quote_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_arg(arg: &str) -> String {
    quote_arg_for(arg, cfg!(windows))
}

/// Quote one argv element for the shell the host runs the command with.
/// Pure so both platforms are testable from any host.
fn quote_arg_for(arg: &str, windows: bool) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | ':' | '=' | '@' | '+')
        });
    if plain {
        return arg.to_string();
    }
    if windows {
        quote_windows(arg)
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Windows command-line quoting: wrap in double quotes and double every
/// backslash that precedes a quote or the closing quote, following the
/// CommandLineToArgvW rules, so `C:\Users\John Doe` survives argv parsing.
/// (cmd still expands `%VAR%` inside quotes; that is documented, not guessed.)
fn quote_windows(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for character in arg.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(other);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Parse a hook settings file into a JSON object. Missing or empty files are
/// an empty object; anything else invalid is an actionable error.
fn parse_hook_config(config: &str, text: Option<&str>) -> Result<serde_json::Value> {
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return Ok(serde_json::json!({}));
    };
    let value: serde_json::Value = serde_json::from_str(text).with_context(|| {
        format!("cannot merge hooks into `{config}`: invalid JSON; fix it by hand")
    })?;
    if !value.is_object() {
        bail!("cannot merge hooks into `{config}`: the file must contain a JSON object");
    }
    Ok(value)
}

/// Merge our hook into `config` without removing any user key. `--check`
/// reports a missing entry instead of writing.
fn merge_hook_config_at(
    dest: &Path,
    config: &str,
    spec: &HookSpec,
    command: &str,
    check: bool,
    report: &mut InstallReport,
) -> Result<()> {
    let path = dest.join(config);
    let existing_text = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let existing = match existing_text.as_deref() {
        Some(text) if !text.trim().is_empty() => {
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(value) if value.is_object() => value,
                Ok(_) => {
                    if check {
                        report
                            .conflicts
                            .push(format!("{config} (not a JSON object)"));
                        return Ok(());
                    }
                    bail!(
                        "cannot merge hooks into `{config}`: the file must contain a JSON object"
                    );
                }
                Err(err) => {
                    if check {
                        report
                            .conflicts
                            .push(format!("{config} (invalid JSON: {err})"));
                        return Ok(());
                    }
                    bail!(
                        "cannot merge hooks into `{config}`: invalid JSON ({err}); fix it by hand"
                    );
                }
            }
        }
        _ => serde_json::json!({}),
    };
    let mut merged = existing.clone();
    if let Err(err) = merge_hook_json(&mut merged, spec, command) {
        if check {
            report.conflicts.push(format!("{config} ({err})"));
            return Ok(());
        }
        return Err(err.context(format!("merging hooks into `{config}`")));
    }
    if merged == existing {
        report.unchanged.push(config.to_string());
        return Ok(());
    }
    if check {
        report.missing.push(config.to_string());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(&merged)?;
    bytes.push(b'\n');
    fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    report.written.push(config.to_string());
    Ok(())
}

/// Add `hooks.<event>` with our command, preserving every other event,
/// group and key. A previous entry of ours is replaced, never duplicated.
fn merge_hook_json(root: &mut serde_json::Value, spec: &HookSpec, command: &str) -> Result<()> {
    let event = spec
        .event
        .as_deref()
        .context("command hook without an event")?;
    let agent = spec
        .agent
        .as_deref()
        .context("command hook without an agent")?;
    let root = root
        .as_object_mut()
        .context("hook config must be a JSON object")?;
    let hooks = root.entry("hooks").or_insert_with(|| serde_json::json!({}));
    let hooks = hooks
        .as_object_mut()
        .context("`hooks` must be a JSON object")?;
    let groups = hooks.entry(event).or_insert_with(|| serde_json::json!([]));
    let groups = groups
        .as_array_mut()
        .with_context(|| format!("`hooks.{event}` must be a JSON array"))?;

    // Drop a previous entry of ours (whatever binary path it used) so a
    // re-run with different flags replaces it instead of duplicating.
    let mut emptied = Vec::new();
    for (index, group) in groups.iter_mut().enumerate() {
        let Some(entries) = group
            .get_mut("hooks")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        let before = entries.len();
        entries.retain(|entry| {
            entry
                .get("command")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|command| !is_our_hook(command, agent))
        });
        if before > 0 && entries.is_empty() {
            emptied.push(index);
        }
    }
    for index in emptied.into_iter().rev() {
        groups.remove(index);
    }

    let mut entry = serde_json::json!({ "type": "command", "command": command });
    if let Some(name) = &spec.name {
        entry["name"] = serde_json::Value::String(name.clone());
    }
    let mut group = serde_json::json!({ "hooks": [entry] });
    if let Some(matcher) = &spec.matcher {
        group["matcher"] = serde_json::Value::String(matcher.clone());
    }
    groups.push(group);
    Ok(())
}

/// Split a command string into words, honoring single and double quotes (the
/// quoting `quote_argv` emits).
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(character) = chars.next() {
        match quote {
            Some(open) if character == open => quote = None,
            // Inside double quotes a backslash is literal except before a
            // quote or another backslash (CommandLineToArgvW rules), so a
            // Windows path like C:\Users is not mangled.
            Some('"') if character == '\\' => match chars.next() {
                Some('"') => current.push('"'),
                Some('\\') => current.push('\\'),
                Some(next) => {
                    current.push('\\');
                    current.push(next);
                }
                None => current.push('\\'),
            },
            Some(_) => current.push(character),
            None if character == '\'' || character == '"' => quote = Some(character),
            // POSIX backslash outside quotes escapes the next character.
            None if character == '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            None if character.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            None => current.push(character),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// True when a command runs `ruststack hook <agent>`, whatever binary path
/// or quoting it uses.
fn is_our_hook(command: &str, agent: &str) -> bool {
    let words = shell_words(command);
    words.windows(3).any(|window| {
        // Host-independent: a Windows path is recognized on any platform.
        let binary = window[0].rsplit(['/', '\\']).next().unwrap_or("");
        let binary = binary.strip_suffix(".exe").unwrap_or(binary);
        binary == "ruststack" && window[1] == "hook" && window[2] == agent
    })
}

/// Merge `key: value` into a YAML config without rewriting it.
///
/// The file is treated as text so comments, ordering and unrelated keys are
/// preserved. Supported existing values for `key`: a scalar, a flow list
/// (single or multi-line) and a block list (consistent indentation, including
/// column 0). Mappings, block scalars, anchors/tags and duplicate keys are
/// rejected with an actionable error. The transformed file is re-parsed and
/// must contain `value` before it is returned.
fn merge_yaml_key(existing: Option<&str>, key: &str, value: &str) -> Result<String> {
    let Some(text) = existing else {
        return Ok(format!("{key}: {value}\n"));
    };
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if text.trim().is_empty() {
        return Ok(format!("{key}: {value}{newline}"));
    }
    let mut lines = split_lines(text);
    if text.ends_with('\n') {
        lines.pop();
    }
    let keys = find_key_lines(&lines, key);
    if keys.len() > 1 {
        bail!("`{key}` is declared more than once in the config; merge it by hand");
    }
    let merged = if keys.is_empty() {
        lines.push(format!("{key}: {value}"));
        join_yaml(lines, newline)
    } else {
        let section = parse_read(&lines, key)?;
        if section.contains(value) {
            return Ok(text.to_string());
        }
        section.merge(&mut lines, key, value)?;
        join_yaml(lines, newline)
    };
    // Never report success without verifying the transformed section.
    let section = parse_read(&split_lines(&merged), key)?;
    if !section.contains(value) {
        bail!(
            "merging `{key}: {value}` did not produce a readable entry; refusing to write the config"
        );
    }
    Ok(merged)
}

/// Lines without line endings (`\r` is stripped, `\n` is the separator).
fn split_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

fn find_key_lines(lines: &[String], key: &str) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            if line.starts_with(' ') || line.starts_with('\t') {
                return None;
            }
            line.strip_prefix(key)?.trim_start().strip_prefix(':')?;
            Some(index)
        })
        .collect()
}

/// One parsed `key:` section of a YAML document.
struct ReadSection {
    key_line: usize,
    comment: String,
    kind: ReadKind,
}

enum ReadKind {
    Scalar(String),
    Flow(FlowList),
    Block(BlockList),
    Empty,
}

struct FlowList {
    open_line: usize,
    open_col: usize,
    close_line: usize,
    close_col: usize,
    items: Vec<String>,
}

struct BlockList {
    indent: Option<usize>,
    items: Vec<String>,
    last_item: Option<usize>,
}

impl ReadSection {
    fn contains(&self, value: &str) -> bool {
        match &self.kind {
            ReadKind::Scalar(scalar) => yaml_scalar_eq(scalar, value),
            ReadKind::Flow(flow) => flow.items.iter().any(|item| yaml_scalar_eq(item, value)),
            ReadKind::Block(block) => block.items.iter().any(|item| yaml_scalar_eq(item, value)),
            ReadKind::Empty => false,
        }
    }

    fn merge(&self, lines: &mut Vec<String>, key: &str, value: &str) -> Result<()> {
        match &self.kind {
            ReadKind::Scalar(scalar) => {
                lines[self.key_line] = format!("{key}:{}", self.comment);
                lines.insert(self.key_line + 1, format!("  - {scalar}"));
                lines.insert(self.key_line + 2, format!("  - {value}"));
            }
            ReadKind::Flow(flow) => flow.merge(lines, value)?,
            ReadKind::Block(block) => {
                let indent = " ".repeat(block.indent.unwrap_or(2));
                let insert = block.last_item.map_or(self.key_line + 1, |last| last + 1);
                lines.insert(insert, format!("{indent}- {value}"));
            }
            ReadKind::Empty => {
                lines.insert(self.key_line + 1, format!("  - {value}"));
            }
        }
        Ok(())
    }
}

impl FlowList {
    fn merge(&self, lines: &mut [String], value: &str) -> Result<()> {
        // Insert right after the last significant character before `]`, so
        // multi-line lists keep their layout.
        for line in (self.open_line..=self.close_line).rev() {
            let text = &lines[line];
            let start = if line == self.open_line {
                self.open_col + 1
            } else {
                0
            };
            let end = if line == self.close_line {
                self.close_col
            } else {
                text.len()
            };
            if start >= end {
                continue;
            }
            for (offset, character) in text[start..end].char_indices().rev() {
                if character.is_whitespace() {
                    continue;
                }
                let col = start + offset;
                let (at, insert) = match character {
                    '[' => (col + 1, value.to_string()),
                    ',' => (col + 1, format!(" {value}")),
                    _ => (col + character.len_utf8(), format!(", {value}")),
                };
                lines[line].insert_str(at, &insert);
                return Ok(());
            }
        }
        // `[` immediately followed by `]`: insert right after the bracket.
        lines[self.open_line].insert_str(self.open_col + 1, value);
        Ok(())
    }
}

fn parse_read(lines: &[String], key: &str) -> Result<ReadSection> {
    let keys = find_key_lines(lines, key);
    if keys.len() > 1 {
        bail!("`{key}` is declared more than once in the config; merge it by hand");
    }
    let Some(key_line) = keys.first().copied() else {
        bail!("`{key}` is missing from the config");
    };
    let raw = lines[key_line]
        .strip_prefix(key)
        .unwrap_or("")
        .trim_start()
        .strip_prefix(':')
        .unwrap_or("")
        .trim();
    let (value_part, comment) = split_inline_comment(raw);
    let comment = comment.map(|text| format!(" {text}")).unwrap_or_default();
    let value_part = value_part.trim();

    if matches!(value_part.chars().next(), Some('&' | '!' | '*')) {
        bail!(
            "`{key}` uses a YAML anchor, tag or alias, which the merge does not support; edit it by hand"
        );
    }
    if matches!(value_part.chars().next(), Some('|' | '>')) {
        bail!("`{key}` is a block scalar, which the merge does not support; edit it by hand");
    }
    if value_part.starts_with('[') {
        let flow = parse_flow(lines, key_line)?;
        for item in &flow.items {
            validate_item(key, item)?;
        }
        return Ok(ReadSection {
            key_line,
            comment,
            kind: ReadKind::Flow(flow),
        });
    }
    if !value_part.is_empty() {
        validate_item(key, value_part)?;
        return Ok(ReadSection {
            key_line,
            comment,
            kind: ReadKind::Scalar(value_part.to_string()),
        });
    }

    // Empty value: an indentless block sequence is valid YAML, so accept any
    // consistent indentation (including column 0).
    let first = lines
        .iter()
        .enumerate()
        .skip(key_line + 1)
        .find(|(_, line)| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .map(|(index, _)| index);
    let Some(first) = first else {
        return Ok(ReadSection {
            key_line,
            comment,
            kind: ReadKind::Empty,
        });
    };
    let first_line = &lines[first];
    let first_trimmed = first_line.trim_start();
    if !(first_trimmed.starts_with("- ") || first_trimmed == "-") {
        // A non-indented sibling key means `read` is null: `read:` followed
        // by `model: x` must not be mistaken for a mapping under read.
        if first_line.len() == first_trimmed.len() {
            return Ok(ReadSection {
                key_line,
                comment,
                kind: ReadKind::Empty,
            });
        }
        if first_trimmed.contains(':') {
            bail!("`{key}` is a YAML mapping, which the merge does not support; edit it by hand");
        }
        bail!("`{key}` has an unsupported YAML value; edit it by hand");
    }
    let indent = first_line.len() - first_trimmed.len();
    let mut items = Vec::new();
    let mut last_item = None;
    for (index, line) in lines.iter().enumerate().skip(first) {
        if line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        let line_indent = line.len() - trimmed.len();
        if line_indent < indent {
            break;
        }
        if line_indent > indent {
            bail!(
                "`{key}` item at line {} has nested content, which the merge does not support; edit it by hand",
                index + 1
            );
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            validate_item(key, item)?;
            items.push(item.to_string());
            last_item = Some(index);
        } else if trimmed == "-" {
            items.push(String::new());
            last_item = Some(index);
        } else {
            break;
        }
    }
    Ok(ReadSection {
        key_line,
        comment,
        kind: ReadKind::Block(BlockList {
            indent: Some(indent),
            items,
            last_item,
        }),
    })
}

fn parse_flow(lines: &[String], key_line: usize) -> Result<FlowList> {
    let open_col = lines[key_line]
        .find('[')
        .ok_or_else(|| anyhow::anyhow!("internal: no flow list to parse"))?;
    let mut inner = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (line_index, text) in lines.iter().enumerate().skip(key_line) {
        let start = if line_index == key_line {
            open_col + 1
        } else {
            0
        };
        for (offset, character) in text[start..].char_indices() {
            let col = start + offset;
            match (quote, character) {
                (Some(open), close) if open == close => {
                    quote = None;
                    inner.push(character);
                }
                (Some(_), _) => inner.push(character),
                (None, '"' | '\'') => {
                    quote = Some(character);
                    inner.push(character);
                }
                (None, '[' | '{') => {
                    depth += 1;
                    inner.push(character);
                }
                (None, ']') if depth == 0 => {
                    return Ok(FlowList {
                        open_line: key_line,
                        open_col,
                        close_line: line_index,
                        close_col: col,
                        items: split_flow_items(&inner)?,
                    });
                }
                (None, ']' | '}') => {
                    depth = depth.saturating_sub(1);
                    inner.push(character);
                }
                (None, '#')
                    if col == start
                        || text[..col].chars().last().is_some_and(char::is_whitespace) =>
                {
                    bail!(
                        "comments inside a flow `read` list are not supported; edit the config by hand"
                    );
                }
                (None, _) => inner.push(character),
            }
        }
        inner.push('\n');
    }
    bail!("`read` flow list has no closing `]`; fix the config by hand")
}

fn split_flow_items(inner: &str) -> Result<Vec<String>> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for character in inner.chars() {
        match (quote, character) {
            (Some(open), close) if open == close => {
                quote = None;
                current.push(character);
            }
            (Some(_), _) => current.push(character),
            (None, '"' | '\'') => {
                quote = Some(character);
                current.push(character);
            }
            (None, '[' | '{') => {
                depth += 1;
                current.push(character);
            }
            (None, ']' | '}') => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            (None, ',') if depth == 0 => {
                let item = current.trim();
                if !item.is_empty() {
                    items.push(item.to_string());
                }
                current.clear();
            }
            (None, _) => current.push(character),
        }
    }
    if quote.is_some() {
        bail!("unterminated quote in a flow `read` list");
    }
    let item = current.trim();
    if !item.is_empty() {
        items.push(item.to_string());
    }
    Ok(items)
}

/// Only plain scalars are supported as `read` items: anything that would
/// change the YAML shape (mapping, block scalar, anchor, nested collection)
/// is rejected before a merge touches the file.
fn validate_item(key: &str, item: &str) -> Result<()> {
    let item = item.trim();
    if item.is_empty() {
        return Ok(());
    }
    let first = item.chars().next().unwrap_or_default();
    if matches!(first, '&' | '!' | '*' | '|' | '>' | '[' | '{')
        || item == "-"
        || item.starts_with("- ")
    {
        bail!(
            "`{key}` contains a non-scalar item `{item}`, which the merge does not support; edit it by hand"
        );
    }
    if is_mapping(item) {
        bail!(
            "`{key}` contains a mapping item `{item}`, which the merge does not support; edit it by hand"
        );
    }
    Ok(())
}

/// A top-level `:` (outside quotes and nested collections) followed by
/// whitespace or the end of the line: the item is a YAML mapping.
fn is_mapping(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut quote = None;
    let mut depth = 0usize;
    for (index, character) in chars.iter().copied().enumerate() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), close) if open == close => quote = None,
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth = depth.saturating_sub(1),
            (None, ':') if depth == 0 => {
                let next = chars.get(index + 1).copied();
                if next.is_none() || next.is_some_and(char::is_whitespace) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
fn yaml_scalar_eq(raw: &str, value: &str) -> bool {
    let (raw, _) = split_inline_comment(raw.trim());
    let raw = raw.trim();
    let unquoted = raw
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .or_else(|| {
            raw.strip_prefix('\'')
                .and_then(|text| text.strip_suffix('\''))
        })
        .unwrap_or(raw);
    unquoted.trim() == value
}

fn split_inline_comment(value: &str) -> (&str, Option<&str>) {
    let mut quote = None;
    for (index, character) in value.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), close) if open == close => quote = None,
            (None, '#')
                if index == 0
                    || value[..index]
                        .chars()
                        .last()
                        .is_some_and(char::is_whitespace) =>
            {
                return (value[..index].trim_end(), Some(value[index..].trim_end()));
            }
            _ => {}
        }
    }
    (value.trim_end(), None)
}

fn join_yaml(lines: Vec<String>, newline: &str) -> String {
    let mut out = lines.join(newline);
    out.push_str(newline);
    out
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
    for skipped in &report.skipped {
        out.push_str(&format!("  [skipped]  {skipped}\n"));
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
            hooks: false,
            references_for: Vec::new(),
            link: false,
            max_bundle_bytes: None,
        }
    }

    /// Adapter content mixes the platform separator with the `/` used in pack
    /// paths, so normalize both sides before comparing.
    fn slashed(text: &str) -> String {
        text.replace('\\', "/")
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
            ".opencode/plugins/rust-super-skills/index.js",
            ".opencode/command/rust-sync.md",
            ".claude/commands/rust-sync.md",
            ".rules",
            ".windsurf/rules/rust-super-skills.md",
            ".continue/rules/rust-super-skills.md",
            "CONVENTIONS.md",
            ".aider.conf.yml",
            ".rust-super-skills/skills/rust-core/SKILL.md",
            ".agents/skills/rust-core/SKILL.md",
            ".opencode/skills/rust-core/SKILL.md",
            ".claude/skills/rust-core/SKILL.md",
            ".gemini/skills/rust-core/SKILL.md",
            ".github/skills/rust-core/SKILL.md",
            ".cursor/skills/rust-core/SKILL.md",
            ".devin/skills/rust-core/SKILL.md",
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

    #[test]
    fn global_paths_match_the_documented_table() {
        let capabilities =
            Capabilities::parse(include_str!("../../../adapters/capabilities.toml")).unwrap();
        let home = PathBuf::from("/home/demo");
        let env = GlobalEnv {
            home: home.clone(),
            ..GlobalEnv::default()
        };
        assert_eq!(
            global_root(Target::Opencode, &capabilities, &env).unwrap(),
            home.join(".config/opencode")
        );
        assert_eq!(
            global_root(Target::Claude, &capabilities, &env).unwrap(),
            home.join(".claude")
        );
        assert_eq!(
            global_root(Target::Codex, &capabilities, &env).unwrap(),
            home.join(".codex")
        );
        assert_eq!(
            global_root(Target::Gemini, &capabilities, &env).unwrap(),
            home.join(".gemini")
        );
        // Cursor has no verified global instructions path.
        assert_eq!(global_root(Target::Cursor, &capabilities, &env), None);
        assert_eq!(
            global_root(Target::Copilot, &capabilities, &env).unwrap(),
            home.join(".copilot")
        );
        assert_eq!(global_root(Target::All, &capabilities, &env), None);

        // Environment overrides win over the defaults.
        let overrides = GlobalEnv {
            home: home.clone(),
            vars: BTreeMap::from([
                ("XDG_CONFIG_HOME".to_string(), PathBuf::from("/xdg")),
                ("CLAUDE_CONFIG_DIR".to_string(), PathBuf::from("/claude")),
                ("CODEX_HOME".to_string(), PathBuf::from("/codex")),
                ("COPILOT_HOME".to_string(), PathBuf::from("/copilot")),
            ]),
        };
        assert_eq!(
            global_root(Target::Opencode, &capabilities, &overrides).unwrap(),
            PathBuf::from("/xdg/opencode")
        );
        assert_eq!(
            global_root(Target::Claude, &capabilities, &overrides).unwrap(),
            PathBuf::from("/claude")
        );
        assert_eq!(
            global_root(Target::Codex, &capabilities, &overrides).unwrap(),
            PathBuf::from("/codex")
        );
        assert_eq!(
            global_root(Target::Copilot, &capabilities, &overrides).unwrap(),
            PathBuf::from("/copilot")
        );
    }

    #[test]
    fn global_install_writes_each_cli_root_and_check_passes() {
        let fixture = project_with_sources(Vec::new());
        let home = tempfile::tempdir().unwrap();
        let env = GlobalEnv {
            home: home.path().to_path_buf(),
            ..GlobalEnv::default()
        };
        let mut opts = options(Target::all().to_vec(), false, false);

        let reports = install_global(&fixture.project, &opts, &env).unwrap();
        // Eleven CLI roots plus the shared ~/.agents/skills root.
        assert_eq!(reports.len(), 12);
        assert!(reports.iter().all(InstallReport::ok));
        // Cursor is requested by `all` but has no verified global path.
        let cursor = reports
            .iter()
            .find(|report| report.dest == "cursor")
            .unwrap();
        assert_eq!(cursor.skipped.len(), 1);
        assert!(cursor.skipped[0].contains("no verified global"));
        assert_eq!(
            reports
                .iter()
                .filter(|report| report.skipped.is_empty())
                .count(),
            6
        );
        // Codex's user skills live outside ~/.codex: the shared root is
        // installed once, without a manifest that would fight other targets.
        let shared = home.path().join(".agents/skills");
        assert!(
            reports
                .iter()
                .any(|report| report.dest == shared.display().to_string())
        );
        assert!(!home.path().join(".agents/.rust-super-skills").exists());
        // Codex does not read ~/.codex/skills.
        assert!(!home.path().join(".codex/skills").exists());

        for file in [
            ".config/opencode/AGENTS.md",
            ".config/opencode/skills/rust-core/SKILL.md",
            ".claude/CLAUDE.md",
            ".claude/skills/rust-core/SKILL.md",
            ".codex/AGENTS.md",
            ".codex/.rust-super-skills/skills/rust-core/SKILL.md",
            ".agents/skills/rust-core/SKILL.md",
            ".gemini/GEMINI.md",
            ".gemini/skills/rust-core/SKILL.md",
            ".copilot/copilot-instructions.md",
            ".copilot/skills/rust-core/SKILL.md",
            ".claude/.rust-super-skills/manifest.json",
            ".codex/.rust-super-skills/manifest.json",
        ] {
            assert!(home.path().join(file).is_file(), "missing {file}");
        }

        // Every root carries its own manifest naming a single target.
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(home.path().join(".claude/.rust-super-skills/manifest.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["targets"], serde_json::json!(["claude"]));

        // --check verifies every root.
        opts.check = true;
        let reports = install_global(&fixture.project, &opts, &env).unwrap();
        assert!(reports.iter().all(InstallReport::ok), "{reports:?}");
    }

    #[test]
    fn global_install_rewrites_adapter_paths_to_the_cli_root() {
        let fixture = project_with_sources(Vec::new());
        // The fixture adapters are minimal; use content with pack paths.
        fs::write(
            fixture.project.path("adapters/CLAUDE.md"),
            "- Skills: `.claude/skills/<name>/SKILL.md` and `.rust-super-skills/skills/<name>/SKILL.md`\n- Snapshot: `references/INDEX.md`\n",
        )
        .unwrap();
        fs::write(
            fixture.project.path("adapters/AGENTS.md"),
            "- OpenCode: `.opencode/skills/`\n- Tree: `.rust-super-skills/skills/`\n",
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let env = GlobalEnv {
            home: home.path().to_path_buf(),
            ..GlobalEnv::default()
        };
        let opts = options(vec![Target::Claude, Target::Opencode], false, false);
        install_global(&fixture.project, &opts, &env).unwrap();

        let claude_root = home.path().join(".claude");
        let claude = fs::read_to_string(claude_root.join("CLAUDE.md")).unwrap();
        let claude_root = slashed(&claude_root.display().to_string());
        assert!(
            slashed(&claude).contains(&format!("{claude_root}/skills/")),
            "{claude}"
        );
        assert!(
            slashed(&claude).contains(&format!("{claude_root}/.rust-super-skills/")),
            "{claude}"
        );
        assert!(
            slashed(&claude).contains(&format!("{claude_root}/references/")),
            "{claude}"
        );

        let opencode_root = home.path().join(".config/opencode");
        let agents = fs::read_to_string(opencode_root.join("AGENTS.md")).unwrap();
        let opencode_root = slashed(&opencode_root.display().to_string());
        assert!(
            slashed(&agents).contains(&format!("{opencode_root}/skills/")),
            "{agents}"
        );
        assert!(
            slashed(&agents).contains(&format!("{opencode_root}/.rust-super-skills/")),
            "{agents}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn link_install_creates_symlinks_and_check_detects_broken_links() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.link = true;

        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok(), "{:?}", report.conflicts);
        let link = dest.path().join("CLAUDE.md");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&link).unwrap(), "# Rust Super Skills\n");

        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dest.path().join(MANIFEST_PATH)).unwrap())
                .unwrap();
        assert_eq!(manifest["link"], true);

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(check.ok(), "{:?}", check.conflicts);

        // A dangling link is reported as broken and healed without --force.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(dest.path().join("missing"), &link).unwrap();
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
                .any(|item| item.contains("broken link")),
            "{:?}",
            check.conflicts
        );
        let healed = install(&fixture.project, &opts).unwrap();
        assert!(healed.ok(), "{:?}", healed.conflicts);
        assert!(fs::read_to_string(&link).is_ok());

        // A link to an existing but different file needs --force.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(fixture.project.router_path(), &link).unwrap();
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(
            check
                .conflicts
                .iter()
                .any(|item| item.contains("link target differs")),
            "{:?}",
            check.conflicts
        );
        let refused = install(&fixture.project, &opts).unwrap();
        assert!(!refused.ok());
        let forced = install(
            &fixture.project,
            &InstallOptions {
                force: true,
                ..opts
            },
        )
        .unwrap();
        assert!(forced.ok(), "{:?}", forced.conflicts);
        assert_eq!(fs::read_to_string(&link).unwrap(), "# Rust Super Skills\n");
    }

    #[cfg(unix)]
    #[test]
    fn link_install_converts_copies_and_requires_force_on_drift() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();

        // Plain copy install first.
        install(&fixture.project, &opts).unwrap();
        let path = dest.path().join("CLAUDE.md");
        assert!(
            !fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // Switching to --link rewrites the manifest, so it needs --force; the
        // identical file itself is converted into a symlink.
        let linked = install(
            &fixture.project,
            &InstallOptions {
                link: true,
                force: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(linked.ok(), "{:?}", linked.conflicts);
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // Drifted content is not replaced without --force.
        fs::remove_file(&path).unwrap();
        fs::write(&path, "changed").unwrap();
        let report = install(
            &fixture.project,
            &InstallOptions {
                link: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(!report.ok());
        assert_eq!(report.conflicts, vec!["CLAUDE.md".to_string()]);

        let forced = install(
            &fixture.project,
            &InstallOptions {
                link: true,
                force: true,
                ..opts
            },
        )
        .unwrap();
        assert!(forced.ok());
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[cfg(unix)]
    #[test]
    fn link_check_rejects_regular_files() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        install(&fixture.project, &opts).unwrap();

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                link: true,
                ..opts
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert!(
            check
                .conflicts
                .iter()
                .any(|item| item.ends_with("(not a symlink)")),
            "{:?}",
            check.conflicts
        );
    }

    #[cfg(unix)]
    #[test]
    fn link_install_links_references() {
        let fixture = project_with_sources(Vec::new());
        let references = fixture.project.references_dir().join("core/demo");
        fs::create_dir_all(&references).unwrap();
        fs::write(references.join("doc.md"), "hello").unwrap();
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.link = true;
        opts.with_references = true;

        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok(), "{:?}", report.conflicts);
        let path = dest.path().join("references/core/demo/doc.md");
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
        )
        .unwrap();
        assert!(check.ok(), "{:?}", check.conflicts);
    }

    #[cfg(unix)]
    #[test]
    fn copy_install_replaces_symlinks() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.link = true;
        install(&fixture.project, &opts).unwrap();
        let path = dest.path().join("CLAUDE.md");
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // Copy-mode --check rejects the link instead of following it.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                link: false,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert!(
            check
                .conflicts
                .iter()
                .any(|item| item.contains("(symlink)")),
            "{:?}",
            check.conflicts
        );

        // A forced copy install turns the links back into regular files.
        let copied = install(
            &fixture.project,
            &InstallOptions {
                link: false,
                force: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(copied.ok(), "{:?}", copied.conflicts);
        assert!(
            !fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                link: false,
                ..opts
            },
        )
        .unwrap();
        assert!(check.ok(), "{:?}", check.conflicts);
    }

    #[test]
    fn install_refuses_conflicting_normalized_destinations() {
        let fixture = project_with_sources(Vec::new());
        let path = fixture.project.path(CAPABILITIES_PATH);
        // "./AGENTS.md" is the same file as OpenCode's "AGENTS.md" but comes
        // from a different template: install must refuse it on its own.
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace(r#"project = "CLAUDE.md""#, r#"project = "./AGENTS.md""#);
        fs::write(&path, text).unwrap();

        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(Target::all().to_vec(), false, true);
        opts.dest = dest.path().to_path_buf();
        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("install conflict"), "{err}");
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            0,
            "a rejected install must not write anything"
        );
    }

    /// Parsed `read` entries of a config, for structural assertions.
    fn read_items(text: &str) -> Vec<String> {
        let section = parse_read(&split_lines(text), "read").unwrap();
        match section.kind {
            ReadKind::Scalar(value) => vec![value],
            ReadKind::Flow(flow) => flow.items,
            ReadKind::Block(block) => block.items,
            ReadKind::Empty => Vec::new(),
        }
    }

    #[test]
    fn merge_yaml_key_is_idempotent_and_preserves_the_file() {
        // A missing file gets the minimal config.
        assert_eq!(
            merge_yaml_key(None, "read", "CONVENTIONS.md").unwrap(),
            "read: CONVENTIONS.md\n"
        );

        // Other keys and comments are kept; the entry is appended.
        let input = "# my config\nmodel: gpt\n";
        let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
        assert_eq!(merged, "# my config\nmodel: gpt\nread: CONVENTIONS.md\n");
        assert_eq!(
            merge_yaml_key(Some(&merged), "read", "CONVENTIONS.md").unwrap(),
            merged,
            "second run must be a no-op"
        );

        // A scalar is extended into a list, keeping the old value and comment.
        let input = "read: other.md # docs\n";
        let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
        assert_eq!(merged, "read: # docs\n  - other.md\n  - CONVENTIONS.md\n");
        assert_eq!(
            merge_yaml_key(Some(&merged), "read", "CONVENTIONS.md").unwrap(),
            merged
        );

        // A block list keeps its indentation and comments.
        let input = "read:\n    # docs\n    - other.md\nmodel: x\n";
        let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
        assert_eq!(
            merged,
            "read:\n    # docs\n    - other.md\n    - CONVENTIONS.md\nmodel: x\n"
        );

        // A flow list is extended in place.
        assert_eq!(
            merge_yaml_key(Some("read: [a.md, b.md]\n"), "read", "CONVENTIONS.md").unwrap(),
            "read: [a.md, b.md, CONVENTIONS.md]\n"
        );

        // Quoted entries already count as present.
        for input in [
            "read: 'CONVENTIONS.md'\n",
            "read:\n  - \"CONVENTIONS.md\"\n",
        ] {
            assert_eq!(
                merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap(),
                input
            );
        }

        // An empty list value becomes a block item.
        assert_eq!(
            merge_yaml_key(Some("read:\n"), "read", "CONVENTIONS.md").unwrap(),
            "read:\n  - CONVENTIONS.md\n"
        );

        // CRLF files keep their line endings.
        assert_eq!(
            merge_yaml_key(Some("model: gpt\r\n"), "read", "CONVENTIONS.md").unwrap(),
            "model: gpt\r\nread: CONVENTIONS.md\r\n"
        );
    }

    // D1: a multi-line flow list must be extended (and verified), not
    // silently accepted by --check.
    #[test]
    fn merge_extends_a_multiline_flow_list() {
        for input in ["read: [\n  docs/a.md,\n]\n", "read: [\n  docs/a.md\n]\n"] {
            let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
            let items = read_items(&merged);
            assert!(items.iter().any(|item| item == "docs/a.md"), "{merged}");
            assert!(
                items.iter().any(|item| item == "CONVENTIONS.md"),
                "{merged}"
            );
            assert_eq!(
                merge_yaml_key(Some(&merged), "read", "CONVENTIONS.md").unwrap(),
                merged
            );
        }
        assert_eq!(
            merge_yaml_key(Some("read: [\n  docs/a.md,\n]\n"), "read", "CONVENTIONS.md").unwrap(),
            "read: [\n  docs/a.md, CONVENTIONS.md\n]\n"
        );
    }

    // D2: yaml.dump (Python) emits indentless block sequences.
    #[test]
    fn merge_extends_an_indentless_block_list() {
        let input = "read:\n- a.md\n- b.md\nmodel: x\n";
        let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
        assert_eq!(
            merged,
            "read:\n- a.md\n- b.md\n- CONVENTIONS.md\nmodel: x\n"
        );
        assert_eq!(read_items(&merged), vec!["a.md", "b.md", "CONVENTIONS.md"]);
    }

    // D3: mappings and block scalars are rejected, never corrupted.
    #[test]
    fn merge_rejects_mappings_and_block_scalars() {
        for (input, expected) in [
            ("read:\n  a: b\n", "mapping"),
            ("read: |\n  a\n", "block scalar"),
            ("read: >-\n  a\n", "block scalar"),
        ] {
            let err = merge_yaml_key(Some(input), "read", "CONVENTIONS.md")
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{input}: {err}");
        }
    }

    // D4: anchors, tags and aliases change the semantics.
    #[test]
    fn merge_rejects_anchors_tags_and_aliases() {
        for input in ["read: &docs [a]\n", "read: !docs [a]\n", "read: *docs\n"] {
            let err = merge_yaml_key(Some(input), "read", "CONVENTIONS.md")
                .unwrap_err()
                .to_string();
            assert!(err.contains("anchor, tag or alias"), "{input}: {err}");
        }
    }

    // Duplicate keys are ambiguous, so they are an error too.
    #[test]
    fn merge_rejects_duplicate_read_keys() {
        let err = merge_yaml_key(Some("read: a\nread: b\n"), "read", "CONVENTIONS.md")
            .unwrap_err()
            .to_string();
        assert!(err.contains("more than once"), "{err}");
    }

    // D5: an empty HOME must not resolve global paths against the cwd.
    #[test]
    fn empty_home_is_not_a_root() {
        use std::ffi::OsString;
        assert_eq!(home_from(None), None);
        assert_eq!(home_from(Some(OsString::from(""))), None);
        assert_eq!(home_from(Some(OsString::from("relative-home"))), None);
        // A POSIX path is not absolute on Windows (no drive prefix), so the
        // accepted fixture must be native to the platform under test.
        let home = if cfg!(windows) {
            PathBuf::from(r"C:\Users\demo")
        } else {
            PathBuf::from("/home/demo")
        };
        assert_eq!(home_from(Some(home.clone().into_os_string())), Some(home));
        // Rooted without a drive is still not absolute on Windows.
        #[cfg(windows)]
        assert_eq!(home_from(Some(OsString::from(r"\home\demo"))), None);
    }

    // D6: an unwritable merge config aborts before any other file is written.
    #[cfg(unix)]
    #[test]
    fn readonly_merge_config_fails_before_writing() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".aider.conf.yml");
        fs::write(&config, "model: gpt-5\n").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o444)).unwrap();
        let mut opts = options(vec![Target::Aider], false, false);
        opts.dest = dest.path().to_path_buf();

        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("not writable"), "{err}");
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            1,
            "nothing else may be written before the merge fails"
        );
        fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    }

    // R1: `read:` followed by a sibling key is a null value, not a mapping.
    #[test]
    fn merge_handles_a_null_read_before_another_key() {
        for (input, expected) in [
            (
                "read:\nmodel: gpt-5\n",
                "read:\n  - CONVENTIONS.md\nmodel: gpt-5\n",
            ),
            (
                "read: # note\nmodel: gpt-5\n",
                "read: # note\n  - CONVENTIONS.md\nmodel: gpt-5\n",
            ),
            (
                "read:\n\nmodel: gpt-5\n",
                "read:\n  - CONVENTIONS.md\n\nmodel: gpt-5\n",
            ),
            (
                "read:\n# docs\nmodel: gpt-5\n",
                "read:\n  - CONVENTIONS.md\n# docs\nmodel: gpt-5\n",
            ),
        ] {
            let merged = merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap();
            assert_eq!(merged, expected);
            assert_eq!(
                merge_yaml_key(Some(&merged), "read", "CONVENTIONS.md").unwrap(),
                merged
            );
        }
    }

    // R2: non-scalar items are rejected before writing, never silently kept.
    #[test]
    fn merge_rejects_non_scalar_items() {
        for (input, expected) in [
            ("read:\n  - name: b\n    path: c\n", "mapping item"),
            ("read:\n  - nested:\n      a: b\n", "mapping item"),
            ("read:\n  - |\n    content\n", "non-scalar item"),
            ("read:\n  - &x a.md\n", "non-scalar item"),
            ("read:\n  - [a, b]\n", "non-scalar item"),
            ("read: [a, {b: c}]\n", "non-scalar item"),
        ] {
            let err = merge_yaml_key(Some(input), "read", "CONVENTIONS.md")
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{input:?}: {err}");
        }
    }

    #[test]
    fn install_rejects_a_mapping_item_before_writing() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".aider.conf.yml");
        fs::write(&config, "read:\n  - name: b\n    path: c\n").unwrap();
        let mut opts = options(vec![Target::Aider], false, false);
        opts.dest = dest.path().to_path_buf();

        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("mapping item"), "{err}");
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            1,
            "nothing else may be written before the merge fails"
        );
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "read:\n  - name: b\n    path: c\n"
        );
    }
    // D8: an empty/blank config gets no leading blank line.
    #[test]
    fn merge_into_an_empty_file_has_no_leading_blank_line() {
        for input in ["", "\n\n", "   \n"] {
            assert_eq!(
                merge_yaml_key(Some(input), "read", "CONVENTIONS.md").unwrap(),
                "read: CONVENTIONS.md\n",
                "{input:?}"
            );
        }
    }
    #[test]
    fn aider_install_merges_the_always_on_config() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".aider.conf.yml");
        fs::write(&config, "# keep me\nmodel: gpt-5\n").unwrap();
        let mut opts = options(vec![Target::Aider], false, false);
        opts.dest = dest.path().to_path_buf();

        // --check notices the missing entry without touching the file.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts.clone()
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert!(check.missing.contains(&".aider.conf.yml".to_string()));
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# keep me\nmodel: gpt-5\n"
        );

        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok(), "{:?}", report.conflicts);
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# keep me\nmodel: gpt-5\nread: CONVENTIONS.md\n"
        );

        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
        )
        .unwrap();
        assert!(check.ok(), "{:?}", check.missing);
    }

    #[test]
    fn install_refuses_unsafe_matrix_paths() {
        for (from, to, expected) in [
            (
                r#"template = "adapters/AGENTS.md""#,
                r#"template = "../secret.txt""#,
                "unsafe adapter template",
            ),
            (
                r#"project = "AGENTS.md""#,
                r#"project = "../../escape.md""#,
                "unsafe adapter destination",
            ),
        ] {
            let fixture = project_with_sources(Vec::new());
            let path = fixture.project.path(CAPABILITIES_PATH);
            let text = fs::read_to_string(&path).unwrap().replace(from, to);
            fs::write(&path, text).unwrap();
            let dest = tempfile::tempdir().unwrap();
            let mut opts = options(vec![Target::Codex], false, true);
            opts.dest = dest.path().to_path_buf();
            let err = install(&fixture.project, &opts).unwrap_err().to_string();
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }

    fn settings_fixture(target: &str) -> &'static str {
        match target {
            "claude" => include_str!("../tests/fixtures/settings/claude.json"),
            "gemini" => include_str!("../tests/fixtures/settings/gemini.json"),
            other => panic!("no settings fixture for {other}"),
        }
    }

    fn hook_groups<'a>(settings: &'a serde_json::Value, event: &str) -> &'a Vec<serde_json::Value> {
        settings["hooks"][event].as_array().unwrap()
    }

    fn hook_commands(settings: &serde_json::Value, event: &str) -> Vec<String> {
        hook_groups(settings, event)
            .iter()
            .flat_map(|group| group["hooks"].as_array().unwrap())
            .filter_map(|entry| entry["command"].as_str().map(str::to_string))
            .collect()
    }

    /// Normalize a hook path for cross-platform comparison: forward slashes
    /// and no executable suffix, so a POSIX fixture matches the binary
    /// installed on Windows (`...\bin\ruststack.exe`).
    fn normalized_hook_path(path: &Path) -> String {
        let text = path.to_string_lossy().replace('\\', "/");
        text.strip_suffix(".exe")
            .unwrap_or(text.as_str())
            .to_string()
    }

    #[test]
    fn hooks_merge_preserves_user_settings_and_is_idempotent() {
        for (target, config, event) in [
            (Target::Claude, ".claude/settings.json", "UserPromptSubmit"),
            (Target::Gemini, ".gemini/settings.json", "BeforeAgent"),
        ] {
            let fixture = project_with_sources(Vec::new());
            let dest = tempfile::tempdir().unwrap();
            let path = dest.path().join(config);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, settings_fixture(target.label())).unwrap();
            let before: serde_json::Value =
                serde_json::from_str(settings_fixture(target.label())).unwrap();

            let mut opts = options(vec![target], false, false);
            opts.dest = dest.path().to_path_buf();
            opts.hooks = true;
            opts.with_cli = true;

            // --check reports the missing entry without rewriting the file.
            let check = install(
                &fixture.project,
                &InstallOptions {
                    check: true,
                    ..opts.clone()
                },
            )
            .unwrap();
            assert!(!check.ok());
            assert!(check.missing.contains(&config.to_string()));
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                settings_fixture(target.label())
            );

            let report = install(&fixture.project, &opts).unwrap();
            assert!(report.ok(), "{:?}", report.conflicts);
            assert!(report.written.contains(&config.to_string()));
            let written = fs::read_to_string(&path).unwrap();
            let after: serde_json::Value = serde_json::from_str(&written).unwrap();

            // Every user key survives: top-level scalars, nested objects and
            // the pre-existing event groups.
            for (key, value) in before.as_object().unwrap() {
                if key == "hooks" {
                    continue;
                }
                assert_eq!(&after[key], value, "{target:?}: key {key} changed");
            }
            for (name, groups) in before["hooks"].as_object().unwrap() {
                let installed = hook_groups(&after, name);
                for (index, group) in groups.as_array().unwrap().iter().enumerate() {
                    assert_eq!(
                        &installed[index], group,
                        "{target:?}: hooks.{name}[{index}] changed"
                    );
                }
            }
            // Our entry is appended once, after the user's groups. Identity
            // is checked with the production rule, which normalizes the
            // binary name (Windows uses `ruststack.exe` and backslashes).
            let commands = hook_commands(&after, event);
            assert_eq!(
                commands
                    .iter()
                    .filter(|command| is_our_hook(command, target.label()))
                    .count(),
                1,
                "{target:?}: {commands:?}"
            );
            assert!(
                is_our_hook(commands.last().unwrap(), target.label()),
                "{target:?}: {commands:?}"
            );

            // A second run changes nothing.
            let again = install(&fixture.project, &opts).unwrap();
            assert!(again.written.is_empty(), "{:?}", again.written);
            assert!(again.unchanged.contains(&config.to_string()));
            assert_eq!(fs::read_to_string(&path).unwrap(), written);
            let check = install(
                &fixture.project,
                &InstallOptions {
                    check: true,
                    ..opts
                },
            )
            .unwrap();
            assert!(check.ok(), "{:?}", check.missing);
        }
    }

    #[test]
    fn hooks_use_the_installed_cli_and_replace_a_stale_entry() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".claude/settings.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"ruststack hook claude"}]}]}}"#,
        )
        .unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.hooks = true;
        opts.with_cli = true;
        install(&fixture.project, &opts).unwrap();

        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        let commands = hook_commands(&settings, "UserPromptSubmit");
        assert_eq!(
            commands.len(),
            1,
            "the stale entry must be replaced: {commands:?}"
        );
        let words = shell_words(&commands[0]);
        assert_eq!(&words[1..3], ["hook", "claude"]);
        assert_eq!(words[3], "--skills-root");
        // Windows installs `ruststack.exe` and uses backslash separators:
        // normalize both sides before comparing with the POSIX fixture.
        assert_eq!(
            normalized_hook_path(Path::new(&words[0])),
            normalized_hook_path(&dest.path().join(cli_bin_path()))
        );
        assert_eq!(
            normalized_hook_path(Path::new(&words[4])),
            normalized_hook_path(&dest.path().join(".rust-super-skills/skills"))
        );
        assert!(Path::new(&words[0]).is_absolute());
        assert!(Path::new(&words[4]).is_absolute());
    }

    #[test]
    fn hook_path_normalization_is_cross_platform() {
        let installed = Path::new(r"C:\tmp\agents\.rust-super-skills\bin\ruststack.exe");
        let fixture = Path::new("C:/tmp/agents/.rust-super-skills/bin/ruststack");
        assert_eq!(
            normalized_hook_path(installed),
            normalized_hook_path(fixture)
        );
        assert_eq!(
            normalized_hook_path(Path::new(r"C:\tmp\agents\.rust-super-skills\skills")),
            "C:/tmp/agents/.rust-super-skills/skills"
        );
    }

    #[test]
    fn hooks_skip_unverified_and_plugin_targets() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex, Target::Opencode], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.hooks = true;
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        assert!(!dest.path().join(".codex/hooks.json").exists());
        assert!(
            report
                .skipped
                .iter()
                .any(|message| message.contains("codex") && message.contains("unverified")),
            "{:?}",
            report.skipped
        );
        assert!(
            report
                .skipped
                .iter()
                .any(|message| message.contains("opencode") && message.contains("plugin")),
            "{:?}",
            report.skipped
        );
    }

    #[test]
    fn hooks_are_not_installed_without_the_flag() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        assert!(!dest.path().join(".claude/settings.json").exists());
        assert!(report.skipped.is_empty());
    }

    #[test]
    fn hooks_refuse_invalid_settings_before_writing() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".claude/settings.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "{ not json").unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.hooks = true;
        opts.with_cli = true;

        let err = install(&fixture.project, &opts).unwrap_err().to_string();
        assert!(err.contains("invalid JSON"), "{err}");
        assert_eq!(
            fs::read_dir(dest.path()).unwrap().count(),
            1,
            "the pre-flight must reject before writing anything else"
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), "{ not json");

        // --check reports it as a conflict instead of failing the whole run.
        let check = install(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
        )
        .unwrap();
        assert!(!check.ok());
        assert!(
            check
                .conflicts
                .iter()
                .any(|conflict| conflict.contains("invalid JSON")),
            "{:?}",
            check.conflicts
        );
    }

    #[test]
    fn hooks_are_merged_into_global_roots() {
        let fixture = project_with_sources(Vec::new());
        let home = tempfile::tempdir().unwrap();
        let env = GlobalEnv {
            home: home.path().to_path_buf(),
            vars: BTreeMap::new(),
        };
        let mut opts = options(vec![Target::Claude], false, false);
        opts.hooks = true;
        opts.with_cli = true;

        let reports = install_global(&fixture.project, &opts, &env).unwrap();
        assert!(reports.iter().all(InstallReport::ok), "{reports:?}");
        let settings = home.path().join(".claude/settings.json");
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(hook_commands(&value, "UserPromptSubmit").len(), 1);

        let check = install_global(
            &fixture.project,
            &InstallOptions {
                check: true,
                ..opts
            },
            &env,
        )
        .unwrap();
        assert!(check.iter().all(InstallReport::ok), "{check:?}");
    }

    #[test]
    fn hooks_require_an_executable_cli() {
        let opts = options(vec![Target::Claude], false, false);
        assert!(
            ensure_hook_binary(&opts, None)
                .unwrap_err()
                .to_string()
                .contains("needs an executable `ruststack`")
        );

        // A ruststack on PATH satisfies the requirement...
        let bin = tempfile::tempdir().unwrap();
        let fake = bin
            .path()
            .join(format!("ruststack{}", std::env::consts::EXE_SUFFIX));
        fs::write(&fake, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::ffi::OsString::from(bin.path());
        assert_eq!(ruststack_on_path(Some(&path)), Some(fake.clone()));
        assert!(ensure_hook_binary(&opts, Some(&path)).is_ok());

        // ...and so does --with-cli, which ships the binary.
        assert!(
            ensure_hook_binary(
                &InstallOptions {
                    with_cli: true,
                    ..opts
                },
                None
            )
            .is_ok()
        );

        // A non-executable match is not enough.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(ruststack_on_path(Some(&path)), None);
        }
    }

    #[test]
    fn hooks_are_not_marked_in_the_manifest_when_no_target_wires_one() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let mut opts = options(vec![Target::Codex], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.hooks = true;
        let report = install(&fixture.project, &opts).unwrap();
        assert!(report.ok());
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dest.path().join(".rust-super-skills/manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(manifest.get("hooks").is_none(), "{manifest}");
    }

    #[test]
    fn hooks_preserve_large_integers() {
        let fixture = project_with_sources(Vec::new());
        let dest = tempfile::tempdir().unwrap();
        let config = dest.path().join(".claude/settings.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, r#"{"big": 123456789012345678901234567890}"#).unwrap();
        let mut opts = options(vec![Target::Claude], false, false);
        opts.dest = dest.path().to_path_buf();
        opts.hooks = true;
        opts.with_cli = true;
        install(&fixture.project, &opts).unwrap();
        let text = fs::read_to_string(&config).unwrap();
        assert!(
            text.contains("123456789012345678901234567890"),
            "the big integer must not become a float: {text}"
        );
    }

    #[test]
    fn hooks_null_values_name_the_config_file() {
        let fixture = project_with_sources(Vec::new());
        for (content, expected) in [
            (r#"{"hooks": null}"#, "hooks"),
            (
                r#"{"hooks": {"UserPromptSubmit": null}}"#,
                "UserPromptSubmit",
            ),
        ] {
            let dest = tempfile::tempdir().unwrap();
            let config = dest.path().join(".claude/settings.json");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(&config, content).unwrap();
            let mut opts = options(vec![Target::Claude], false, false);
            opts.dest = dest.path().to_path_buf();
            opts.hooks = true;
            opts.with_cli = true;
            let err = format!("{:#}", install(&fixture.project, &opts).unwrap_err());
            assert!(err.contains(".claude/settings.json"), "{err}");
            assert!(err.contains(expected), "{err}");
            assert_eq!(fs::read_to_string(&config).unwrap(), content);
        }
    }

    #[test]
    fn windows_quoting_round_trips_paths_with_spaces_and_backslashes() {
        let path = r"C:\Users\John Doe\bin\ruststack.exe";
        let quoted = quote_arg_for(path, true);
        assert_eq!(quoted, r#""C:\Users\John Doe\bin\ruststack.exe""#);
        let command = format!(r#"{quoted} hook claude --skills-root "C:\specs""#);
        let words = shell_words(&command);
        assert_eq!(words[0], path);
        assert!(is_our_hook(&command, "claude"), "{words:?}");
    }

    #[test]
    fn windows_quoting_doubles_backslashes_before_a_quote() {
        // A trailing backslash must be doubled before the closing quote.
        let quoted = quote_arg_for(r"C:\dir\", true);
        assert_eq!(quoted, r#""C:\dir\\""#);
        assert_eq!(shell_words(&quoted)[0], r"C:\dir\");

        // An embedded quote keeps the backslashes that do not precede it.
        let quoted = quote_arg_for(r#"C:\a"b"#, true);
        assert_eq!(quoted, r#""C:\a\"b""#);
        assert_eq!(shell_words(&quoted)[0], r#"C:\a"b"#);
    }

    #[test]
    fn posix_quoting_round_trips_paths_with_spaces_and_quotes() {
        for path in ["/tmp/a b/ruststack", "/tmp/it's/ruststack"] {
            let quoted = quote_arg_for(path, false);
            assert_eq!(shell_words(&quoted)[0], path, "{quoted}");
            assert!(is_our_hook(&format!("{quoted} hook gemini"), "gemini"));
        }
    }
}
