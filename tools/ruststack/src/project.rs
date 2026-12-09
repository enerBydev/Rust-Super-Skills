//! Locating a knowledge pack on disk. A pack is any directory containing both
//! `SKILL.md` and `sources/sources.toml`, which makes commands independent of
//! the process working directory.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::SourcesFile;

/// An opened knowledge pack.
#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub sources: SourcesFile,
}

impl Project {
    /// Discover the pack from an explicit root or the current directory,
    /// walking up to the nearest ancestor that looks like a pack.
    pub fn discover(root: Option<&Path>) -> Result<Self> {
        let start = match root {
            Some(path) => path.to_path_buf(),
            None => std::env::current_dir().context("reading current directory")?,
        };
        let start = if start.is_file() {
            start.parent().unwrap_or(&start).to_path_buf()
        } else {
            start
        };
        let root = find_root(&start).with_context(|| {
            format!(
                "no Rust-Super-Skills pack found from {}: expected SKILL.md and sources/sources.toml",
                start.display()
            )
        })?;
        let sources = SourcesFile::load(&root.join("sources/sources.toml"))?;
        Ok(Self { root, sources })
    }

    /// Absolute path for a project-relative path.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    pub fn references_dir(&self) -> PathBuf {
        self.path(&self.sources.settings.references_dir)
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.path(&self.sources.settings.lock_file)
    }

    pub fn metrics_path(&self) -> PathBuf {
        self.path(&self.sources.settings.metrics_file)
    }

    pub fn router_path(&self) -> PathBuf {
        self.root.join("SKILL.md")
    }

    /// Per-file byte cap for a source: its override or the pack setting.
    pub fn max_file_bytes_for(&self, source_id: &str) -> u64 {
        self.sources
            .source(source_id)
            .and_then(|source| source.max_file_bytes)
            .unwrap_or(self.sources.settings.max_file_bytes)
    }
}

fn find_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|candidate| {
            candidate.join("SKILL.md").is_file() && candidate.join("sources/sources.toml").is_file()
        })
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_from_nested_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        std::fs::create_dir_all(dir.path().join("sources")).unwrap();
        std::fs::write(dir.path().join("sources/sources.toml"), "[settings]\n").unwrap();
        let nested = dir.path().join("a/b");
        std::fs::create_dir_all(&nested).unwrap();

        let project = Project::discover(Some(&nested)).unwrap();
        assert_eq!(project.root, dir.path());
        assert!(project.sources.sources.is_empty());
    }

    #[test]
    fn fails_outside_a_pack() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Project::discover(Some(dir.path())).is_err());
    }
}
