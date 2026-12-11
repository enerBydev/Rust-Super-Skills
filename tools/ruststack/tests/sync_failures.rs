//! Behavioural test for `scripts/sync-failure-issues.sh` against a fake `gh`.
//!
//! The tracker is bash, so this runs on Unix only; Windows CI skips it. The
//! fake `gh` (tests/fixtures/fake-gh) keeps issue state in a temp directory,
//! which lets the test simulate human edits and real recoveries.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|error| panic!("cannot resolve workspace root: {error}"))
}

/// A temp directory with the fake `gh` on PATH and its state dir.
struct Harness {
    dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let gh = bin.join("gh");
        fs::write(&gh, include_str!("fixtures/fake-gh")).unwrap();
        let mut permissions = fs::metadata(&gh).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&gh, permissions).unwrap();
        Self { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn issue(&self, number: u32, field: &str) -> String {
        fs::read_to_string(self.state().join(format!("issues/{number}/{field}"))).unwrap()
    }

    fn set_issue_body(&self, number: u32, body: &str) {
        fs::write(self.state().join(format!("issues/{number}/body")), body).unwrap();
    }

    fn run(&self, report: &str) -> Output {
        let report_path = self.dir.path().join("report.json");
        fs::write(&report_path, report).unwrap();
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(workspace_root().join("scripts/sync-failure-issues.sh"))
            .arg(&report_path)
            .env("FAKE_GH_STATE", self.state())
            .env("FAILURE_THRESHOLD", "3")
            .env("PATH", path)
            .env_remove("GITHUB_RUN_ID")
            .output()
            .expect("run the failure tracker")
    }
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "tracker failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Minimal JSON report with one outcome, as emitted by `ruststack fetch --json`.
fn report(status: &str) -> String {
    format!(
        r#"{{"outcomes":[{{"id":"demo","domain":"core","mode":"http","status":"{status}","files":1,"bytes":5}}],"pruned":[],"files":1,"bytes":5}}"#
    )
}

#[test]
fn counts_failures_across_human_edits_and_closes_only_on_recovery() {
    let harness = Harness::new();

    assert_ok(&harness.run(&report("failed")));
    let body = harness.issue(1, "body");
    assert!(body.contains("<!-- failures: 1 -->"), "{body}");

    // A human appends a note after the hidden marker: the last marker wins.
    harness.set_issue_body(1, &format!("{body}\n\nHuman note: upstream is aware.\n"));
    assert_ok(&harness.run(&report("failed")));
    let body = harness.issue(1, "body");
    assert_eq!(
        body.matches("<!-- failures:").count(),
        1,
        "markers must not accumulate: {body}"
    );
    assert!(body.contains("<!-- failures: 2 -->"), "{body}");
    assert!(
        body.contains("Human note: upstream is aware."),
        "human edits are preserved: {body}"
    );

    // Third failure reaches the threshold and labels the issue.
    assert_ok(&harness.run(&report("failed")));
    let body = harness.issue(1, "body");
    assert!(body.contains("<!-- failures: 3 -->"), "{body}");
    assert!(harness.issue(1, "labels").contains("needs-attention"));

    // A skipped source is not a recovery: the issue must stay open.
    assert_ok(&harness.run(&report("skipped")));
    assert_eq!(harness.issue(1, "state").trim(), "open");
    // Nor is a source absent from a filtered run.
    assert_ok(&harness.run(&report("unchanged").replace("\"demo\"", "\"other\"")));
    assert_eq!(harness.issue(1, "state").trim(), "open");

    // A real successful fetch closes it.
    assert_ok(&harness.run(&report("fetched")));
    assert_eq!(harness.issue(1, "state").trim(), "closed");
    assert!(
        harness
            .issue(1, "comments")
            .contains("fetched successfully again")
    );
}
