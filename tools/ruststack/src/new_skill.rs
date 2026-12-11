//! `new-skill`: scaffold a domain skill, register it in the router and add a
//! golden routing case. The command is all-or-nothing: every precondition is
//! checked before anything is written, and partial writes are rolled back.

use std::fs;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::frontmatter;
use crate::project::Project;

/// Domains a skill may declare. `meta` is reserved for the router itself.
pub const SKILL_DOMAINS: &[&str] = &["core", "async", "web", "ui", "data", "tooling"];

/// Result of a successful scaffold, serializable for `--json`.
#[derive(Debug, Serialize)]
pub struct NewSkillReport {
    pub name: String,
    pub domain: String,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub eval_case: String,
}

/// Validate and scaffold `skills/<name>/SKILL.md`, its router entry and its
/// golden case. Fails without touching disk when anything already exists.
pub fn create(project: &Project, name: &str, domain: &str) -> Result<NewSkillReport> {
    let name = validate_name(name)?;
    let domain = validate_domain(domain)?;

    let skill_dir = project.skills_dir().join(name);
    if skill_dir.exists() {
        bail!("skill `{name}` already exists at {}", skill_dir.display());
    }

    let router_path = project.router_path();
    let router_text = fs::read_to_string(&router_path)
        .with_context(|| format!("reading {}", router_path.display()))?;
    let router_updated = add_router_related(&router_text, name)?;

    let golden_path = project.path("evals/golden.toml");
    let golden_text = fs::read_to_string(&golden_path)
        .with_context(|| format!("reading {}", golden_path.display()))?;
    let case_id = format!("{name}-routing");
    if crate::eval::load_cases(project)?
        .iter()
        .any(|case| case.id == case_id)
    {
        bail!(
            "eval case `{case_id}` already exists in {}",
            golden_path.display()
        );
    }
    let golden_updated = append_eval_case(&golden_text, name, domain, &case_id);

    let skill_path = skill_dir.join("SKILL.md");
    fs::create_dir_all(&skill_dir).with_context(|| format!("creating {}", skill_dir.display()))?;
    fs::write(&skill_path, render_skill(name, domain))
        .with_context(|| format!("writing {}", skill_path.display()))?;
    if let Err(err) = fs::write(&router_path, &router_updated) {
        let _ = fs::remove_dir_all(&skill_dir);
        return Err(err).with_context(|| format!("writing {}", router_path.display()));
    }
    if let Err(err) = fs::write(&golden_path, &golden_updated) {
        let _ = fs::write(&router_path, &router_text);
        let _ = fs::remove_dir_all(&skill_dir);
        return Err(err).with_context(|| format!("writing {}", golden_path.display()));
    }

    Ok(NewSkillReport {
        name: name.to_string(),
        domain: domain.to_string(),
        created: vec![format!("skills/{name}/SKILL.md")],
        updated: vec![
            "SKILL.md (router)".to_string(),
            "evals/golden.toml".to_string(),
        ],
        eval_case: case_id,
    })
}

fn validate_name(name: &str) -> Result<&str> {
    if name.is_empty() {
        bail!("skill name must not be empty");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        bail!(
            "invalid skill name `{name}`: use a lowercase slug (a-z, 0-9, -) without path separators"
        );
    }
    if !name.chars().any(|c| c.is_ascii_alphanumeric()) {
        bail!("invalid skill name `{name}`: must contain at least one letter or digit");
    }
    if name.starts_with('-') || name.ends_with('-') {
        bail!("invalid skill name `{name}`: must not start or end with `-`");
    }
    if name.contains("--") {
        bail!("invalid skill name `{name}`: must not contain consecutive `-`");
    }
    Ok(name)
}

fn validate_domain(domain: &str) -> Result<&str> {
    if domain == "meta" {
        bail!(
            "domain `meta` is a source domain, not a skill domain; choose one of: {}",
            SKILL_DOMAINS.join(", ")
        );
    }
    if !SKILL_DOMAINS.contains(&domain) {
        bail!(
            "unknown domain `{domain}` (allowed: {})",
            SKILL_DOMAINS.join(", ")
        );
    }
    Ok(domain)
}

/// Append `name` to the router's single-line `related:` YAML list.
fn add_router_related(text: &str, name: &str) -> Result<String> {
    let parsed = frontmatter::parse(text).context("parsing router SKILL.md frontmatter")?;
    if parsed.list("related").iter().any(|item| item == name) {
        bail!("router SKILL.md already lists `{name}` in related");
    }

    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut in_frontmatter = false;
    let mut replaced = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            if in_frontmatter {
                break;
            }
            in_frontmatter = true;
            continue;
        }
        if !in_frontmatter {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() != "related" {
            continue;
        }
        let Some(inner) = value
            .trim()
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
        else {
            bail!("router SKILL.md: related must be a single-line YAML list");
        };
        let mut items: Vec<String> = inner
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| item.trim_matches(|c| c == '"' || c == '\'').to_string())
            .collect();
        items.push(name.to_string());
        let indent = &line[..line.len() - line.trim_start().len()];
        *line = format!("{indent}related: [{}]", items.join(", "));
        replaced = true;
        break;
    }
    if !replaced {
        bail!("router SKILL.md has no `related:` line to extend");
    }

    let eol = dominant_eol(text);
    let mut out = lines.join(eol);
    if text.ends_with('\n') {
        out.push_str(eol);
    }
    Ok(out)
}

/// Append one `[[case]]` block, keeping the existing formatting intact.
fn append_eval_case(text: &str, name: &str, domain: &str, case_id: &str) -> String {
    let eol = dominant_eol(text);
    let mut out = normalize_eol(text, eol);
    if !out.trim().is_empty() {
        if !out.ends_with(eol) {
            out.push_str(eol);
        }
        out.push_str(eol);
    }
    out.push_str(&format!(
        "[[case]]{eol}id = \"{case_id}\"{eol}prompt = \"Apply the {name} skill to a {domain} Rust problem\"{eol}skill = \"{name}\"{eol}expect_triggers = [\"{name}\"]{eol}"
    ));
    out
}

/// Dominant line ending of a document (CRLF only when it is the majority).
fn dominant_eol(text: &str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf > lf { "\r\n" } else { "\n" }
}

/// Rewrite every line ending to `eol`.
fn normalize_eol(text: &str, eol: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    if eol == "\n" {
        lf
    } else {
        lf.replace('\n', "\r\n")
    }
}

fn render_skill(name: &str, domain: &str) -> String {
    let title = title_case(name);
    format!(
        "---\n\
         name: {name}\n\
         description: \"TODO: one sentence on when an agent should load the {name} skill for {domain} tasks.\"\n\
         version: 0.1.0\n\
         domain: {domain}\n\
         triggers: [{name}]\n\
         requires: []\n\
         related: []\n\
         sources: []\n\
         ---\n\
         \n\
         # {title}\n\
         \n\
         Use this skill for {domain} work covered by `{name}`.\n\
         \n\
         ## Mental model\n\
         \n\
         - State the invariants before writing code: what owns each value, which\n\
           boundaries are borrowed, and what can fail.\n\
         - Name the crates and versions involved; the pack snapshot may lag docs.rs.\n\
         \n\
         ## Golden path\n\
         \n\
         1. Reproduce the task with the smallest compiling example.\n\
         2. Write the production variant with typed errors and tests.\n\
         3. Verify: `cargo test`, `cargo clippy -- -D warnings`, then update the docs.\n\
         \n\
         ## Common pitfalls\n\
         \n\
         - TODO: list the mistakes this skill must prevent.\n\
         - Do not copy snippets without checking the pinned crate version.\n"
    )
}

fn title_case(name: &str) -> String {
    name.split('-')
        .filter_map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| format!("{}{}", first.to_ascii_uppercase(), chars.as_str()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Human-readable rendering of a scaffold report.
pub fn render_human(report: &NewSkillReport) -> String {
    let mut out = format!("new-skill: {} (domain {})\n", report.name, report.domain);
    for path in &report.created {
        out.push_str(&format!("  created {path}\n"));
    }
    for path in &report.updated {
        out.push_str(&format!("  updated {path}\n"));
    }
    out.push_str(&format!("  eval case {}\n", report.eval_case));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    #[test]
    fn scaffolds_a_skill_that_passes_validation() {
        let fixture = project_with_sources(Vec::new());
        let report = create(&fixture.project, "rust-demo", "web").unwrap();
        assert_eq!(report.name, "rust-demo");
        assert_eq!(report.domain, "web");
        assert_eq!(report.eval_case, "rust-demo-routing");
        assert_eq!(
            report.created,
            vec!["skills/rust-demo/SKILL.md".to_string()]
        );

        let skill =
            std::fs::read_to_string(fixture.project.path("skills/rust-demo/SKILL.md")).unwrap();
        let fm = frontmatter::parse(&skill).unwrap();
        assert_eq!(fm.str("name"), Some("rust-demo"));
        assert_eq!(fm.str("domain"), Some("web"));
        assert_eq!(fm.str("version"), Some("0.1.0"));
        assert!(
            fm.str("description")
                .unwrap_or_default()
                .starts_with("TODO:"),
            "description should be an actionable placeholder"
        );
        assert_eq!(fm.list("triggers"), &["rust-demo".to_string()]);
        assert!(fm.list("requires").is_empty());
        assert!(fm.list("related").is_empty());
        assert!(fm.list("sources").is_empty());
        assert!(fm.body.contains("## Mental model"));
        assert!(fm.body.contains("## Golden path"));
        assert!(fm.body.contains("## Common pitfalls"));

        let router = std::fs::read_to_string(fixture.project.router_path()).unwrap();
        assert!(
            router.contains("related: [rust-core, rust-demo]"),
            "{router}"
        );

        let golden = std::fs::read_to_string(fixture.project.path("evals/golden.toml")).unwrap();
        assert!(golden.contains("id = \"rust-demo-routing\""), "{golden}");
        assert!(golden.contains("skill = \"rust-demo\""), "{golden}");

        let validation = crate::validate::validate(&fixture.project).unwrap();
        assert!(validation.ok(), "{:?}", validation.errors);
    }

    #[test]
    fn preserves_crlf_line_endings_in_router_and_golden() {
        let fixture = project_with_sources(Vec::new());
        let router = fixture.project.router_path();
        let golden = fixture.project.path("evals/golden.toml");
        for path in [&router, &golden] {
            let text = std::fs::read_to_string(path).unwrap().replace('\n', "\r\n");
            std::fs::write(path, text).unwrap();
        }

        create(&fixture.project, "rust-demo", "core").unwrap();

        for path in [&router, &golden] {
            let content = std::fs::read_to_string(path).unwrap();
            assert!(
                content.contains("\r\n"),
                "missing CRLF in {}",
                path.display()
            );
            assert!(
                !content.replace("\r\n", "").contains('\n'),
                "mixed line endings in {}",
                path.display()
            );
        }
    }

    #[test]
    fn refuses_duplicates_without_overwriting() {
        let fixture = project_with_sources(Vec::new());
        create(&fixture.project, "rust-demo", "core").unwrap();
        let path = fixture.project.path("skills/rust-demo/SKILL.md");
        let before = std::fs::read_to_string(&path).unwrap();

        let err = create(&fixture.project, "rust-demo", "web").unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        let golden = std::fs::read_to_string(fixture.project.path("evals/golden.toml")).unwrap();
        assert_eq!(golden.matches("id = \"rust-demo-routing\"").count(), 1);
    }

    #[test]
    fn refuses_an_existing_eval_case() {
        let fixture = project_with_sources(Vec::new());
        let golden = fixture.project.path("evals/golden.toml");
        let mut text = std::fs::read_to_string(&golden).unwrap();
        text.push_str(
            "\n[[case]]\nid = \"ghost-routing\"\nprompt = \"x\"\nskill = \"rust-core\"\nexpect_triggers = [\"rust\"]\n",
        );
        std::fs::write(&golden, text).unwrap();

        let err = create(&fixture.project, "ghost", "core").unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert!(!fixture.project.path("skills/ghost").exists());
    }

    #[test]
    fn rejects_invalid_names() {
        let fixture = project_with_sources(Vec::new());
        for name in [
            "",
            "-",
            "--",
            "a-",
            "-a",
            "Rust-Demo",
            "rust_demo",
            "rust/demo",
            "../demo",
            "demo.skill",
        ] {
            assert!(
                create(&fixture.project, name, "core").is_err(),
                "expected `{name}` to be rejected"
            );
        }
        let entries = std::fs::read_dir(fixture.project.skills_dir())
            .unwrap()
            .count();
        assert_eq!(entries, 1, "invalid names must not create directories");
    }

    #[test]
    fn rejects_invalid_domains() {
        let fixture = project_with_sources(Vec::new());
        let err = create(&fixture.project, "rust-demo", "meta").unwrap_err();
        assert!(err.to_string().contains("source domain"), "{err}");
        assert!(create(&fixture.project, "rust-demo", "nope").is_err());
        assert!(!fixture.project.path("skills/rust-demo").exists());
    }
}
