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

/// Every workflow file under `root` as `(relative path, contents)`, sorted by path.
fn workflow_files_in(root: &Path) -> Vec<(String, String)> {
    let directory = root.join(".github/workflows");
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

/// The repository's workflow files.
fn workflow_files() -> Vec<(String, String)> {
    workflow_files_in(&workspace_root())
}

/// Workflow lines with shell `\` continuations joined.
///
/// Returns `(1-based line number of the start, joined text)`. YAML structure is
/// still line-oriented, but shell commands split over several lines must be
/// judged as one command.
fn logical_lines(contents: &str) -> Vec<(usize, String)> {
    let mut logical = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for (index, line) in contents.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim_end();
        let continues = trimmed.ends_with('\\');
        let piece = trimmed.strip_suffix('\\').unwrap_or(trimmed);

        if let Some((_, text)) = current.as_mut() {
            text.push(' ');
            text.push_str(piece.trim_start());
        } else if continues {
            current = Some((number, piece.to_string()));
            continue;
        } else {
            logical.push((number, line.to_string()));
            continue;
        }

        if !continues && let Some(entry) = current.take() {
            logical.push(entry);
        }
    }
    if let Some(entry) = current {
        logical.push(entry);
    }
    logical
}

/// Every `submodules:` key (block mapping or inline mapping such as
/// `with: { submodules: recursive }`) whose value is not the literal `false`.
fn submodule_checkout_violations(workflows: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for (file, contents) in workflows {
        for (index, line) in contents.lines().enumerate() {
            let code = line.split('#').next().unwrap_or_default();
            let mut rest = code;
            while let Some(position) = rest.find("submodules") {
                let after = rest[position + "submodules".len()..].trim_start();
                let after = after
                    .strip_prefix(['"', '\''])
                    .unwrap_or(after)
                    .trim_start();
                if let Some(value) = after.strip_prefix(':') {
                    let value = value
                        .split([',', '}'])
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .trim_matches(['"', '\'']);
                    if value != "false" {
                        violations.push(format!(
                            "{file}:{} sets `submodules: {value}`; only `submodules: false` (or omitting the key) is allowed because any other value may clone the private docs/internal submodule",
                            index + 1
                        ));
                    }
                }
                rest = &rest[position + "submodules".len()..];
            }
        }
    }
    violations
}

/// `git clone`/`git submodule` invocations that recurse into every submodule.
fn recursive_submodule_violations(workflows: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for (file, contents) in workflows {
        for (number, line) in logical_lines(contents) {
            if line.contains("--recurse-submodules") {
                violations.push(format!(
                    "{file}:{number} uses --recurse-submodules; only the public docs submodule may be fetched"
                ));
                continue;
            }
            let git_command = line.contains("git clone") || line.contains("git submodule");
            if git_command && line.contains("--recursive") {
                violations.push(format!(
                    "{file}:{number} passes --recursive to a git clone/submodule command; only the public docs submodule may be fetched"
                ));
            }
        }
    }
    violations
}

/// Flags of `git submodule` commands that consume the next token as a value.
const SUBMODULE_VALUE_FLAGS: &[&str] = &[
    "--depth",
    "--reference",
    "--reference-if-able",
    "--jobs",
    "-j",
];

/// Positional arguments (pathspecs) of a `git submodule` command, ignoring
/// the subcommand and every flag together with its value.
fn submodule_pathspecs(command: &str) -> Vec<&str> {
    let mut pathspecs = Vec::new();
    let mut skip_value = false;
    for token in command
        .split_whitespace()
        .skip_while(|token| *token != "submodule")
    {
        if skip_value {
            skip_value = false;
            continue;
        }
        if token.starts_with('-') {
            skip_value = SUBMODULE_VALUE_FLAGS.contains(&token);
        } else if !matches!(token, "git" | "submodule" | "init" | "update") {
            pathspecs.push(token.trim_matches(['"', '\'']).trim_end_matches('/'));
        }
    }
    pathspecs
}

/// `git submodule init`/`git submodule update --init` invocations whose only
/// pathspec is not exactly `docs/public`, or that name `docs/internal`.
fn implicit_submodule_init_violations(workflows: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for (file, contents) in workflows {
        for (number, line) in logical_lines(contents) {
            for command in line.split(['&', ';', '|']) {
                let initializes = command.contains("git submodule init")
                    || (command.contains("git submodule update") && command.contains("--init"));
                if !initializes {
                    continue;
                }
                if submodule_pathspecs(command) != ["docs/public"] {
                    violations.push(format!(
                        "{file}:{number} initializes submodules without an explicit docs/public pathspec; that initializes every submodule, including the private docs/internal"
                    ));
                }
                if command.contains("docs/internal") {
                    violations.push(format!(
                        "{file}:{number} initializes docs/internal; CI must only fetch the public docs submodule"
                    ));
                }
            }
        }
    }
    violations
}

fn assert_no_violations(violations: Vec<String>) {
    assert!(
        violations.is_empty(),
        "submodule policy violations:\n{}",
        violations.join("\n")
    );
}

/// A throwaway workspace root containing a `.github/workflows` directory.
struct WorkflowFixture {
    root: PathBuf,
}

impl WorkflowFixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "ruststack-submodule-policy-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".github/workflows"))
            .unwrap_or_else(|error| panic!("cannot create fixture {}: {error}", root.display()));
        Self { root }
    }

    fn write_workflow(&self, name: &str, contents: &str) {
        let path = self.root.join(".github/workflows").join(name);
        fs::write(&path, contents)
            .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    }

    fn workflows(&self) -> Vec<(String, String)> {
        workflow_files_in(&self.root)
    }
}

impl Drop for WorkflowFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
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
    assert_no_violations(submodule_checkout_violations(&workflow_files()));
}

#[test]
fn workflows_never_recurse_into_submodules() {
    assert_no_violations(recursive_submodule_violations(&workflow_files()));
}

#[test]
fn workflows_only_initialize_the_public_docs_submodule() {
    assert_no_violations(implicit_submodule_init_violations(&workflow_files()));
}

#[test]
fn checkout_guard_rejects_inline_mapping() {
    let fixture = WorkflowFixture::new("checkout-inline-mapping");
    fixture.write_workflow(
        "inline.yml",
        "steps:\n  - uses: actions/checkout@v7\n    with: { submodules: recursive }\n",
    );
    let violations = submodule_checkout_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "inline `submodules: recursive` must be rejected: {violations:?}"
    );
}

#[test]
fn checkout_guard_accepts_inline_mapping_with_false() {
    let fixture = WorkflowFixture::new("checkout-inline-mapping-false");
    fixture.write_workflow(
        "inline.yml",
        "steps:\n  - uses: actions/checkout@v7\n    with: { submodules: false }\n",
    );
    assert_no_violations(submodule_checkout_violations(&fixture.workflows()));
}

#[test]
fn init_guard_rejects_implicit_init_in_any_workflow() {
    let fixture = WorkflowFixture::new("init-implicit");
    fixture.write_workflow(
        "link-check.yml",
        "jobs:\n  link:\n    steps:\n      - run: git submodule update --init\n",
    );
    let violations = implicit_submodule_init_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "`git submodule update --init` without a pathspec must be rejected in every workflow: {violations:?}"
    );
}

#[test]
fn init_guard_rejects_internal_pathspec() {
    let fixture = WorkflowFixture::new("init-internal");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git submodule update --init docs/internal\n",
    );
    let violations = implicit_submodule_init_violations(&fixture.workflows());
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("docs/internal")),
        "initializing docs/internal must be rejected: {violations:?}"
    );
}

#[test]
fn init_guard_rejects_flag_value_masquerading_as_pathspec() {
    let fixture = WorkflowFixture::new("init-reference");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git submodule update --init --reference docs/public\n",
    );
    let violations = implicit_submodule_init_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "`--reference docs/public` is a flag value, not a pathspec, and must be rejected: {violations:?}"
    );
}

#[test]
fn init_guard_rejects_second_command_on_the_same_line() {
    let fixture = WorkflowFixture::new("init-second-command");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git submodule update --init docs/public && git submodule update --init\n",
    );
    let violations = implicit_submodule_init_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "a trailing implicit init must be rejected even when docs/public appears earlier on the line: {violations:?}"
    );
}

#[test]
fn init_guard_accepts_public_pathspec_with_extra_flags() {
    let fixture = WorkflowFixture::new("init-public");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git submodule update --init --depth 1 docs/public\n",
    );
    assert_no_violations(implicit_submodule_init_violations(&fixture.workflows()));
}

#[test]
fn recursive_guard_rejects_git_clone_recursive() {
    let fixture = WorkflowFixture::new("clone-recursive");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git clone --recursive https://example.com/repo.git\n",
    );
    let violations = recursive_submodule_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "`git clone --recursive` must be rejected: {violations:?}"
    );
}

#[test]
fn recursive_guard_rejects_continued_git_clone_recursive() {
    let fixture = WorkflowFixture::new("clone-recursive-continued");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: |\n          git clone \\\n            --recursive https://example.com/repo.git\n",
    );
    let violations = recursive_submodule_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "a `--recursive` continued onto the next line must still be rejected: {violations:?}"
    );
}

#[test]
fn recursive_guard_rejects_recursive_submodule_update() {
    let fixture = WorkflowFixture::new("submodule-update-recursive");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git submodule update --init --recursive docs/public\n",
    );
    let violations = recursive_submodule_violations(&fixture.workflows());
    assert_eq!(
        violations.len(),
        1,
        "`git submodule update --recursive` must be rejected even with a docs/public pathspec: {violations:?}"
    );
}

#[test]
fn recursive_guard_accepts_plain_clone() {
    let fixture = WorkflowFixture::new("clone-plain");
    fixture.write_workflow(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - run: git clone https://example.com/repo.git\n",
    );
    assert_no_violations(recursive_submodule_violations(&fixture.workflows()));
}
