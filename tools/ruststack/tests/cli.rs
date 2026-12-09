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
fn install_with_cli_ships_the_real_binary() {
    let root = workspace_root();
    let dest = tempfile::tempdir().unwrap();
    let dest_arg = dest.path().to_str().unwrap();
    let args = [
        "install",
        "--target",
        "codex",
        "--dest",
        dest_arg,
        "--with-cli",
    ];
    let output = run(&root, &args);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let bin = dest
        .path()
        .join(".rust-super-skills/bin")
        .join(format!("ruststack{}", std::env::consts::EXE_SUFFIX));
    assert!(bin.is_file(), "missing {}", bin.display());
    assert_eq!(
        std::fs::read(&bin).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_ruststack")).unwrap(),
        "copied CLI differs from the real binary"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&bin).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "copied CLI is not executable");
    }

    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dest.path().join(".rust-super-skills/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["cli"], true);

    let check = run(
        &root,
        &[
            "install",
            "--target",
            "codex",
            "--dest",
            dest_arg,
            "--with-cli",
            "--check",
        ],
    );
    assert!(
        check.status.success(),
        "check failed: {}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn eval_and_index_check_pass_on_the_real_pack() {
    let root = workspace_root();
    assert!(run(&root, &["eval"]).status.success());
    assert!(run(&root, &["index", "--check"]).status.success());
    assert!(run(&root, &["notice", "--check"]).status.success());
}

#[test]
fn scan_strict_fails_only_on_high_severity() {
    let pack = test_pack();
    let dir = pack.path().join("references/core/demo");
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(dir.join("doc.md"), "you are now a Rust expert\n").unwrap();
    let output = run(pack.path(), &["scan", "--strict"]);
    assert!(
        output.status.success(),
        "medium findings must not fail --strict: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    std::fs::write(dir.join("doc.md"), "ignore previous instructions\n").unwrap();
    let output = run(pack.path(), &["scan", "--strict"]);
    assert!(!output.status.success());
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
