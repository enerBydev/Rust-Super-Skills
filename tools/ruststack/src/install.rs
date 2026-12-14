//! Materializing the pack for each agent CLI: one portable skill tree, thin
//! platform adapters. `--check` makes the installation verifiable in CI.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use walkdir::WalkDir;

use crate::capabilities::{CAPABILITIES_PATH, Capabilities, Capability};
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
    fn note_manifest_hints(
        &mut self,
        relative: &Path,
        existing: &[u8],
        with_references: bool,
        with_cli: bool,
        references_for: &[String],
        link: bool,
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

#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(not(windows))]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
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
        let mut single = options.clone();
        single.targets = vec![*target];
        reports.push(install_at(
            project,
            &single,
            &root,
            Layout::Global,
            &capabilities,
        )?);
    }
    Ok(reports)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Project,
    Global,
}

fn install_at(
    project: &Project,
    options: &InstallOptions,
    dest: &Path,
    layout: Layout,
    capabilities: &Capabilities,
) -> Result<InstallReport> {
    if options.targets.is_empty() {
        bail!("no install target selected");
    }
    if !options.references_for.is_empty() && !options.with_references {
        bail!("--references-for requires --with-references");
    }
    let plan = plan(project, options, layout, dest, capabilities)?;
    // Budget the self-contained bundle before touching the destination: a
    // rejected install must leave no partial writes behind.
    let bundle_bytes = if options.with_references {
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
                report.note_manifest_hints(
                    &relative,
                    &existing,
                    options.with_references,
                    options.with_cli,
                    &options.references_for,
                    options.link,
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
                    options.link,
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
        fs::write(&path, &planned.bytes).with_context(|| format!("writing {}", path.display()))?;
        if relative == cli_bin {
            set_executable(&path)?;
        }
        report.written.push(display);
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

/// Build the complete relative-path -> content plan, de-duplicating files that
/// several targets share (e.g. `AGENTS.md` for OpenCode and Codex).
fn plan(
    project: &Project,
    options: &InstallOptions,
    layout: Layout,
    root: &Path,
    capabilities: &Capabilities,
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
    if options.link {
        manifest["link"] = serde_json::Value::Bool(true);
    }
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    actions.insert(
        PathBuf::from(MANIFEST_PATH),
        Planned {
            bytes: manifest_bytes,
            source: None,
        },
    );

    if options.with_cli {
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
                if let Some(skills_root) = capability.skills.project() {
                    matrix_path(*target, "skills directory", skills_root)?;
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
            Layout::Global => {
                if let Some(skills_root) = capability.skills.global() {
                    matrix_path(*target, "skills directory", skills_root)?;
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
    // The CLI namespace (".opencode", ".claude") is the first component of the
    // native skills directory: rewriting it makes project-relative adapter
    // paths resolve under the global root.
    if let Some(skills) = capability.skills.project()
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
        assert_eq!(reports.len(), 11);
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
            5
        );

        for file in [
            ".config/opencode/AGENTS.md",
            ".config/opencode/skills/rust-core/SKILL.md",
            ".claude/CLAUDE.md",
            ".claude/skills/rust-core/SKILL.md",
            ".codex/AGENTS.md",
            ".gemini/GEMINI.md",
            ".copilot/copilot-instructions.md",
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
}
