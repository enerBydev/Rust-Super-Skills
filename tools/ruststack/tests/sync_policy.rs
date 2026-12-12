//! Repository policy: the automated knowledge sync is owned by a human and
//! repeated source failures are tracked per source.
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

/// CODEOWNERS patterns (first field) mapped to their owners.
fn codeowners_entries() -> Vec<(String, Vec<String>)> {
    read_workspace_file(".github/CODEOWNERS")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split_whitespace();
            let pattern = fields.next().expect("CODEOWNERS pattern").to_string();
            (pattern, fields.map(str::to_string).collect())
        })
        .collect()
}

#[test]
fn codeowners_covers_every_path_the_sync_pr_touches() {
    let entries = codeowners_entries();
    for path in [
        "/references/",
        "/sources/",
        "/.ruststack/",
        "/.github/workflows/",
        "/scripts/",
    ] {
        let (_, owners) = entries
            .iter()
            .find(|(pattern, _)| pattern == path)
            .unwrap_or_else(|| panic!("CODEOWNERS has no entry for {path}"));
        assert!(
            owners.iter().any(|owner| owner.starts_with('@')),
            "CODEOWNERS entry for {path} has no owner: {owners:?}"
        );
    }
}

#[test]
fn sync_pr_requests_owner_review_with_labels_and_checklist() {
    let sync = read_workspace_file(".github/workflows/sync.yml");
    assert!(
        sync.contains("--reviewer enerBydev"),
        "the sync PR must request the corpus owner's review"
    );
    assert!(
        sync.contains("--label knowledge-sync"),
        "the sync PR must be labelled for triage"
    );
    assert!(sync.contains("--base main"), "the sync PR must target main");
    assert!(
        sync.contains("Review checklist") && sync.contains("untrusted"),
        "the sync PR body must flag untrusted content and a review checklist"
    );
}

#[test]
fn repeated_source_failures_are_tracked_per_source() {
    let sync = read_workspace_file(".github/workflows/sync.yml");
    assert!(
        sync.contains("sync-failure-issues.sh"),
        "the sync workflow must run the failure tracker"
    );
    assert!(
        sync.contains("FAILURE_THRESHOLD"),
        "the failure threshold must be configurable in the workflow"
    );

    let script = read_workspace_file("scripts/sync-failure-issues.sh");
    assert!(
        script.contains("FAILURE_THRESHOLD:-3"),
        "the tracker defaults to three consecutive failures"
    );
    for expected in [
        "gh issue create",
        "gh issue edit",
        "gh issue comment",
        "gh issue close",
        "needs-attention",
        "<!-- failures:",
    ] {
        assert!(
            script.contains(expected),
            "the failure tracker is missing `{expected}`"
        );
    }
}
