//! Deterministic property/fuzz tests for the two parsers that read untrusted
//! text: `SKILL.md` frontmatter and `sources/sources.toml`.
//!
//! No external fuzzer, nightly toolchain or network is required. A seeded
//! xorshift generator produces reproducible inputs; on failure the seed and
//! the exact input are printed so the case can be replayed by pinning the
//! seed. The contract under test is simple: malformed input must return a
//! descriptive error, never panic.

use std::panic::{UnwindSafe, catch_unwind};

use ruststack::config::SourcesFile;
use ruststack::frontmatter;

/// Small deterministic PRNG (xorshift64*), good enough to shuffle tokens.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, upper: usize) -> usize {
        (self.next() % upper as u64) as usize
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// Run `parser` and, if it panics, fail with the seed and input needed to
/// reproduce the crash.
fn assert_no_panic<T, F>(seed: u64, input: &str, parser: F) -> T
where
    F: FnOnce() -> T + UnwindSafe,
{
    match catch_unwind(parser) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<non-string panic>".to_string());
            panic!("parser panicked (seed {seed}): {message}\ninput: {input:?}");
        }
    }
}

const FM_TOKENS: &[&str] = &[
    "---",
    "\n",
    "\r\n",
    ":",
    ": ",
    "name",
    "description",
    "triggers",
    "sources",
    "[",
    "]",
    "[a, b]",
    ",",
    "\"",
    "'",
    "#",
    " ",
    "\t",
    "é",
    "🦀",
    "\\",
    "true",
    "false",
    "-1",
    "9223372036854775808",
    "key: value",
    "\0",
];

const FM_LINES: &[&str] = &[
    "name: dioxus",
    "description: \"UI: fullstack\"",
    "triggers: [dioxus, rsx]",
    "triggers: [unterminated",
    "version: 1",
    "enabled: true",
    "# comment",
    "",
    "no-colon-here",
    ": empty key",
    "unicode: 🦀",
    "quoted: 'single'",
];

fn random_frontmatter(rng: &mut Rng) -> String {
    let mut out = String::new();
    let tokens = 1 + rng.below(40);
    for _ in 0..tokens {
        out.push_str(rng.pick(FM_TOKENS));
    }
    out
}

fn random_delimited_frontmatter(rng: &mut Rng) -> String {
    let mut out = String::from("---\n");
    for _ in 0..rng.below(10) {
        out.push_str(rng.pick(FM_LINES));
        out.push('\n');
    }
    if rng.below(10) > 0 {
        out.push_str("---\n");
        for _ in 0..rng.below(5) {
            out.push_str(rng.pick(FM_TOKENS));
        }
    }
    out
}

#[test]
fn frontmatter_never_panics_on_arbitrary_text() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let input = random_frontmatter(&mut rng);
        let parsed = assert_no_panic(seed, &input, || frontmatter::parse(&input));
        if let Ok(fm) = parsed {
            // Accessors must be total too.
            let _ = fm.str("name");
            let _ = fm.list("triggers");
        }
    }
}

#[test]
fn frontmatter_never_panics_on_delimited_documents() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed ^ 0xF00D);
        let input = random_delimited_frontmatter(&mut rng);
        let _ = assert_no_panic(seed, &input, || frontmatter::parse(&input));
    }
}

#[test]
fn frontmatter_errors_are_descriptive() {
    for (input, needle) in [
        ("no frontmatter", "opening"),
        ("---\nname: x\n", "closing"),
        ("---\njust-a-key\n---\n", "line 2"),
        ("---\ntriggers: [a, b\n---\n", "unterminated"),
    ] {
        let error = frontmatter::parse(input).expect_err(input);
        let message = error.to_string();
        assert!(
            message.to_lowercase().contains(needle),
            "`{input:?}`: expected error to mention `{needle}`, got `{message}`"
        );
    }
}

const TOML_TOKENS: &[&str] = &[
    "[[source]]\n",
    "[settings]\n",
    "id = \"a\"\n",
    "name = \"A\"\n",
    "kind = \"book\"\n",
    "domain = \"core\"\n",
    "url = \"https://example.com\"\n",
    "license = \"MIT\"\n",
    "priority = 1\n",
    "enabled = true\n",
    "max_file_bytes = 10\n",
    "fetch = { mode = \"http\", url = \"https://x\", dest = \"x.txt\" }\n",
    "fetch = { mode = \"raw-git\", repo = \"r\", include = [\"src/*.md\"] }\n",
    "fetch = { mode = \"crates-api\", krate = \"serde\" }\n",
    "mode = \"nope\"\n",
    "stale_after_days = -1\n",
    "references_dir = \"../escape\"\n",
    "[",
    "]",
    "{",
    "}",
    "=",
    "\"",
    "'",
    "#",
    "\n",
    " ",
    "\t",
    "é",
    "🦀",
];

const VALID_SOURCES: &str = r#"
[settings]
references_dir = "references"
max_file_bytes = 1000

[[source]]
id = "book"
name = "The Book"
kind = "book"
domain = "core"
url = "https://doc.rust-lang.org/book/"
license = "MIT OR Apache-2.0"
priority = 1
enabled = true
fetch = { mode = "raw-git", repo = "https://github.com/rust-lang/book.git", include = ["src/*.md"] }

[[source]]
id = "llms"
name = "LLMs"
kind = "docs"
domain = "web"
url = "https://example.com"
license = "MIT"
fetch = { mode = "http", url = "https://example.com/llms.txt", dest = "llms.txt", version_from = "dioxus" }

[[source]]
id = "crate"
name = "Crate"
kind = "crate"
domain = "meta"
url = "https://crates.io/crates/serde"
license = "MIT"
fetch = { mode = "crates-api", krate = "serde" }
"#;

fn random_toml(rng: &mut Rng) -> String {
    let mut out = String::new();
    let tokens = 1 + rng.below(30);
    for _ in 0..tokens {
        out.push_str(rng.pick(TOML_TOKENS));
    }
    out
}

/// Apply a few random character edits to an otherwise valid document.
fn mutate(text: &str, rng: &mut Rng) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let edits = 1 + rng.below(8);
    for _ in 0..edits {
        if chars.is_empty() {
            break;
        }
        let index = rng.below(chars.len());
        match rng.below(3) {
            0 => {
                chars.remove(index);
            }
            1 => chars.insert(index, rng.pick(TOML_TOKENS).chars().next().unwrap_or('x')),
            _ => chars[index] = rng.pick(TOML_TOKENS).chars().next().unwrap_or('x'),
        }
    }
    chars.into_iter().collect()
}

fn parse_sources(input: &str) -> Option<SourcesFile> {
    let parsed = toml::from_str::<SourcesFile>(input).ok();
    if let Some(file) = &parsed {
        let errors = file.validate();
        for error in &errors {
            assert!(!error.trim().is_empty(), "empty validation error");
        }
        // Lookups are total for known and unknown ids.
        let _ = file.source("book");
        let _ = file.source("does-not-exist");
    }
    parsed
}

#[test]
fn sources_never_panic_on_arbitrary_toml() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed ^ 0xBEEF);
        let input = random_toml(&mut rng);
        let _ = assert_no_panic(seed, &input, || parse_sources(&input));
    }
}

#[test]
fn sources_never_panic_on_mutated_valid_file() {
    for seed in 0..300 {
        let mut rng = Rng::new(seed ^ 0xCAFE);
        let input = mutate(VALID_SOURCES, &mut rng);
        let _ = assert_no_panic(seed, &input, || parse_sources(&input));
    }
}

#[test]
fn sources_reports_missing_and_unknown_fields_clearly() {
    let missing: toml::de::Error = toml::from_str::<SourcesFile>("[[source]]\nid = \"x\"\n")
        .expect_err("missing required fields must fail");
    let message = missing.to_string();
    assert!(message.contains("missing field"), "{message}");

    let unknown_mode = toml::from_str::<SourcesFile>(
        "[[source]]\nid = \"x\"\nname = \"X\"\nkind = \"book\"\ndomain = \"core\"\nurl = \"https://x\"\nlicense = \"MIT\"\nfetch = { mode = \"wat\" }\n",
    )
    .expect_err("unknown fetch mode must fail");
    let message = unknown_mode.to_string();
    assert!(message.contains("unknown variant"), "{message}");
    assert!(message.contains("wat"), "{message}");
}

#[test]
fn huge_inputs_do_not_panic() {
    let big = "---\nname: x\n".repeat(100_000);
    let _ = assert_no_panic(0, &big, || frontmatter::parse(&big));
    let big_toml = "id = \"x\"\n".repeat(100_000);
    let _ = assert_no_panic(1, &big_toml, || parse_sources(&big_toml));
}
