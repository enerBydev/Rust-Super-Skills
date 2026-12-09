//! End-to-end tests of the `ruststack` binary. Real-pack tests prove the
//! shipped contract; temporary packs prove failure modes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ruststack"))
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run ruststack")
}

/// Minimal pack for side-effect tests, kept outside the real repository.
fn test_pack() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("SKILL.md"),
        "---\nname: rust-super-skills\ndescription: router\ntriggers: [rust]\nrelated: []\n---\n# Router\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sources")).unwrap();
    std::fs::write(dir.path().join("sources/sources.toml"), "").unwrap();
    dir
}

#[test]
fn validates_the_real_pack() {
    let root = workspace_root();
    let output = run(&root, &["validate"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("validate:"), "{stdout}");
    assert!(stdout.contains("0 errors"), "{stdout}");
}

#[test]
fn status_json_is_machine_readable() {
    let root = workspace_root();
    let output = run(&root, &["--json", "status"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["sources"].is_array());
    assert!(value["stale_after_days"].is_number());
}

#[test]
fn feedback_roundtrip_writes_jsonl() {
    let pack = test_pack();
    let output = run(
        pack.path(),
        &["feedback", "missing tokio docs", "--kind", "gap"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = std::fs::read_to_string(pack.path().join("inbox/feedback.jsonl")).unwrap();
    assert!(content.contains("missing tokio docs"));
}

#[test]
fn install_into_explicit_destination() {
    let root = workspace_root();
    let dest = tempfile::tempdir().unwrap();
    let output = run(
        &root,
        &[
            "install",
            "--target",
            "claude",
            "--dest",
            dest.path().to_str().unwrap(),
            "--force",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dest.path().join("CLAUDE.md").is_file());
    assert!(dest.path().join(".claude/skills/dioxus/SKILL.md").is_file());
    assert!(dest.path().join(".claude/commands/rust-sync.md").is_file());
}

#[test]
fn eval_and_index_check_pass_on_the_real_pack() {
    let root = workspace_root();
    assert!(run(&root, &["eval"]).status.success());
    assert!(run(&root, &["index", "--check"]).status.success());
}

#[test]
fn validate_fails_on_a_broken_pack() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), "---\nname: wrong\n---\n").unwrap();
    std::fs::create_dir_all(dir.path().join("sources")).unwrap();
    std::fs::write(dir.path().join("sources/sources.toml"), "").unwrap();
    let output = run(dir.path(), &["validate"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("router name must be"), "{stdout}");
}

/// A pack with one stale source tree and lock entry, but no declared sources.
fn pack_with_stale_source() -> tempfile::TempDir {
    let pack = test_pack();
    std::fs::create_dir_all(pack.path().join("references/core/gone")).unwrap();
    std::fs::write(pack.path().join("references/core/gone/x.md"), "x").unwrap();
    std::fs::create_dir_all(pack.path().join(".ruststack")).unwrap();
    std::fs::write(
        pack.path().join(".ruststack/lock.json"),
        r#"{"version":1,"sources":{"gone":{"fetched_at":"2026-01-01T00:00:00Z","hash":"h","files":1,"bytes":1}}}"#,
    )
    .unwrap();
    pack
}

#[test]
fn fetch_prune_removes_stale_sources_and_lock_entries() {
    let pack = pack_with_stale_source();
    let output = run(pack.path(), &["fetch", "--prune"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!pack.path().join("references/core/gone").exists());
    let lock = std::fs::read_to_string(pack.path().join(".ruststack/lock.json")).unwrap();
    assert!(!lock.contains("gone"), "{lock}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("prune: gone"), "{stdout}");
}

#[test]
fn fetch_prune_dry_run_reports_without_deleting() {
    let pack = pack_with_stale_source();
    let output = run(pack.path(), &["fetch", "--prune", "--dry-run"]);
    assert!(output.status.success());
    assert!(pack.path().join("references/core/gone/x.md").is_file());
    let lock = std::fs::read_to_string(pack.path().join(".ruststack/lock.json")).unwrap();
    assert!(lock.contains("gone"), "{lock}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("prune: gone"), "{stdout}");
}
