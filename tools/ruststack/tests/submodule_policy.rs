//! Repository policy: public CI must never require the private docs submodule.
//!
//! These are pure filesystem checks (no network, no subprocesses), so they run
//! on every platform and in shallow or partial checkouts.

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|error| panic!("cannot resolve workspace root: {error}"))
}

fn read_workspace_file(relative: &str) -> String {
    let path = workspace_root().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Returns the `url` declared for `[submodule "<name>"]` in `.gitmodules`.
fn submodule_url(name: &str) -> Option<String> {
    let gitmodules = read_workspace_file(".gitmodules");
    let header = format!("[submodule \"{name}\"]");
    let mut in_section = false;
    for line in gitmodules.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == header;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "url" {
            return Some(value.trim().to_string());
        }
    }
    None
}

/// Every workflow file as `(relative path, contents)`, sorted by path.
fn workflow_files() -> Vec<(String, String)> {
    let directory = workspace_root().join(".github/workflows");
    let entries = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()));
    let mut workflows = Vec::new();
    for entry in entries {
        let path = entry.expect("read workflow directory entry").path();
        let is_workflow = path
            .extension()
            .is_some_and(|extension| extension == "yml" || extension == "yaml");
        if !is_workflow {
            continue;
        }
        let name = format!(
            ".github/workflows/{}",
            path.file_name()
                .expect("workflow file name")
                .to_string_lossy()
        );
        let contents = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        workflows.push((name, contents));
    }
    workflows.sort();
    assert!(
        !workflows.is_empty(),
        "no workflow files found under .github/workflows"
    );
    workflows
}

#[test]
fn gitmodules_keeps_public_docs_public_and_internal_docs_private() {
    let public = submodule_url("docs/public")
        .expect(".gitmodules must declare [submodule \"docs/public\"] with a url");
    assert!(
        public.starts_with("https://github.com/"),
        ".gitmodules: docs/public must be fetched anonymously over https://github.com/, found {public:?}"
    );

    let internal = submodule_url("docs/internal")
        .expect(".gitmodules must declare [submodule \"docs/internal\"] with a url");
    assert!(
        internal.starts_with("git@github.com:"),
        ".gitmodules: docs/internal must stay private over SSH (git@github.com:...), found {internal:?}"
    );
}

#[test]
fn workflows_never_reference_the_internal_docs_submodule() {
    for (file, contents) in workflow_files() {
        for (index, line) in contents.lines().enumerate() {
            assert!(
                !line.contains("docs/internal"),
                "{file}:{} mentions docs/internal; public CI has no access to the private docs submodule",
                index + 1
            );
        }
    }
}

#[test]
fn workflows_never_checkout_submodules() {
    for (file, contents) in workflow_files() {
        for (index, line) in contents.lines().enumerate() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            if key.trim() != "submodules" {
                continue;
            }
            let value = value
                .split('#')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches(['"', '\'']);
            assert!(
                value == "false",
                "{file}:{} sets `submodules: {value}`; only `submodules: false` (or omitting the key) is allowed because any other value may clone the private docs/internal submodule",
                index + 1
            );
        }
    }
}

#[test]
fn workflows_never_recurse_into_submodules() {
    for (file, contents) in workflow_files() {
        for (index, line) in contents.lines().enumerate() {
            assert!(
                !line.contains("--recurse-submodules"),
                "{file}:{} uses --recurse-submodules; only the public docs submodule may be fetched",
                index + 1
            );
            assert!(
                !(line.contains("git submodule update") && line.contains("--recursive")),
                "{file}:{} runs a recursive `git submodule update`; only the public docs submodule may be fetched",
                index + 1
            );
        }
    }
}

#[test]
fn ci_only_initializes_the_public_docs_submodule() {
    const FILE: &str = ".github/workflows/ci.yml";
    let contents = read_workspace_file(FILE);
    for (index, line) in contents.lines().enumerate() {
        if !(line.contains("git submodule update") && line.contains("--init")) {
            continue;
        }
        assert!(
            line.contains("docs/public"),
            "{FILE}:{} runs `git submodule update --init` without an explicit docs/public path; that initializes every submodule, including the private docs/internal",
            index + 1
        );
        assert!(
            !line.contains("docs/internal"),
            "{FILE}:{} initializes docs/internal; CI must only fetch the public docs submodule",
            index + 1
        );
    }
}
