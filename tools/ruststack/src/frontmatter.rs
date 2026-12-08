//! Minimal YAML frontmatter parser for `SKILL.md` files.
//!
//! The skill contract only needs scalars, booleans, integers and single-line
//! lists, so a full YAML engine would be an unnecessary dependency (and an
//! unnecessary attack surface for untrusted documents).

use std::collections::BTreeMap;

/// A frontmatter value. The subset is intentional: anything richer belongs in
/// the Markdown body, not in machine-read metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FmValue {
    Str(String),
    List(Vec<String>),
    Bool(bool),
    Int(i64),
}

impl FmValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            FmValue::Str(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[String]> {
        match self {
            FmValue::List(values) => Some(values),
            _ => None,
        }
    }
}

/// Parsed metadata plus the Markdown body that follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    pub fields: BTreeMap<String, FmValue>,
    pub body: String,
}

impl Frontmatter {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(FmValue::as_str)
    }

    /// List accessor that returns an empty slice when absent, which keeps
    /// validation code free of `Option` noise.
    pub fn list(&self, key: &str) -> &[String] {
        self.fields
            .get(key)
            .and_then(FmValue::as_list)
            .unwrap_or(&[])
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrontmatterError {
    #[error("missing opening `---`")]
    MissingOpening,
    #[error("missing closing `---`")]
    MissingClosing,
    #[error("line {line}: expected `key: value`, got `{input}`")]
    MalformedLine { line: usize, input: String },
    #[error("line {line}: unterminated list")]
    UnterminatedList { line: usize },
}

/// Parse `---` delimited frontmatter at the start of a document.
pub fn parse(input: &str) -> Result<Frontmatter, FrontmatterError> {
    let normalized = input.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();

    let mut start = 0;
    while start < lines.len() && lines[start].trim().is_empty() {
        start += 1;
    }
    if start >= lines.len() || lines[start].trim() != "---" {
        return Err(FrontmatterError::MissingOpening);
    }

    let mut fields = BTreeMap::new();
    let mut index = start + 1;
    let mut closed = false;
    while index < lines.len() {
        let raw = lines[index];
        let line = raw.trim_end();
        if line.trim() == "---" {
            closed = true;
            index += 1;
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            index += 1;
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(FrontmatterError::MalformedLine {
                line: index + 1,
                input: line.to_string(),
            });
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(FrontmatterError::MalformedLine {
                line: index + 1,
                input: line.to_string(),
            });
        }
        fields.insert(key.to_string(), parse_value(value.trim(), index + 1)?);
        index += 1;
    }

    if !closed {
        return Err(FrontmatterError::MissingClosing);
    }

    Ok(Frontmatter {
        fields,
        body: lines[index..].join("\n"),
    })
}

fn parse_value(raw: &str, line: usize) -> Result<FmValue, FrontmatterError> {
    if let Some(inner) = raw.strip_prefix('[') {
        let Some(inner) = inner.strip_suffix(']') else {
            return Err(FrontmatterError::UnterminatedList { line });
        };
        let values = inner
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(unquote)
            .map(str::to_string)
            .collect();
        return Ok(FmValue::List(values));
    }
    if raw == "true" {
        return Ok(FmValue::Bool(true));
    }
    if raw == "false" {
        return Ok(FmValue::Bool(false));
    }
    if let Ok(number) = raw.parse::<i64>() {
        return Ok(FmValue::Int(number));
    }
    Ok(FmValue::Str(unquote(raw).to_string()))
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars_lists_and_body() {
        let doc = "---\nname: dioxus\ndescription: \"UI: fullstack\"\nversion: 1\ntriggers: [dioxus, rsx, \"server function\"]\nenabled: true\n---\n# Body\n\ntext";
        let fm = parse(doc).unwrap();
        assert_eq!(fm.str("name"), Some("dioxus"));
        assert_eq!(fm.str("description"), Some("UI: fullstack"));
        assert_eq!(fm.fields.get("version"), Some(&FmValue::Int(1)));
        assert_eq!(
            fm.list("triggers"),
            &["dioxus".to_string(), "rsx".into(), "server function".into()]
        );
        assert!(fm.body.starts_with("# Body"));
    }

    #[test]
    fn rejects_missing_delimiters() {
        assert_eq!(
            parse("no frontmatter").unwrap_err(),
            FrontmatterError::MissingOpening
        );
        assert_eq!(
            parse("---\nname: x\n").unwrap_err(),
            FrontmatterError::MissingClosing
        );
    }

    #[test]
    fn rejects_malformed_lines_and_lists() {
        assert!(matches!(
            parse("---\njust-a-key\n---\n").unwrap_err(),
            FrontmatterError::MalformedLine { line: 2, .. }
        ));
        assert_eq!(
            parse("---\ntriggers: [a, b\n---\n").unwrap_err(),
            FrontmatterError::UnterminatedList { line: 2 }
        );
    }

    #[test]
    fn tolerates_blank_leading_lines_and_comments() {
        let fm = parse("\n\n---\n# comment\nname: x\n---\nbody").unwrap();
        assert_eq!(fm.str("name"), Some("x"));
        assert_eq!(fm.body, "body");
    }
}
