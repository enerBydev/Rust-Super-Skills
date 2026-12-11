//! Minimal YAML frontmatter parser for `SKILL.md` files.
//!
//! The skill contract only needs scalars, booleans, integers and single-line
//! lists, so a full YAML engine would be an unnecessary dependency (and an
//! unnecessary attack surface for untrusted documents).
//!
//! This crate is `no_std` (plus `alloc`), so the parser can be reused by
//! embedded or sandboxed consumers that cannot link the standard library.
//! It needs a global allocator because parsed values own their strings.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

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

#[derive(Debug, PartialEq, Eq)]
pub enum FrontmatterError {
    MissingOpening,
    MissingClosing,
    MalformedLine { line: usize, input: String },
    UnterminatedList { line: usize },
}

impl fmt::Display for FrontmatterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrontmatterError::MissingOpening => f.write_str("missing opening `---`"),
            FrontmatterError::MissingClosing => f.write_str("missing closing `---`"),
            FrontmatterError::MalformedLine { line, input } => {
                write!(f, "line {line}: expected `key: value`, got `{input}`")
            }
            FrontmatterError::UnterminatedList { line } => {
                write!(f, "line {line}: unterminated list")
            }
        }
    }
}

impl core::error::Error for FrontmatterError {}

/// Parse `---` delimited frontmatter at the start of a document.
pub fn parse(input: &str) -> Result<Frontmatter, FrontmatterError> {
    // Only pay for normalization when the document actually uses CRLF.
    let normalized = if input.contains("\r\n") {
        Cow::Owned(input.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(input)
    };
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

    #[test]
    fn normalizes_crlf_without_changing_the_body() {
        let fm = parse("---\r\nname: x\r\n---\r\nline one\r\nline two\r\n").unwrap();
        assert_eq!(fm.str("name"), Some("x"));
        assert_eq!(fm.body, "line one\nline two");
    }

    #[test]
    fn error_messages_match_the_previous_wire_format() {
        assert_eq!(
            alloc::format!("{}", parse("no frontmatter").unwrap_err()),
            "missing opening `---`"
        );
        assert_eq!(
            alloc::format!("{}", parse("---\nkey\n---").unwrap_err()),
            "line 2: expected `key: value`, got `key`"
        );
    }

    #[test]
    fn empty_list_and_quoted_scalars() {
        let fm = parse("---\ntriggers: []\nname: 'quoted'\n---\n").unwrap();
        assert!(fm.list("triggers").is_empty());
        assert_eq!(fm.str("name"), Some("quoted"));
        let fm = parse("---\ntriggers: [a, b]\n---\n").unwrap();
        assert_eq!(fm.list("triggers"), ["a".to_string(), "b".to_string()]);
    }
}
