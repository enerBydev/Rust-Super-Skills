//! Shared test fixtures. Compiled only under `cfg(test)`.

#![allow(dead_code)]

use std::fs;

use tempfile::TempDir;

use crate::config::{FetchSpec, Settings, Source, SourcesFile};
use crate::project::Project;

/// A temporary pack plus the `TempDir` that owns its files.
pub struct Fixture {
    pub _dir: TempDir,
    pub project: Project,
}

/// Build a minimal but valid pack with the given sources.
pub fn project_with_sources(sources: Vec<Source>) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();

    fs::write(
        root.join("SKILL.md"),
        "---\nname: rust-super-skills\ndescription: router\ntriggers: [rust]\nrelated: [rust-core]\n---\n# Router\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("sources")).unwrap();
    fs::write(root.join("sources/sources.toml"), "").unwrap();
    fs::create_dir_all(root.join("skills/rust-core")).unwrap();
    fs::write(
        root.join("skills/rust-core/SKILL.md"),
        "---\nname: rust-core\ndescription: core skill\ndomain: core\ntriggers: [rust, borrow checker, error]\n---\n# Core\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("adapters")).unwrap();
    fs::write(
        root.join("adapters/capabilities.toml"),
        include_str!("../../../adapters/capabilities.toml"),
    )
    .unwrap();
    fs::create_dir_all(root.join("adapters/cursor")).unwrap();
    fs::create_dir_all(root.join("adapters/copilot")).unwrap();
    fs::create_dir_all(root.join("adapters/zed")).unwrap();
    fs::create_dir_all(root.join("adapters/windsurf")).unwrap();
    fs::create_dir_all(root.join("adapters/continue")).unwrap();
    fs::create_dir_all(root.join("adapters/aider")).unwrap();
    fs::create_dir_all(root.join("adapters/commands")).unwrap();
    fs::create_dir_all(root.join("adapters/opencode/plugins/rust-super-skills")).unwrap();
    fs::write(root.join("adapters/AGENTS.md"), "# Rust Super Skills\n").unwrap();
    fs::write(root.join("adapters/CLAUDE.md"), "# Rust Super Skills\n").unwrap();
    fs::write(root.join("adapters/GEMINI.md"), "# Rust Super Skills\n").unwrap();
    fs::write(
        root.join("adapters/cursor/rust-super-skills.mdc"),
        "---\ndescription: test\n---\n# Rust Super Skills\n",
    )
    .unwrap();
    fs::write(
        root.join("adapters/copilot/copilot-instructions.md"),
        "# Rust Super Skills\n",
    )
    .unwrap();
    fs::write(root.join("adapters/zed/rules.md"), "# Rust Super Skills\n").unwrap();
    fs::write(
        root.join("adapters/windsurf/rust-super-skills.md"),
        "---\ntrigger: always_on\n---\n# Rust Super Skills\n",
    )
    .unwrap();
    fs::write(
        root.join("adapters/continue/rust-super-skills.md"),
        "---\nname: Rust Super Skills\nalwaysApply: true\n---\n# Rust Super Skills\n",
    )
    .unwrap();
    fs::write(
        root.join("adapters/aider/CONVENTIONS.md"),
        "# Rust Super Skills\n",
    )
    .unwrap();
    fs::write(
        root.join("adapters/commands/rust-sync.md"),
        "---\ndescription: sync\n---\n# rust-sync\n",
    )
    .unwrap();
    fs::write(
        root.join("adapters/opencode/plugins/rust-super-skills/index.js"),
        "export default {}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("evals")).unwrap();
    fs::write(
        root.join("evals/golden.toml"),
        "[[case]]\nid = \"core\"\nprompt = \"rust\"\nskill = \"rust-core\"\nexpect_triggers = [\"rust\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("inbox")).unwrap();
    fs::write(root.join("VERSION"), "0.1.0-test\n").unwrap();

    let root_path = dir.path().to_path_buf();
    Fixture {
        _dir: dir,
        project: Project {
            root: root_path,
            sources: SourcesFile {
                settings: Settings::default(),
                sources,
            },
        },
    }
}

/// An HTTP-backed source writing `references/core/<id>/x.md`.
pub fn http_source(id: &str) -> Source {
    Source {
        id: id.to_string(),
        name: format!("Source {id}"),
        kind: "docs".to_string(),
        domain: "core".to_string(),
        url: "https://example.com".to_string(),
        license: "MIT".to_string(),
        priority: 1,
        tags: Vec::new(),
        enabled: true,
        max_file_bytes: None,
        fetch: FetchSpec::Http {
            url: "https://example.com/x.md".to_string(),
            dest: "x.md".to_string(),
            version_from: None,
        },
    }
}
