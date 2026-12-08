//! Static checks for authored Markdown: local link integrity and fenced code
//! blocks. Fetched references are excluded on purpose: upstream content is not
//! ours to fix; everything the team writes is checked.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;
use walkdir::WalkDir;

use crate::fetch::HttpTransport;
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct BrokenLink {
    pub file: String,
    pub line: usize,
    pub target: String,
    pub reason: String,
}

#[derive(Debug, Default, Serialize)]
pub struct LintReport {
    pub files_checked: usize,
    pub broken_links: Vec<BrokenLink>,
    pub fence_errors: Vec<String>,
    pub snippet_errors: Vec<String>,
    pub snippets_checked: usize,
    pub warnings: Vec<String>,
    pub online_links_checked: usize,
}

impl LintReport {
    pub fn ok(&self) -> bool {
        self.broken_links.is_empty()
            && self.fence_errors.is_empty()
            && self.snippet_errors.is_empty()
    }
}

/// Lint every authored Markdown file in the pack.
pub fn run(project: &Project, online: bool, transport: &dyn HttpTransport) -> Result<LintReport> {
    let mut report = LintReport::default();
    let rustfmt_available = command_available("rustfmt");
    if !rustfmt_available {
        report
            .warnings
            .push("rustfmt not found: Rust snippet syntax checks were skipped".to_string());
    }
    for path in authored_markdown(project) {
        report.files_checked += 1;
        let text = fs::read_to_string(&path)?;
        let relative = path
            .strip_prefix(&project.root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        check_file(
            &relative,
            &path,
            &text,
            online,
            transport,
            rustfmt_available,
            &mut report,
        );
    }
    Ok(report)
}

fn command_available(program: &str) -> bool {
    std::process::Command::new(program)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Hand-written Markdown: root docs, skills, adapters, evals, inbox, docs
/// submodules and the references README. Fetched references are skipped.
fn authored_markdown(project: &Project) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for relative in [
        "README.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "PLAN.md",
        "SKILL.md",
        "CHANGELOG.md",
        "SYNC_LOG.md",
        "references/README.md",
    ] {
        let path = project.path(relative);
        if path.is_file() {
            files.push(path);
        }
    }
    for relative in [
        "skills",
        "adapters",
        "evals",
        "inbox",
        "docs/public",
        "docs/internal",
    ] {
        let dir = project.path(relative);
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .into_iter()
            .filter_entry(|entry| entry.file_name() != ".git")
            .filter_map(Result::ok)
        {
            if entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "md" || ext == "mdc")
            {
                files.push(entry.path().to_path_buf());
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

struct OpenFence {
    start: usize,
    language: String,
    body: String,
}

#[allow(clippy::too_many_arguments)]
fn check_file(
    relative: &str,
    path: &Path,
    text: &str,
    online: bool,
    transport: &dyn HttpTransport,
    rustfmt_available: bool,
    report: &mut LintReport,
) {
    let mut open_fence: Option<OpenFence> = None;
    for (offset, line) in text.lines().enumerate() {
        let number = offset + 1;
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            match open_fence.take() {
                None => {
                    open_fence = Some(OpenFence {
                        start: number,
                        language: rest.trim().to_string(),
                        body: String::new(),
                    });
                }
                Some(fence) if rest.trim().is_empty() => {
                    if rustfmt_available && is_rust_language(&fence.language) {
                        check_rust_snippet(relative, fence.start + 1, &fence.body, report);
                    }
                }
                Some(fence) => open_fence = Some(fence),
            }
            continue;
        }
        match &mut open_fence {
            Some(fence) => {
                fence.body.push_str(line);
                fence.body.push('\n');
            }
            None => {
                for target in extract_links(&strip_inline_code(line)) {
                    check_target(relative, path, number, &target, online, transport, report);
                }
            }
        }
    }
    if let Some(fence) = open_fence {
        report.fence_errors.push(format!(
            "{relative}: unclosed code fence opened at line {} ({})",
            fence.start, fence.language
        ));
    }
}

fn is_rust_language(language: &str) -> bool {
    language
        .split(',')
        .next()
        .map(str::trim)
        .is_some_and(|tag| tag == "rust" || tag == "rs")
}

/// Syntax-check a Rust snippet with `rustfmt` (parse only, no name resolution).
/// The snippet is wrapped in `fn main` unless it looks like a full crate.
fn check_rust_snippet(file: &str, line: usize, body: &str, report: &mut LintReport) {
    if body.trim().is_empty() {
        return;
    }
    report.snippets_checked += 1;
    let source = if body.contains("fn main(") || body.trim_start().starts_with("#![") {
        body.to_string()
    } else {
        format!("fn main() {{\n{body}\n}}\n")
    };
    if let Err(error) = rustfmt_parses(&source) {
        report.snippet_errors.push(format!(
            "{file}: rust snippet at line {line} does not parse: {error}"
        ));
    }
}

fn rustfmt_parses(source: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("rustfmt unavailable: {error}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(source.as_bytes())
            .map_err(|error| error.to_string())?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(stderr
        .lines()
        .find(|line| line.starts_with("error"))
        .unwrap_or("parse error")
        .trim()
        .to_string())
}

/// Drop inline code spans (between backticks) so examples like
/// `` `[t](not-a-link)` `` are not treated as links.
fn strip_inline_code(line: &str) -> String {
    let mut outside = String::new();
    for (position, segment) in line.split('`').enumerate() {
        if position % 2 == 0 {
            outside.push_str(segment);
        }
    }
    outside
}

/// Extract inline Markdown link/image targets: `[text](target)`.
fn extract_links(line: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = line;
    while let Some(close) = rest.find("](") {
        let after = &rest[close + 2..];
        let Some(end) = after.find(')') else {
            break;
        };
        let raw = after[..end].trim();
        let target = if let Some(stripped) = raw.strip_prefix('<') {
            stripped.split('>').next().unwrap_or(stripped)
        } else {
            raw.split_whitespace().next().unwrap_or("")
        };
        let target = target.trim();
        if !target.is_empty() {
            targets.push(target.to_string());
        }
        rest = &after[end + 1..];
    }
    targets
}

fn check_target(
    relative: &str,
    file: &Path,
    line: usize,
    raw: &str,
    online: bool,
    transport: &dyn HttpTransport,
    report: &mut LintReport,
) {
    let target = raw.trim();
    if target.is_empty() || target.starts_with('#') {
        return;
    }
    if target.starts_with("http://") || target.starts_with("https://") {
        if online {
            report.online_links_checked += 1;
            if let Err(err) = transport.get(target) {
                report.broken_links.push(BrokenLink {
                    file: relative.to_string(),
                    line,
                    target: target.to_string(),
                    reason: format!("{err:#}"),
                });
            }
        }
        return;
    }
    if target.starts_with("mailto:") || target.contains("://") {
        return;
    }
    let path_part = target.split('#').next().unwrap_or("").replace("%20", " ");
    if path_part.is_empty() {
        return;
    }
    let base = file.parent().unwrap_or_else(|| Path::new("."));
    let resolved = base.join(&path_part);
    if !resolved.exists() {
        report.broken_links.push(BrokenLink {
            file: relative.to_string(),
            line,
            target: target.to_string(),
            reason: format!("missing {}", resolved.display()),
        });
    }
}

/// Human-readable lint report.
pub fn render_human(report: &LintReport) -> String {
    let online = if report.online_links_checked > 0 {
        format!(", {} online links", report.online_links_checked)
    } else {
        String::new()
    };
    let mut out = format!(
        "lint: {} files, {} broken links, {} fence errors, {} snippet errors ({} snippets checked{online})\n",
        report.files_checked,
        report.broken_links.len(),
        report.fence_errors.len(),
        report.snippet_errors.len(),
        report.snippets_checked
    );
    for warning in &report.warnings {
        out.push_str(&format!("  [warn]  {warning}\n"));
    }
    for link in &report.broken_links {
        out.push_str(&format!(
            "  [link]  {}:{} -> {} ({})\n",
            link.file, link.line, link.target, link.reason
        ));
    }
    for fence in &report.fence_errors {
        out.push_str(&format!("  [fence] {fence}\n"));
    }
    for snippet in &report.snippet_errors {
        out.push_str(&format!("  [snippet] {snippet}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    struct FailTransport;

    impl HttpTransport for FailTransport {
        fn get(&self, url: &str) -> Result<Vec<u8>> {
            anyhow::bail!("cannot reach {url}")
        }
    }

    #[test]
    fn detects_broken_links_and_unclosed_fences() {
        let fixture = project_with_sources(Vec::new());
        std::fs::write(
            fixture.project.path("skills/rust-core/notes.md"),
            "[ok](SKILL.md)\n[bad](missing.md)\n```rust\nlet x = 1;\n",
        )
        .unwrap();
        let report = run(&fixture.project, false, &FailTransport).unwrap();
        assert_eq!(report.broken_links.len(), 1);
        assert_eq!(report.broken_links[0].target, "missing.md");
        assert_eq!(report.fence_errors.len(), 1);
        assert!(!report.ok());
    }

    #[test]
    fn clean_authored_files_pass_and_fences_are_balanced() {
        let fixture = project_with_sources(Vec::new());
        std::fs::write(
            fixture.project.path("skills/rust-core/notes.md"),
            "[ok](SKILL.md)\n```rust\nlet x = 1;\n```\n",
        )
        .unwrap();
        let report = run(&fixture.project, false, &FailTransport).unwrap();
        assert!(report.ok(), "{report:?}");
        assert!(report.files_checked >= 1);
    }

    #[test]
    fn online_mode_reports_unreachable_urls() {
        let fixture = project_with_sources(Vec::new());
        std::fs::write(
            fixture.project.path("skills/rust-core/notes.md"),
            "[upstream](https://example.com/doc)\n",
        )
        .unwrap();
        let offline = run(&fixture.project, false, &FailTransport).unwrap();
        assert!(offline.ok());
        assert_eq!(offline.online_links_checked, 0);
        let online = run(&fixture.project, true, &FailTransport).unwrap();
        assert_eq!(online.online_links_checked, 1);
        assert_eq!(online.broken_links.len(), 1);
    }

    #[test]
    fn extracts_multiple_targets_and_titles() {
        let targets = extract_links(r#"[a](one.md) and [b](<two words.md> "title")"#);
        assert_eq!(targets, vec!["one.md", "two words.md"]);
    }

    #[test]
    fn ignores_links_inside_inline_code() {
        let targets = extract_links(&strip_inline_code("use `[t](destino)` literally"));
        assert!(targets.is_empty(), "{targets:?}");
        let targets = extract_links(&strip_inline_code("`code` then [real](file.md)"));
        assert_eq!(targets, vec!["file.md"]);
    }

    #[test]
    fn detects_invalid_rust_snippets() {
        if !command_available("rustfmt") {
            return;
        }
        let fixture = project_with_sources(Vec::new());
        std::fs::write(
            fixture.project.path("skills/rust-core/notes.md"),
            "```rust\nlet x = ;\n```\n",
        )
        .unwrap();
        let report = run(&fixture.project, false, &FailTransport).unwrap();
        assert_eq!(report.snippet_errors.len(), 1, "{report:?}");
        assert!(!report.ok());
    }

    #[test]
    fn ignores_non_rust_fences_for_snippets() {
        let fixture = project_with_sources(Vec::new());
        std::fs::write(
            fixture.project.path("skills/rust-core/notes.md"),
            "```text\nlet x = ;\n```\n",
        )
        .unwrap();
        let report = run(&fixture.project, false, &FailTransport).unwrap();
        assert!(report.ok(), "{report:?}");
        assert_eq!(report.snippets_checked, 0);
    }
}
