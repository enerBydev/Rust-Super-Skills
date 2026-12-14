//! Capability matrix (`adapters/capabilities.toml`): the single source of
//! truth for where each agent CLI reads instructions, native skills, hooks and
//! MCP configuration. `install` materializes it, `validate` checks it and
//! `capabilities` renders its documentation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::install::{GlobalEnv, Target};
use crate::project::Project;

/// Pack-relative location of the capability matrix.
pub const CAPABILITIES_PATH: &str = "adapters/capabilities.toml";
/// Documentation generated from the matrix.
pub const AGENTS_DOC_PATH: &str = "docs/reference/agents.md";
/// Matrix schema this binary understands.
pub const SCHEMA_VERSION: u32 = 1;

/// Whether a capability was verified against the CLI's documented layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verification {
    Verified,
    #[default]
    Unverified,
}

impl Verification {
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }
}

/// The whole matrix: one entry per supported CLI.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub schema_version: u32,
    #[serde(default, rename = "target")]
    pub targets: Vec<Capability>,
}

impl Capabilities {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("invalid capability matrix")
    }

    /// Entry for a target; `Target::All` has no entry by design.
    pub fn get(&self, target: Target) -> Option<&Capability> {
        self.targets
            .iter()
            .find(|capability| capability.name == target.label())
    }

    /// Semantic validation against the default environment (empty home, no
    /// overrides). Use [`Self::validate_with_roots`] to resolve global roots
    /// with a real environment.
    pub fn validate(&self, project: &Project) -> Vec<String> {
        self.validate_with_roots(project, &GlobalEnv::default())
    }

    /// Semantic validation. Returns human-readable errors.
    pub fn validate_with_roots(&self, project: &Project, env: &GlobalEnv) -> Vec<String> {
        let mut errors = Vec::new();
        if self.schema_version != SCHEMA_VERSION {
            errors.push(format!(
                "capabilities: schema_version {} is not {SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        let known: BTreeSet<&str> = Target::all().iter().map(|target| target.label()).collect();
        let mut seen = BTreeSet::new();
        // One destination may be shared by several targets (AGENTS.md), but
        // only when they install the same template: a different template would
        // silently overwrite the previous file.
        let mut project_destinations: BTreeMap<String, (&str, &str)> = BTreeMap::new();
        // Global destinations only collide within the same resolved root:
        // ~/.gemini/AGENTS.md and ~/.codex/AGENTS.md are different files.
        let mut global_destinations: BTreeMap<(PathBuf, String), (&str, &str)> = BTreeMap::new();
        // Adapters must not write inside a skills directory: the portable tree
        // is installed first and a later adapter would silently replace it.
        let project_skills: Vec<String> = self
            .targets
            .iter()
            .flat_map(|capability| capability.skills.project())
            .map(|value| normalize_destination(value))
            .chain(std::iter::once(normalize_destination(
                ".rust-super-skills/skills",
            )))
            .collect();
        let mut global_skills: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
        for capability in &self.targets {
            if let Some(root) = capability
                .global_root
                .resolve(&env.home, |name| env.var(name))
            {
                for skills in capability.skills.resolve_global(&root, &env.home) {
                    if let Ok(relative) = skills.strip_prefix(&root) {
                        global_skills
                            .entry(root.clone())
                            .or_default()
                            .push(normalize_destination(&relative.to_string_lossy()));
                    }
                }
            }
        }
        for capability in &self.targets {
            if !seen.insert(capability.name.as_str()) {
                errors.push(format!(
                    "capabilities: duplicate target `{}`",
                    capability.name
                ));
                continue;
            }
            if !known.contains(capability.name.as_str()) {
                errors.push(format!(
                    "capabilities: unknown target `{}` (known: {})",
                    capability.name,
                    known.iter().copied().collect::<Vec<_>>().join(", ")
                ));
            }
            capability.validate(project, &mut errors);
            let global_root = capability
                .global_root
                .resolve(&env.home, |name| env.var(name));
            for adapter in &capability.adapters {
                if let Some(destination) = adapter.project.as_deref() {
                    if let Some(root) = inside_skills_dir(destination, &project_skills) {
                        errors.push(format!(
                            "capabilities: {}: adapter `{}` writes inside the skills directory `{root}`",
                            capability.name, adapter.template
                        ));
                    }
                    record_destination(
                        &mut project_destinations,
                        capability,
                        adapter,
                        normalize_destination(destination),
                        destination,
                        None,
                        &mut errors,
                    );
                }
                if let Some(destination) = adapter.global.as_deref()
                    && let Some(root) = &global_root
                {
                    if let Some(skills) = global_skills.get(root)
                        && let Some(dir) = inside_skills_dir(destination, skills)
                    {
                        errors.push(format!(
                            "capabilities: {}: adapter `{}` writes inside the skills directory `{dir}` under `{}`",
                            capability.name,
                            adapter.template,
                            root.display()
                        ));
                    }
                    let key = (root.clone(), normalize_destination(destination));
                    record_destination(
                        &mut global_destinations,
                        capability,
                        adapter,
                        key,
                        destination,
                        Some(root),
                        &mut errors,
                    );
                }
            }
            if let Some(path) = capability.merge.path() {
                if let Some(root) = inside_skills_dir(path, &project_skills) {
                    errors.push(format!(
                        "capabilities: {}: merge config `{path}` writes inside the skills directory `{root}`",
                        capability.name
                    ));
                }
                let key = normalize_destination(path);
                if let Some((template, owner)) = project_destinations.get(&key) {
                    errors.push(format!(
                        "capabilities: {}: merge config `{path}` collides with `{template}` from `{owner}`",
                        capability.name
                    ));
                } else {
                    project_destinations.insert(key, ("merge", capability.name.as_str()));
                }
            }
        }
        // A skills directory nested under a file adapter destination would
        // fail at install time with "Not a directory": reject it up front.
        let project_files: Vec<(String, &str)> = self
            .targets
            .iter()
            .flat_map(|capability| {
                capability
                    .adapters
                    .iter()
                    .filter_map(|adapter| adapter.project.as_deref())
                    .map(|destination| {
                        (normalize_destination(destination), capability.name.as_str())
                    })
            })
            .collect();
        for capability in &self.targets {
            for skills in capability.skills.project() {
                let skills = normalize_destination(skills);
                for (destination, owner) in &project_files {
                    if skills == *destination || skills.starts_with(&format!("{destination}/")) {
                        errors.push(format!(
                            "capabilities: {}: skills directory `{skills}` is nested under the adapter destination `{destination}` of `{owner}`",
                            capability.name
                        ));
                    }
                }
            }
        }
        // Same rule for global destinations, per resolved root.
        for capability in &self.targets {
            let Some(root) = capability
                .global_root
                .resolve(&env.home, |name| env.var(name))
            else {
                continue;
            };
            for adapter in &capability.adapters {
                let Some(destination) = adapter.global.as_deref() else {
                    continue;
                };
                let file = root.join(destination);
                for other in &self.targets {
                    for skills in other.skills.resolve_global(&root, &env.home) {
                        if skills == file || skills.starts_with(&file) {
                            errors.push(format!(
                                "capabilities: {}: skills directory `{}` is nested under the adapter destination `{}` of `{}`",
                                other.name,
                                skills.display(),
                                file.display(),
                                capability.name
                            ));
                        }
                    }
                }
            }
        }
        // Hook configs are merged into existing files, so they must not share
        // a destination with an adapter of another target or with each other.
        let mut hook_configs: BTreeMap<String, &str> = BTreeMap::new();
        for capability in &self.targets {
            if !capability.hook.is_command() {
                continue;
            }
            let Some(config) = capability.hook.config.as_deref() else {
                continue;
            };
            let key = normalize_destination(config);
            if let Some((origin, owner)) = project_destinations.get(&key)
                && *owner != capability.name.as_str()
            {
                errors.push(format!(
                    "capabilities: {}: hook config `{config}` collides with `{origin}` from `{owner}`",
                    capability.name
                ));
            }
            if let Some(previous) = hook_configs.insert(key, capability.name.as_str()) {
                errors.push(format!(
                    "capabilities: {}: hook config `{config}` is also used by `{previous}`",
                    capability.name
                ));
            }
        }
        for target in Target::all() {
            if !seen.contains(target.label()) {
                errors.push(format!("capabilities: missing target `{}`", target.label()));
            }
        }
        errors
    }

    /// Documentation derived from the matrix (`docs/reference/agents.md`).
    pub fn render_markdown(&self) -> String {
        let mut out = String::from(
            "# Agent CLI capabilities\n\n\
             <!-- Generated by `ruststack capabilities` from `adapters/capabilities.toml`. Do not edit by hand. -->\n\n\
             Where each supported CLI reads instructions, native skills, hooks, MCP configuration and always-on config merges. `unverified` means the layout was not confirmed by this pack: nothing is installed there.\n\n\
             | Target | Instructions (project) | Instructions (global) | Skills (project) | Skills (global) | Global root | Hook | MCP | Merge | Verified |\n\
             |---|---|---|---|---|---|---|---|---|---|\n",
        );
        for capability in &self.targets {
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                capability.name,
                code(&capability.instructions.project),
                optional_code(capability.instructions.global.as_deref()),
                skills_cell(capability.skills.project(), capability.skills.status),
                skills_cell(capability.skills.global(), capability.skills.status),
                global_root_cell(&capability.global_root),
                hook_cell(&capability.hook),
                mcp_cell(&capability.mcp),
                merge_cell(&capability.merge),
                capability.verified_at,
            ));
        }
        out.push_str("\n## Per-target adapters\n");
        for capability in &self.targets {
            out.push_str(&format!("\n### {}\n\n", capability.name));
            out.push_str(&format!("- Docs: {}\n", capability.doc_url));
            out.push_str(&format!("- Verified: {}\n", capability.verified_at));
            out.push_str(&format!(
                "- Hook: {}\n",
                if capability.hook.status.is_verified() {
                    hook_cell(&capability.hook)
                } else {
                    "unverified".to_string()
                }
            ));
            if capability.hook.status.is_verified()
                && let Some(url) = &capability.hook.doc_url
            {
                out.push_str(&format!("- Hook docs: {url}\n"));
            }
            out.push_str(&format!(
                "- MCP: {}\n",
                if capability.mcp.status.is_verified() {
                    mcp_cell(&capability.mcp)
                } else {
                    "unverified".to_string()
                }
            ));
            out.push_str(&format!(
                "- Always-on merge: {}\n\n",
                merge_cell(&capability.merge)
            ));
            out.push_str("| Template | Project destination | Global destination |\n");
            out.push_str("|---|---|---|\n");
            for adapter in &capability.adapters {
                out.push_str(&format!(
                    "| {} | {} | {} |\n",
                    code(&adapter.template),
                    optional_code(adapter.project.as_deref()),
                    optional_code(adapter.global.as_deref()),
                ));
            }
        }
        out
    }
}

fn record_destination<'a, K: Ord>(
    destinations: &mut BTreeMap<K, (&'a str, &'a str)>,
    capability: &'a Capability,
    adapter: &'a AdapterTemplate,
    key: K,
    destination: &str,
    scope: Option<&Path>,
    errors: &mut Vec<String>,
) {
    let layout = if scope.is_some() { "global" } else { "project" };
    let previous = destinations.insert(key, (adapter.template.as_str(), capability.name.as_str()));
    if let Some((template, owner)) = previous
        && template != adapter.template
    {
        let scope = scope
            .map(|root| format!(" under `{}`", root.display()))
            .unwrap_or_default();
        errors.push(format!(
            "capabilities: duplicate {layout} destination `{destination}`{scope} in `{}` (already `{template}` from `{owner}`)",
            capability.name
        ));
    }
}

impl Capability {
    fn validate(&self, project: &Project, errors: &mut Vec<String>) {
        let label = &self.name;
        if label.trim().is_empty()
            || !label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            errors.push(format!(
                "capabilities: target `{label}`: name must be a lowercase slug (a-z, 0-9, -)"
            ));
        }
        if NaiveDate::parse_from_str(&self.verified_at, "%Y-%m-%d").is_err() {
            errors.push(format!(
                "capabilities: {label}: verified_at `{}` is not a YYYY-MM-DD date",
                self.verified_at
            ));
        }
        if !(self.doc_url.starts_with("http://") || self.doc_url.starts_with("https://")) {
            errors.push(format!(
                "capabilities: {label}: doc_url must start with http(s)://"
            ));
        }
        check_relative(
            &format!("{label}: instructions.project"),
            &self.instructions.project,
            errors,
        );
        if let Some(global) = &self.instructions.global {
            check_relative(&format!("{label}: instructions.global"), global, errors);
            if !self.global_root.status.is_verified() {
                errors.push(format!(
                    "capabilities: {label}: instructions.global requires a verified global_root"
                ));
            }
        }

        let mut project_destinations = BTreeSet::new();
        let mut global_destinations = BTreeSet::new();
        // Destinations are compared lexically: "./AGENTS.md" and
        // "sub//AGENTS.md" install the same file as "AGENTS.md" and
        // "sub/AGENTS.md".
        if self.adapters.is_empty() {
            errors.push(format!(
                "capabilities: {label}: no adapter templates declared"
            ));
        }
        for adapter in &self.adapters {
            if adapter.template.trim().is_empty() {
                errors.push(format!(
                    "capabilities: {label}: adapter with an empty template"
                ));
            } else {
                check_relative(
                    &format!("{label}: adapter template"),
                    &adapter.template,
                    errors,
                );
                if safe_relative(&adapter.template) && !project.path(&adapter.template).is_file() {
                    errors.push(format!(
                        "capabilities: {label}: adapter template `{}` does not exist",
                        adapter.template
                    ));
                }
            }
            if adapter.project.is_none() && adapter.global.is_none() {
                errors.push(format!(
                    "capabilities: {label}: adapter `{}` has no destination",
                    adapter.template
                ));
            }
            if let Some(destination) = &adapter.project {
                check_relative(
                    &format!("{label}: adapter `{}` project", adapter.template),
                    destination,
                    errors,
                );
                project_destinations.insert(normalize_destination(destination));
            }
            if let Some(destination) = &adapter.global {
                if !self.global_root.status.is_verified() {
                    errors.push(format!(
                        "capabilities: {label}: adapter `{}` global destination requires a verified global_root",
                        adapter.template
                    ));
                }
                check_relative(
                    &format!("{label}: adapter `{}` global", adapter.template),
                    destination,
                    errors,
                );
                global_destinations.insert(normalize_destination(destination));
            }
        }
        if !project_destinations.contains(&normalize_destination(&self.instructions.project)) {
            errors.push(format!(
                "capabilities: {label}: instructions.project `{}` is not installed by any adapter",
                self.instructions.project
            ));
        }
        if let Some(global) = &self.instructions.global
            && !global_destinations.contains(&normalize_destination(global))
        {
            errors.push(format!(
                "capabilities: {label}: instructions.global `{global}` is not installed by any adapter"
            ));
        }

        self.skills.validate(label, errors);
        if !self.skills.global().is_empty() && !self.global_root.status.is_verified() {
            errors.push(format!(
                "capabilities: {label}: skills.global requires a verified global_root"
            ));
        }
        self.global_root.validate(label, errors);
        self.hook.validate(label, &project_destinations, errors);
        self.mcp.validate(label, errors);
        self.merge.validate(label, &project_destinations, errors);
    }
}

/// Where the CLI loads its instructions file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Instructions {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<String>,
}

/// Native skills directories (distinct from the portable tree). A CLI may
/// read several: a shared `.agents/skills` plus its own namespace.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsDirs {
    #[serde(default)]
    pub status: Verification,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global: Vec<String>,
}

impl SkillsDirs {
    pub fn project(&self) -> &[String] {
        if self.status.is_verified() {
            &self.project
        } else {
            &[]
        }
    }

    pub fn global(&self) -> &[String] {
        if self.status.is_verified() {
            &self.global
        } else {
            &[]
        }
    }

    /// Resolve every global entry: relative paths live under the CLI root,
    /// `~/...` (and absolute paths) are their own root.
    pub fn resolve_global(&self, root: &Path, home: &Path) -> Vec<PathBuf> {
        self.global()
            .iter()
            .map(|value| {
                if is_rooted(value) {
                    expand_home(value, home)
                } else {
                    root.join(value)
                }
            })
            .collect()
    }

    fn validate(&self, label: &str, errors: &mut Vec<String>) {
        match self.status {
            Verification::Verified => {
                if self.project.is_empty() && self.global.is_empty() {
                    errors.push(format!(
                        "capabilities: {label}: verified skills needs a project or global directory"
                    ));
                }
            }
            Verification::Unverified => {
                if !self.project.is_empty() || !self.global.is_empty() {
                    errors.push(format!(
                        "capabilities: {label}: unverified skills must not declare a directory"
                    ));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for value in &self.project {
            check_relative(&format!("{label}: skills.project"), value, errors);
            if value.starts_with('~') {
                errors.push(format!(
                    "capabilities: {label}: skills.project `{value}` must be relative to the project (no `~`)"
                ));
            }
            if !seen.insert(("project", normalize_destination(value))) {
                errors.push(format!(
                    "capabilities: {label}: duplicate skills.project `{value}`"
                ));
            }
        }
        for value in &self.global {
            if value.starts_with('~') || Path::new(value).is_absolute() {
                if value == "~" || !safe_root(value) {
                    errors.push(format!(
                        "capabilities: {label}: skills.global `{value}` must be `~/...` or an absolute path without `..`"
                    ));
                }
            } else {
                check_relative(&format!("{label}: skills.global"), value, errors);
            }
            if !seen.insert(("global", normalize_destination(value))) {
                errors.push(format!(
                    "capabilities: {label}: duplicate skills.global `{value}`"
                ));
            }
        }
    }
}

/// Always-on configuration merged into an existing file (Aider reads
/// `CONVENTIONS.md` through the `read` list of `.aider.conf.yml`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigMerge {
    #[serde(default)]
    pub status: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl ConfigMerge {
    pub fn path(&self) -> Option<&str> {
        self.status
            .is_verified()
            .then_some(self.path.as_deref())
            .flatten()
    }

    pub fn key(&self) -> Option<&str> {
        self.status
            .is_verified()
            .then_some(self.key.as_deref())
            .flatten()
    }

    pub fn value(&self) -> Option<&str> {
        self.status
            .is_verified()
            .then_some(self.value.as_deref())
            .flatten()
    }

    fn validate(&self, label: &str, destinations: &BTreeSet<String>, errors: &mut Vec<String>) {
        match self.status {
            Verification::Verified => {
                match &self.path {
                    Some(path) => {
                        check_relative(&format!("{label}: merge.path"), path, errors);
                        if destinations.contains(&normalize_destination(path)) {
                            errors.push(format!(
                                "capabilities: {label}: merge.path `{path}` is already installed by an adapter"
                            ));
                        }
                    }
                    None => errors.push(format!(
                        "capabilities: {label}: verified merge needs a path"
                    )),
                }
                match &self.key {
                    Some(key) if is_yaml_key(key) => {}
                    Some(key) => errors.push(format!(
                        "capabilities: {label}: merge.key `{key}` is not a plain YAML key"
                    )),
                    None => {
                        errors.push(format!("capabilities: {label}: verified merge needs a key"))
                    }
                }
                match &self.value {
                    Some(value) if !value.trim().is_empty() && !value.contains('\n') => {}
                    Some(_) => errors.push(format!(
                        "capabilities: {label}: merge.value must be a non-empty single line"
                    )),
                    None => errors.push(format!(
                        "capabilities: {label}: verified merge needs a value"
                    )),
                }
            }
            Verification::Unverified => {
                if self.path.is_some() || self.key.is_some() || self.value.is_some() {
                    errors.push(format!(
                        "capabilities: {label}: unverified merge must not declare a path, key or value"
                    ));
                }
            }
        }
    }
}

/// Global config root of a CLI and the environment override it honors.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalRoot {
    #[serde(default)]
    pub status: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

impl GlobalRoot {
    /// Resolve the root: the environment override wins over the default.
    /// `var` looks up an environment variable by name.
    pub fn resolve(&self, home: &Path, var: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
        if !self.status.is_verified() {
            return None;
        }
        // Refuse an escaping `join` even when the matrix was not validated.
        if let Some(join) = &self.join
            && !safe_relative(join)
        {
            return None;
        }
        if let Some(name) = &self.env
            && let Some(value) = var(name)
        {
            return Some(match &self.join {
                Some(join) => value.join(join),
                None => value,
            });
        }
        let default = self.default.as_deref()?;
        if !safe_root(default) {
            return None;
        }
        Some(expand_home(default, home))
    }

    fn validate(&self, label: &str, errors: &mut Vec<String>) {
        match self.status {
            Verification::Verified => match &self.default {
                Some(default) if !default.trim().is_empty() => {
                    if !safe_root(default) {
                        errors.push(format!(
                            "capabilities: {label}: global_root.default must be `~`, start with `~/` or be absolute, without `..` (got `{default}`)"
                        ));
                    }
                }
                _ => errors.push(format!(
                    "capabilities: {label}: verified global_root needs a default"
                )),
            },
            Verification::Unverified => {
                if self.env.is_some() || self.join.is_some() || self.default.is_some() {
                    errors.push(format!(
                        "capabilities: {label}: unverified global_root must not declare a path or env"
                    ));
                }
            }
        }
        if let Some(join) = &self.join {
            if self.env.is_none() {
                errors.push(format!(
                    "capabilities: {label}: global_root.join requires global_root.env"
                ));
            }
            check_relative(&format!("{label}: global_root.join"), join, errors);
        }
    }
}

/// Prompt hook mechanism, when one is verified.
///
/// A `plugin` hook is a file installed by an adapter (OpenCode). A `command`
/// hook is merged into an existing settings file by `install --hooks`: the
/// event and entry shape (`matcher`, `name`) are declared here so the
/// installer never hardcodes a CLI.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookSpec {
    #[serde(default)]
    pub status: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanism: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// Settings file relative to the CLI's global root, when it differs
    /// (`~/.claude/settings.json` is `settings.json`, not
    /// `.claude/settings.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_config: Option<String>,
    /// Settings file format. Only `json` is supported today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Host event the command is attached to (`UserPromptSubmit`, `BeforeAgent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// `ruststack hook <agent>` argument this entry runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Group-level matcher, for hosts whose event group takes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// Command-level hook name, for hosts that require one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Vendor reference for this hook mechanism.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_url: Option<String>,
}

impl HookSpec {
    /// True when `install --hooks` merges a command into `config`.
    pub fn is_command(&self) -> bool {
        self.status.is_verified() && self.mechanism.as_deref() == Some("command")
    }

    /// True when the hook is a file already installed by an adapter.
    pub fn is_plugin(&self) -> bool {
        self.status.is_verified() && self.mechanism.as_deref() == Some("plugin")
    }

    fn validate(&self, label: &str, destinations: &BTreeSet<String>, errors: &mut Vec<String>) {
        match self.status {
            Verification::Verified => {
                let mechanism = self.mechanism.as_deref().filter(|value| !value.is_empty());
                if mechanism.is_none() {
                    errors.push(format!(
                        "capabilities: {label}: verified hook needs a mechanism"
                    ));
                }
                match &self.config {
                    Some(config) => {
                        check_relative(&format!("{label}: hook.config"), config, errors);
                        if mechanism == Some("plugin")
                            && !destinations.contains(&normalize_destination(config))
                        {
                            errors.push(format!(
                                "capabilities: {label}: hook.config `{config}` is not installed by any adapter"
                            ));
                        }
                        if mechanism == Some("command")
                            && destinations.contains(&normalize_destination(config))
                        {
                            errors.push(format!(
                                "capabilities: {label}: command hook config `{config}` collides with an adapter destination"
                            ));
                        }
                    }
                    None => errors.push(format!(
                        "capabilities: {label}: verified hook needs a config path"
                    )),
                }
                if let Some(global) = &self.global_config {
                    check_relative(&format!("{label}: hook.global_config"), global, errors);
                }
                match mechanism {
                    Some("plugin") => {
                        if self.format.is_some()
                            || self.event.is_some()
                            || self.agent.is_some()
                            || self.matcher.is_some()
                            || self.name.is_some()
                            || self.global_config.is_some()
                        {
                            errors.push(format!(
                                "capabilities: {label}: plugin hook must not declare format, event, agent, matcher, name or global_config"
                            ));
                        }
                    }
                    Some("command") => {
                        match self.format.as_deref() {
                            Some("json") => {}
                            Some(other) => errors.push(format!(
                                "capabilities: {label}: hook.format `{other}` is not supported (json)"
                            )),
                            None => errors.push(format!(
                                "capabilities: {label}: command hook needs a format"
                            )),
                        }
                        if self.event.as_deref().is_none_or(str::is_empty) {
                            errors.push(format!(
                                "capabilities: {label}: command hook needs an event"
                            ));
                        }
                        if self
                            .matcher
                            .as_deref()
                            .is_some_and(|matcher| matcher.trim().is_empty())
                        {
                            errors.push(format!(
                                "capabilities: {label}: hook.matcher must not be empty"
                            ));
                        }
                        if self
                            .name
                            .as_deref()
                            .is_some_and(|name| name.trim().is_empty())
                        {
                            errors.push(format!(
                                "capabilities: {label}: hook.name must not be empty"
                            ));
                        }
                        match self.agent.as_deref() {
                            Some(agent) if crate::hook::Agent::parse(agent).is_some() => {}
                            Some(agent) => errors.push(format!(
                                "capabilities: {label}: hook.agent `{agent}` has no hook output format"
                            )),
                            None => errors.push(format!(
                                "capabilities: {label}: command hook needs an agent"
                            )),
                        }
                    }
                    Some(other) => errors.push(format!(
                        "capabilities: {label}: unknown hook mechanism `{other}`"
                    )),
                    None => {}
                }
                if let Some(url) = &self.doc_url
                    && !(url.starts_with("http://") || url.starts_with("https://"))
                {
                    errors.push(format!(
                        "capabilities: {label}: hook.doc_url must start with http(s)://"
                    ));
                }
            }
            Verification::Unverified => {
                if self.mechanism.is_some()
                    || self.config.is_some()
                    || self.global_config.is_some()
                    || self.format.is_some()
                    || self.event.is_some()
                    || self.agent.is_some()
                    || self.matcher.is_some()
                    || self.name.is_some()
                {
                    errors.push(format!(
                        "capabilities: {label}: unverified hook must not declare a mechanism, config, global_config, format, event, agent, matcher or name"
                    ));
                }
            }
        }
    }
}

/// MCP client configuration: file path and the key that holds servers.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpSpec {
    #[serde(default)]
    pub status: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl McpSpec {
    fn validate(&self, label: &str, errors: &mut Vec<String>) {
        match self.status {
            Verification::Verified => {
                match &self.path {
                    Some(path) => check_relative(&format!("{label}: mcp.path"), path, errors),
                    None => errors.push(format!(
                        "capabilities: {label}: verified mcp needs a config path"
                    )),
                }
                if self.key.as_deref().is_none_or(str::is_empty) {
                    errors.push(format!(
                        "capabilities: {label}: verified mcp needs a config key"
                    ));
                }
            }
            Verification::Unverified => {
                if self.path.is_some() || self.key.is_some() {
                    errors.push(format!(
                        "capabilities: {label}: unverified mcp must not declare a path or key"
                    ));
                }
            }
        }
    }
}

/// One adapter template and where it is installed.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterTemplate {
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<String>,
}

/// One CLI entry of the matrix.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub name: String,
    pub verified_at: String,
    pub doc_url: String,
    pub instructions: Instructions,
    #[serde(default)]
    pub skills: SkillsDirs,
    #[serde(default)]
    pub global_root: GlobalRoot,
    #[serde(default)]
    pub hook: HookSpec,
    #[serde(default)]
    pub mcp: McpSpec,
    #[serde(default)]
    pub merge: ConfigMerge,
    #[serde(default)]
    pub adapters: Vec<AdapterTemplate>,
}

/// Result of rendering the generated documentation.
#[derive(Debug, Serialize)]
pub struct DocReport {
    pub path: String,
    pub up_to_date: bool,
    pub written: bool,
}

/// Write (or with `check`, verify) `docs/reference/agents.md`.
pub fn write_doc(project: &Project, check: bool) -> Result<DocReport> {
    let capabilities = Capabilities::load(&project.path(CAPABILITIES_PATH))?;
    // --check verifies the matrix itself, not only the generated document.
    let errors = capabilities.validate(project);
    if !errors.is_empty() {
        anyhow::bail!(
            "capabilities: invalid capability matrix:\n  - {}",
            errors.join("\n  - ")
        );
    }
    let rendered = capabilities.render_markdown();
    let path = project.path(AGENTS_DOC_PATH);
    let current = fs::read_to_string(&path).ok();
    let up_to_date = current.as_deref() == Some(rendered.as_str());
    if !check && !up_to_date {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&path, rendered).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(DocReport {
        path: AGENTS_DOC_PATH.to_string(),
        up_to_date,
        written: !check && !up_to_date,
    })
}

pub fn render_doc_report(report: &DocReport) -> String {
    if report.up_to_date {
        format!("capabilities: {} is up to date\n", report.path)
    } else if report.written {
        format!("capabilities: wrote {}\n", report.path)
    } else {
        format!(
            "capabilities: {} is stale; run `ruststack capabilities`\n",
            report.path
        )
    }
}

/// A value that is not relative to a CLI root: `~/...` or an absolute path.
fn is_rooted(value: &str) -> bool {
    value == "~" || value.starts_with("~/") || Path::new(value).is_absolute()
}

/// Plain YAML mapping key (no quoting or nesting needed).
fn is_yaml_key(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub(crate) fn expand_home(value: &str, home: &Path) -> PathBuf {
    match value.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if value == "~" => home.to_path_buf(),
        None => PathBuf::from(value),
    }
}

/// A `..` component, including the Windows-normalized spellings
/// (`.. `, `...`) that the OS collapses to `..`.
fn is_parent_component(part: &str) -> bool {
    part.starts_with('.') && part.contains("..") && part.trim_end_matches([' ', '.']).is_empty()
}

fn has_parent_component(value: &str) -> bool {
    value.split(['/', '\\']).any(is_parent_component)
}

/// Matrix paths are `/`-separated on every platform; a backslash is a
/// literal character that install would create in a file name, so it is
/// rejected instead of being silently treated as a separator.
pub(crate) fn safe_relative(value: &str) -> bool {
    if value.trim().is_empty() || value.contains('\\') {
        return false;
    }
    // A leading `/` is rooted even on Windows, where `Path::is_absolute`
    // is false without a drive prefix.
    if value.starts_with('/') || Path::new(value).is_absolute() {
        return false;
    }
    let bytes = value.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive {
        return false;
    }
    !has_parent_component(value)
}

/// `~`, `~/...` or an absolute path, without `..` and without a bare
/// `~user` prefix (which is not expanded and would land in the cwd).
pub(crate) fn safe_root(value: &str) -> bool {
    if value == "~" {
        return true;
    }
    if let Some(rest) = value.strip_prefix("~/") {
        // `home.join(rest)` discards home when rest is rooted ("~//tmp",
        // "~/\evil", "~/C:\evil"), so the remainder must be relative.
        return safe_relative(rest);
    }
    if value.starts_with('~') || value.contains('\\') {
        return false;
    }
    Path::new(value).is_absolute() && !has_parent_component(value)
}

/// Skills directory that contains `destination`, if any.
fn inside_skills_dir(destination: &str, roots: &[String]) -> Option<String> {
    let destination = normalize_destination(destination);
    roots.iter().find_map(|root| {
        (!root.is_empty() && (destination == *root || destination.starts_with(&format!("{root}/"))))
            .then(|| root.clone())
    })
}

/// Lexical normalization for duplicate detection: no `.` or empty
/// components. Matrix paths use `/` (backslashes are rejected), so that is
/// the only separator normalized, matching what install writes.
pub(crate) fn normalize_destination(value: &str) -> String {
    value
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn check_relative(label: &str, value: &str, errors: &mut Vec<String>) {
    if value.trim().is_empty() {
        errors.push(format!("capabilities: {label} must not be empty"));
        return;
    }
    if !safe_relative(value) {
        errors.push(format!(
            "capabilities: {label} must be a relative `/`-separated path without `..`, backslashes or a Windows drive/root (got `{value}`)"
        ));
    }
}

fn code(value: &str) -> String {
    format!("`{value}`")
}

fn optional_code(value: Option<&str>) -> String {
    value.map(code).unwrap_or_else(|| "-".to_string())
}

fn skills_cell(directories: &[String], status: Verification) -> String {
    if !directories.is_empty() {
        directories
            .iter()
            .map(|directory| code(directory))
            .collect::<Vec<_>>()
            .join(", ")
    } else if status.is_verified() {
        "-".to_string()
    } else {
        "unverified".to_string()
    }
}

fn merge_cell(merge: &ConfigMerge) -> String {
    match (merge.path(), merge.key.as_deref(), merge.value.as_deref()) {
        (Some(path), Some(key), Some(value)) => format!("{} `{key}: {value}`", code(path)),
        _ => "unverified".to_string(),
    }
}

fn global_root_cell(root: &GlobalRoot) -> String {
    if !root.status.is_verified() {
        return "unverified".to_string();
    }
    let default = root.default.as_deref().unwrap_or("-");
    match &root.env {
        Some(env) => {
            let joined = match &root.join {
                Some(join) => format!("${env}/{join}"),
                None => format!("${env}"),
            };
            format!("{} (default {})", code(&joined), code(default))
        }
        None => code(default),
    }
}

fn hook_cell(hook: &HookSpec) -> String {
    match (&hook.mechanism, &hook.config) {
        (Some(mechanism), Some(config)) if mechanism == "command" => {
            let event = hook.event.as_deref().unwrap_or("-");
            let format = hook.format.as_deref().unwrap_or("-");
            format!("command at {} (`{event}`, {format})", code(config))
        }
        (Some(mechanism), Some(config)) => format!("{mechanism} at {}", code(config)),
        _ => "unverified".to_string(),
    }
}

fn mcp_cell(mcp: &McpSpec) -> String {
    match (&mcp.path, &mcp.key) {
        (Some(path), Some(key)) => format!("{} key {}", code(path), code(key)),
        _ => "unverified".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn pack_matrix() -> Capabilities {
        Capabilities::parse(include_str!("../../../adapters/capabilities.toml")).unwrap()
    }

    #[test]
    fn the_pack_matrix_covers_every_target_with_existing_templates() {
        let fixture = project_with_sources(Vec::new());
        let capabilities = pack_matrix();
        let errors = capabilities.validate(&fixture.project);
        assert!(errors.is_empty(), "{errors:?}");
        for target in Target::all() {
            assert!(
                capabilities.get(target).is_some(),
                "missing {}",
                target.label()
            );
        }
        assert!(capabilities.get(Target::All).is_none());
    }

    #[test]
    fn rejects_a_missing_entry_field() {
        let text = r#"
schema_version = 1

[[target]]
name = "opencode"
verified_at = "2026-12-13"
doc_url = "https://example.com"
"#;
        assert!(Capabilities::parse(text).is_err());
    }

    #[test]
    fn rejects_a_target_without_entry() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        capabilities.targets.retain(|cap| cap.name != "claude");
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("missing target `claude`")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_duplicate_and_unknown_targets() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        capabilities.targets.push(capabilities.targets[0].clone());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate target `opencode`")),
            "{errors:?}"
        );

        let mut capabilities = pack_matrix();
        capabilities.targets[0].name = "nope".to_string();
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("unknown target `nope`")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("missing target `opencode`")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_a_referenced_template_that_does_not_exist() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        capabilities.targets[0].adapters[0].template = "adapters/nope.md".to_string();
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("adapter template `adapters/nope.md` does not exist")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_an_invalid_verified_at() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        capabilities.targets[0].verified_at = "yesterday".to_string();
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("YYYY-MM-DD")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_paths_on_unverified_capabilities() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        capabilities.targets[0].mcp.path = Some("mcp.json".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("unverified mcp")),
            "{errors:?}"
        );
    }

    #[test]
    fn renders_every_target_and_marks_unverified_capabilities() {
        let doc = pack_matrix().render_markdown();
        for target in Target::all() {
            assert!(
                doc.contains(&format!("### {}", target.label())),
                "missing {}",
                target.label()
            );
        }
        assert!(doc.contains("unverified"));
        assert!(doc.contains("`$XDG_CONFIG_HOME/opencode`"));
    }

    #[test]
    fn generated_doc_is_written_and_checked() {
        let fixture = project_with_sources(Vec::new());
        assert!(!write_doc(&fixture.project, true).unwrap().up_to_date);
        assert!(write_doc(&fixture.project, false).unwrap().written);
        assert!(write_doc(&fixture.project, true).unwrap().up_to_date);

        // A matrix change makes the generated document stale again.
        let path = fixture.project.path(CAPABILITIES_PATH);
        let text = fs::read_to_string(&path).unwrap().replace(
            "verified_at = \"2026-12-13\"",
            "verified_at = \"2026-12-14\"",
        );
        fs::write(&path, text).unwrap();
        assert!(!write_doc(&fixture.project, true).unwrap().up_to_date);
    }

    #[test]
    fn expands_the_home_prefix() {
        let home = Path::new("/home/demo");
        assert_eq!(
            expand_home("~/.claude", home),
            PathBuf::from("/home/demo/.claude")
        );
        assert_eq!(expand_home("/abs", home), PathBuf::from("/abs"));
    }

    #[test]
    fn rejects_escaping_global_roots() {
        let fixture = project_with_sources(Vec::new());
        for (field, value) in [
            ("default", "~/../escape"),
            ("default", "~foo"),
            ("default", "~//tmp/opencode/escape"),
            ("default", r"~/\evil"),
            ("default", r"~/C:\evil"),
            ("join", "/tmp/escape"),
        ] {
            let mut capabilities = pack_matrix();
            let root = &mut capabilities.targets[0].global_root;
            match field {
                "default" => root.default = Some(value.to_string()),
                "join" => root.join = Some(value.to_string()),
                _ => unreachable!(),
            }
            let errors = capabilities.validate(&fixture.project);
            assert!(
                errors.iter().any(|error| error.contains("global_root")),
                "{field}={value}: {errors:?}"
            );
            // Resolution refuses the value even without validation.
            assert_eq!(
                capabilities.targets[0]
                    .global_root
                    .resolve(Path::new("/home/demo"), |_| None),
                None,
                "{field}={value} must not resolve"
            );
        }
    }

    #[test]
    fn rejects_adapter_templates_outside_the_pack() {
        let fixture = project_with_sources(Vec::new());
        for template in ["/etc/passwd", "../secret.txt"] {
            let mut capabilities = pack_matrix();
            capabilities.targets[0].adapters[0].template = template.to_string();
            let errors = capabilities.validate(&fixture.project);
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("adapter template") && error.contains("relative")),
                "{template}: {errors:?}"
            );
        }
    }

    #[test]
    fn rejects_conflicting_adapter_destinations() {
        let fixture = project_with_sources(Vec::new());

        // Same target: two templates would write AGENTS.md.
        let mut capabilities = pack_matrix();
        let amp = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "amp")
            .unwrap();
        amp.adapters.push(AdapterTemplate {
            template: "adapters/CLAUDE.md".to_string(),
            project: Some("AGENTS.md".to_string()),
            global: None,
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate project destination `AGENTS.md`")),
            "{errors:?}"
        );

        // Across targets: amp would clobber opencode's AGENTS.md.
        let mut capabilities = pack_matrix();
        let amp = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "amp")
            .unwrap();
        amp.adapters[0].template = "adapters/CLAUDE.md".to_string();
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate project destination `AGENTS.md`")),
            "{errors:?}"
        );
    }

    #[test]
    fn duplicate_destinations_are_lexically_normalized() {
        let fixture = project_with_sources(Vec::new());

        // "sub//AGENTS.md" is the same file as "sub/AGENTS.md".
        let mut capabilities = pack_matrix();
        let amp = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "amp")
            .unwrap();
        amp.adapters.push(AdapterTemplate {
            template: "adapters/AGENTS.md".to_string(),
            project: Some("sub/AGENTS.md".to_string()),
            global: None,
        });
        amp.adapters.push(AdapterTemplate {
            template: "adapters/CLAUDE.md".to_string(),
            project: Some("sub//AGENTS.md".to_string()),
            global: None,
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate project destination")),
            "{errors:?}"
        );

        // "./AGENTS.md" is the same file as "AGENTS.md".
        let mut capabilities = pack_matrix();
        let amp = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "amp")
            .unwrap();
        amp.adapters.push(AdapterTemplate {
            template: "adapters/CLAUDE.md".to_string(),
            project: Some("./AGENTS.md".to_string()),
            global: None,
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate project destination")),
            "{errors:?}"
        );

        // The global layout normalizes the same way under one root.
        let mut capabilities = pack_matrix();
        let codex = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "codex")
            .unwrap();
        codex.adapters.push(AdapterTemplate {
            template: "adapters/AGENTS.md".to_string(),
            project: None,
            global: Some("sub/AGENTS.md".to_string()),
        });
        codex.adapters.push(AdapterTemplate {
            template: "adapters/CLAUDE.md".to_string(),
            project: None,
            global: Some("sub//AGENTS.md".to_string()),
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate global destination")),
            "{errors:?}"
        );
    }

    #[test]
    fn global_destination_conflicts_are_scoped_by_root() {
        let fixture = project_with_sources(Vec::new());

        // Gemini writes AGENTS.md under ~/.gemini: Codex writes it under
        // ~/.codex, so both may coexist.
        let mut capabilities = pack_matrix();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.adapters.push(AdapterTemplate {
            template: "adapters/GEMINI.md".to_string(),
            project: None,
            global: Some("AGENTS.md".to_string()),
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(errors.is_empty(), "{errors:?}");

        // Sharing Codex's root makes the same destination a real conflict.
        let mut capabilities = pack_matrix();
        let codex_root = capabilities
            .targets
            .iter()
            .find(|capability| capability.name == "codex")
            .unwrap()
            .global_root
            .clone();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.global_root = codex_root;
        gemini.adapters.push(AdapterTemplate {
            template: "adapters/GEMINI.md".to_string(),
            project: None,
            global: Some("AGENTS.md".to_string()),
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate global destination")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_windows_paths() {
        let fixture = project_with_sources(Vec::new());
        for value in [
            r"C:\evil\rust-sync.md",
            r"..\evil\rust-sync.md",
            ".. /evil",
            ".. ",
        ] {
            for field in ["template", "project"] {
                let mut capabilities = pack_matrix();
                let adapter = &mut capabilities.targets[0].adapters[0];
                match field {
                    "template" => adapter.template = value.to_string(),
                    "project" => adapter.project = Some(value.to_string()),
                    _ => unreachable!(),
                }
                let errors = capabilities.validate(&fixture.project);
                assert!(
                    errors.iter().any(|error| error.contains("relative")),
                    "{field}={value}: {errors:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_global_capabilities_without_a_global_root() {
        let fixture = project_with_sources(Vec::new());

        let mut capabilities = pack_matrix();
        let zed = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "zed")
            .unwrap();
        zed.adapters[0].global = Some("rules.md".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("requires a verified global_root")),
            "{errors:?}"
        );

        let mut capabilities = pack_matrix();
        let zed = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "zed")
            .unwrap();
        zed.skills = SkillsDirs {
            status: Verification::Verified,
            project: Vec::new(),
            global: vec!["skills".to_string()],
        };
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("requires a verified global_root")),
            "{errors:?}"
        );
    }

    #[test]
    fn capabilities_check_validates_the_matrix_before_the_doc() {
        for (from, to, expected) in [
            (
                r#"name = "opencode""#,
                r#"name = "nope""#,
                "unknown target `nope`",
            ),
            (
                r#"verified_at = "2026-12-13""#,
                r#"verified_at = "bad""#,
                "YYYY-MM-DD",
            ),
        ] {
            let fixture = project_with_sources(Vec::new());
            let path = fixture.project.path(CAPABILITIES_PATH);
            let text = fs::read_to_string(&path).unwrap().replace(from, to);
            fs::write(&path, text).unwrap();
            let err = write_doc(&fixture.project, true).unwrap_err().to_string();
            assert!(err.contains(expected), "{expected}: {err}");
        }
    }

    #[test]
    fn rejects_rooted_paths_on_every_platform() {
        // Windows does not consider "/foo" absolute, so the check must not
        // depend on Path::is_absolute.
        for value in ["/foo", r"\foo", r"C:/foo", "sub/.. /file"] {
            assert!(!safe_relative(value), "{value} must be rejected");
        }
        assert!(!safe_root("~//tmp"));
        assert!(!safe_root(r"~/\evil"));
        assert!(!safe_root(r"~/C:\evil"));
    }

    #[test]
    fn rejects_backslashes_in_matrix_paths() {
        let fixture = project_with_sources(Vec::new());
        for value in [r"sub\AGENTS.md", r"sub\\dir\AGENTS.md"] {
            let mut capabilities = pack_matrix();
            capabilities.targets[0].adapters[0].project = Some(value.to_string());
            let errors = capabilities.validate(&fixture.project);
            assert!(
                errors.iter().any(|error| error.contains("backslashes")),
                "{value}: {errors:?}"
            );
        }

        // Global roots follow the same rule.
        let mut capabilities = pack_matrix();
        capabilities.targets[0].global_root.default = Some(r"~/sub\dir".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("global_root")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_adapters_inside_skills_directories() {
        let fixture = project_with_sources(Vec::new());

        // Project layout: the adapter would overwrite a portable skill.
        let mut capabilities = pack_matrix();
        let opencode = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "opencode")
            .unwrap();
        opencode.adapters.push(AdapterTemplate {
            template: "adapters/AGENTS.md".to_string(),
            project: Some(".opencode/skills/rust-core/extra.md".to_string()),
            global: None,
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("inside the skills directory")),
            "{errors:?}"
        );

        // Global layout: same rule under the CLI root.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.adapters.push(AdapterTemplate {
            template: "adapters/CLAUDE.md".to_string(),
            project: None,
            global: Some("skills/extra.md".to_string()),
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("inside the skills directory")),
            "{errors:?}"
        );
    }

    #[test]
    fn resolves_shared_and_rooted_global_skills() {
        let fixture = project_with_sources(Vec::new());
        let capabilities = pack_matrix();
        let home = Path::new("/home/demo");

        let codex = capabilities.get(Target::Codex).unwrap();
        assert_eq!(
            codex
                .skills
                .resolve_global(Path::new("/home/demo/.codex"), home),
            vec![PathBuf::from("/home/demo/.agents/skills")]
        );
        let gemini = capabilities.get(Target::Gemini).unwrap();
        assert_eq!(
            gemini
                .skills
                .resolve_global(Path::new("/home/demo/.gemini"), home),
            vec![PathBuf::from("/home/demo/.gemini/skills")]
        );
        assert!(capabilities.validate(&fixture.project).is_empty());
    }

    #[test]
    fn rejects_bad_skills_directories() {
        let fixture = project_with_sources(Vec::new());

        // "./x" and "x" are the same directory.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.skills.project = vec![".claude/skills".to_string(), "./.claude/skills".to_string()];
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate skills.project")),
            "{errors:?}"
        );

        // A project skills path is never home-relative.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.skills.project = vec!["~/.claude/skills".to_string()];
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("no `~`")),
            "{errors:?}"
        );

        // Global entries must not escape their root.
        let mut capabilities = pack_matrix();
        let codex = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "codex")
            .unwrap();
        codex.skills.global = vec!["~/../escape".to_string()];
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("skills.global")),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_skills_under_an_adapter_destination() {
        let fixture = project_with_sources(Vec::new());
        let mut capabilities = pack_matrix();
        let zed = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "zed")
            .unwrap();
        zed.skills.project = vec![".rules/skills".to_string()];
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("nested under the adapter destination")),
            "{errors:?}"
        );
    }

    #[test]
    fn validates_the_merge_config() {
        let fixture = project_with_sources(Vec::new());
        assert!(pack_matrix().validate(&fixture.project).is_empty());

        // An unverified merge must not carry a path.
        let mut capabilities = pack_matrix();
        let aider = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "aider")
            .unwrap();
        aider.merge.status = Verification::Unverified;
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("unverified merge")),
            "{errors:?}"
        );

        // The same target cannot copy and merge the same file.
        let mut capabilities = pack_matrix();
        let aider = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "aider")
            .unwrap();
        aider.merge.path = Some("CONVENTIONS.md".to_string());
        aider.adapters.push(AdapterTemplate {
            template: "adapters/aider/CONVENTIONS.md".to_string(),
            project: Some("CONVENTIONS.md".to_string()),
            global: None,
        });
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("already installed by an adapter")),
            "{errors:?}"
        );

        // Nor can another target's adapter clobber the merged file.
        let mut capabilities = pack_matrix();
        let aider = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "aider")
            .unwrap();
        aider.merge.path = Some(".rules".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("collides with")),
            "{errors:?}"
        );
    }

    #[test]
    fn env_overrides_are_explicit_in_validate_with_roots() {
        let fixture = project_with_sources(Vec::new());

        // Give Gemini a global AGENTS.md, the same destination as Codex.
        let mut capabilities = pack_matrix();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.instructions.global = Some("AGENTS.md".to_string());
        gemini.adapters[0].global = Some("AGENTS.md".to_string());

        // Deterministic validation uses the declared roots: no conflict, and
        // capabilities --check uses the same semantics.
        assert!(capabilities.validate(&fixture.project).is_empty());

        // CODEX_HOME aliasing Gemini's root is only visible to callers that
        // opt into the process environment.
        let env = GlobalEnv {
            home: PathBuf::from("/home/demo"),
            vars: BTreeMap::from([(
                "CODEX_HOME".to_string(),
                PathBuf::from("/home/demo/.gemini"),
            )]),
        };
        let errors = capabilities.validate_with_roots(&fixture.project, &env);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("duplicate global destination")),
            "{errors:?}"
        );
    }

    #[test]
    fn hook_specs_are_validated() {
        let fixture = project_with_sources(Vec::new());

        // The shipped matrix is valid: plugin hooks point at an adapter
        // destination and command hooks at a merged settings file.
        assert!(pack_matrix().validate(&fixture.project).is_empty());

        // A command hook without an event or agent is rejected.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.hook.event = None;
        claude.hook.agent = None;
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors.iter().any(|error| error.contains("needs an event")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.contains("needs an agent")),
            "{errors:?}"
        );

        // A command hook cannot share a destination with an adapter.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.hook.config = Some("CLAUDE.md".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("collides with an adapter destination")),
            "{errors:?}"
        );

        // An unknown agent has no output format.
        let mut capabilities = pack_matrix();
        let claude = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "claude")
            .unwrap();
        claude.hook.agent = Some("nope".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("has no hook output format")),
            "{errors:?}"
        );

        // An unverified hook carries no mechanism or config.
        let mut capabilities = pack_matrix();
        let codex = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "codex")
            .unwrap();
        codex.hook.mechanism = Some("command".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("unverified hook must not declare")),
            "{errors:?}"
        );
    }

    #[test]
    fn verified_hooks_render_their_event_and_doc_link() {
        let rendered = pack_matrix().render_markdown();
        assert!(
            rendered.contains("command at `.claude/settings.json` (`UserPromptSubmit`, json)"),
            "{rendered}"
        );
        assert!(rendered.contains("https://docs.anthropic.com/en/docs/claude-code/hooks"));
        assert!(rendered.contains("plugin at `.opencode/plugins/rust-super-skills/index.js`"));
    }

    #[test]
    fn hook_entries_reject_empty_matchers_and_cross_target_collisions() {
        let fixture = project_with_sources(Vec::new());

        let mut capabilities = pack_matrix();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.hook.matcher = Some(String::new());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("hook.matcher must not be empty")),
            "{errors:?}"
        );

        // Two command hooks cannot share one settings file.
        let mut capabilities = pack_matrix();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.hook.config = Some(".claude/settings.json".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("also used by `claude`")),
            "{errors:?}"
        );

        // Nor can a hook config be an adapter destination of another target.
        let mut capabilities = pack_matrix();
        let gemini = capabilities
            .targets
            .iter_mut()
            .find(|capability| capability.name == "gemini")
            .unwrap();
        gemini.hook.config = Some("AGENTS.md".to_string());
        let errors = capabilities.validate(&fixture.project);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("collides with") && error.contains("AGENTS.md")),
            "{errors:?}"
        );
    }
}
