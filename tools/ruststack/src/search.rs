//! Ranked full-text search over the knowledge snapshot: the retrieval
//! primitive an agent needs before it can "observe" upstream documentation.
//!
//! Ranking is BM25 over lines (with a phrase bonus), followed by per-file
//! deduplication and a token budget. When the query has no alphanumeric tokens
//! (or BM25 finds nothing) search falls back to plain case-insensitive
//! substring matching. `--semantic` optionally delegates to
//! [`crate::semantic`], which uses externally produced embeddings.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;
use walkdir::WalkDir;

use crate::project::Project;

/// BM25 term-frequency saturation.
const K1: f64 = 1.2;
/// BM25 document-length normalization.
const B: f64 = 0.75;
/// Extra score when the line contains the whole query as a phrase.
const PHRASE_BONUS: f64 = 2.0;
/// Longest excerpt kept per hit, in characters.
pub(crate) const MAX_EXCERPT_CHARS: usize = 240;

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub line: usize,
    pub text: String,
    pub score: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SearchReport {
    pub query: String,
    /// `bm25`, `substring` or `semantic`.
    pub mode: &'static str,
    /// Why the requested mode fell back, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub hits: Vec<SearchHit>,
    /// Matches after per-file dedupe, before the limit and token budget.
    pub total_matches: usize,
    pub files_scanned: usize,
    /// Approximate tokens of the rendered hits (chars / 4).
    pub estimated_tokens: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub query: String,
    pub domain: Option<String>,
    pub source: Option<String>,
    /// Maximum hits (0 = all).
    pub limit: usize,
    /// Lines of surrounding context kept per hit.
    pub context: usize,
    /// Approximate token budget for hits (0 = unlimited).
    pub token_budget: usize,
    /// Maximum hits kept per file (0 = unlimited). Dedupes noisy files.
    pub max_per_file: usize,
    /// Use embeddings when the pack provides them, else fall back to BM25.
    pub semantic: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            domain: None,
            source: None,
            limit: 0,
            context: 0,
            token_budget: 4000,
            max_per_file: 3,
            semantic: false,
        }
    }
}

impl SearchOptions {
    fn effective_limit(&self) -> usize {
        if self.limit == 0 {
            usize::MAX
        } else {
            self.limit
        }
    }
}

/// A file that survived the domain/source/size filters.
struct FileDoc {
    /// Project-relative path (`references/<domain>/<source>/...`).
    path: String,
    /// Whole file contents; every line is a slice into it.
    content: String,
    /// Byte offset where each line starts (same splitting as `str::lines`).
    line_starts: Vec<usize>,
}

impl FileDoc {
    fn new(path: String, content: String) -> Self {
        let mut line_starts = Vec::new();
        if !content.is_empty() {
            line_starts.push(0);
            for (offset, _) in content.match_indices('\n') {
                if offset + 1 < content.len() {
                    line_starts.push(offset + 1);
                }
            }
        }
        Self {
            path,
            content,
            line_starts,
        }
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Line `index`, with the same `\n` / `\r\n` handling as `str::lines`.
    fn line(&self, index: usize) -> &str {
        let start = self.line_starts[index];
        let end = self
            .line_starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.content.len());
        let mut line = &self.content[start..end];
        if let Some(stripped) = line.strip_suffix('\n') {
            line = stripped;
            if let Some(stripped) = line.strip_suffix('\r') {
                line = stripped;
            }
        }
        line
    }

    fn lines(&self) -> impl Iterator<Item = &str> + '_ {
        (0..self.line_count()).map(|index| self.line(index))
    }
}

/// One scored line before dedupe/limit/budget.
struct Candidate {
    score: f64,
    file: usize,
    line: usize,
    text: String,
}

/// Search `references/`, optionally filtered by domain and source id.
pub fn run(project: &Project, options: &SearchOptions) -> Result<SearchReport> {
    if options.semantic {
        match crate::semantic::run(project, options)? {
            crate::semantic::Outcome::Report(report) => return Ok(report),
            crate::semantic::Outcome::Fallback(reason) => {
                return run_text(project, options, Some(reason));
            }
        }
    }
    run_text(project, options, None)
}

fn run_text(
    project: &Project,
    options: &SearchOptions,
    semantic_note: Option<String>,
) -> Result<SearchReport> {
    let (docs, files_scanned) = corpus(project, options)?;
    let query = options.query.trim().to_lowercase();
    if query.is_empty() {
        return Ok(empty_report(options, files_scanned, semantic_note));
    }

    let query_tokens = tokens(&query);
    if query_tokens.is_empty() {
        return Ok(finalize(
            &docs,
            substring_candidates(&docs, &query),
            options,
            "substring",
            semantic_note,
            files_scanned,
        ));
    }

    let candidates = bm25_candidates(&docs, &query_tokens, &query);
    if candidates.is_empty() {
        return Ok(finalize(
            &docs,
            substring_candidates(&docs, &query),
            options,
            "substring",
            semantic_note,
            files_scanned,
        ));
    }
    Ok(finalize(
        &docs,
        candidates,
        options,
        "bm25",
        semantic_note,
        files_scanned,
    ))
}

/// Read every eligible file once. Contents are kept because scoring and
/// context extraction both need the lines.
fn corpus(project: &Project, options: &SearchOptions) -> Result<(Vec<FileDoc>, usize)> {
    let root = project.references_dir();
    let mut docs = Vec::new();
    let mut files_scanned = 0;
    if !root.is_dir() {
        return Ok((docs, files_scanned));
    }

    let mut files: Vec<PathBuf> = WalkDir::new(&root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    files.sort();

    for path in files {
        let relative = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(domain) = &options.domain
            && !relative.starts_with(&format!("{domain}/"))
        {
            continue;
        }
        let source_id = relative.split('/').nth(1).unwrap_or_default();
        if let Some(source) = &options.source
            && source_id != source
        {
            continue;
        }
        if fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
            > project.max_file_bytes_for(source_id)
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue; // binary or non-UTF8
        };
        files_scanned += 1;
        docs.push(FileDoc::new(format!("references/{relative}"), content));
    }
    Ok((docs, files_scanned))
}

/// BM25 over lines, plus a phrase bonus for lines containing the whole query.
fn bm25_candidates(
    docs: &[FileDoc],
    query_tokens: &[Cow<'_, str>],
    phrase: &str,
) -> Vec<Candidate> {
    let mut unique_tokens: Vec<&str> = Vec::new();
    for token in query_tokens {
        if !unique_tokens.contains(&token.as_ref()) {
            unique_tokens.push(token.as_ref());
        }
    }

    // Pass 1: document frequency, corpus size and average line length.
    let mut df: HashMap<&str, usize> = HashMap::new();
    let mut documents = 0usize;
    let mut total_len = 0usize;
    for file in docs {
        for line in file.lines() {
            let line_tokens = tokens(line);
            documents += 1;
            total_len += line_tokens.len();
            for token in &unique_tokens {
                if line_tokens
                    .iter()
                    .any(|candidate| token_matches(candidate, token))
                {
                    *df.entry(*token).or_default() += 1;
                }
            }
        }
    }
    if documents == 0 {
        return Vec::new();
    }
    let avgdl = total_len as f64 / documents as f64;
    let idf: HashMap<&str, f64> = unique_tokens
        .iter()
        .filter_map(|token| {
            let frequency = *df.get(*token)?;
            let value =
                ((documents as f64 - frequency as f64 + 0.5) / (frequency as f64 + 0.5) + 1.0).ln();
            Some((*token, value))
        })
        .collect();

    // Pass 2: score every line that contains at least one query token.
    let mut candidates = Vec::new();
    for (file_index, file) in docs.iter().enumerate() {
        for (line_index, line) in file.lines().enumerate() {
            let line_tokens = tokens(line);
            if line_tokens.is_empty() {
                continue;
            }
            let length = line_tokens.len() as f64;
            let mut score = 0.0;
            for token in &unique_tokens {
                let Some(weight) = idf.get(*token) else {
                    continue;
                };
                let tf = line_tokens
                    .iter()
                    .filter(|candidate| token_matches(candidate, token))
                    .count();
                if tf == 0 {
                    continue;
                }
                let tf = tf as f64;
                score += weight * (tf * (K1 + 1.0)) / (tf + K1 * (1.0 - B + B * length / avgdl));
            }
            if score <= 0.0 {
                continue;
            }
            if contains_ignore_case(line, phrase) {
                score += PHRASE_BONUS;
            }
            candidates.push(Candidate {
                score,
                file: file_index,
                line: line_index,
                text: line.trim().to_string(),
            });
        }
    }
    candidates
}

/// Case-insensitive substring matches, used when tokenization finds nothing
/// to rank (punctuation-only queries) or BM25 has no candidate.
fn substring_candidates(docs: &[FileDoc], needle: &str) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    if needle.is_empty() {
        return candidates;
    }
    for (file_index, file) in docs.iter().enumerate() {
        for (line_index, line) in file.lines().enumerate() {
            if contains_ignore_case(line, needle) {
                candidates.push(Candidate {
                    score: 1.0,
                    file: file_index,
                    line: line_index,
                    text: line.trim().to_string(),
                });
            }
        }
    }
    candidates
}

/// Sort by score, dedupe per file, then apply the limit and token budget.
fn finalize(
    docs: &[FileDoc],
    mut candidates: Vec<Candidate>,
    options: &SearchOptions,
    mode: &'static str,
    note: Option<String>,
    files_scanned: usize,
) -> SearchReport {
    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| docs[a.file].path.cmp(&docs[b.file].path))
            .then_with(|| a.line.cmp(&b.line))
    });

    let mut per_file: HashMap<usize, usize> = HashMap::new();
    let mut ranked = Vec::new();
    for candidate in candidates {
        let seen = per_file.entry(candidate.file).or_default();
        if options.max_per_file > 0 && *seen >= options.max_per_file {
            continue;
        }
        *seen += 1;
        ranked.push(candidate);
    }

    let limit = options.effective_limit();
    let total_matches = ranked.len();
    let mut truncated = total_matches > limit;
    let mut hits = Vec::new();
    let mut used = 0usize;
    for candidate in ranked.into_iter().take(limit) {
        let context = context_lines(&docs[candidate.file], candidate.line, options.context);
        let text: String = candidate.text.chars().take(MAX_EXCERPT_CHARS).collect();
        let cost = estimate_tokens(&docs[candidate.file].path)
            + estimate_tokens(&text)
            + context
                .iter()
                .map(|line| estimate_tokens(line))
                .sum::<usize>();
        if options.token_budget > 0 && !hits.is_empty() && used + cost > options.token_budget {
            // Always keep at least one hit so an agent gets something to read.
            truncated = true;
            break;
        }
        used += cost;
        hits.push(SearchHit {
            path: docs[candidate.file].path.clone(),
            line: candidate.line + 1,
            text,
            score: candidate.score,
            context,
        });
    }

    SearchReport {
        query: options.query.clone(),
        mode,
        note,
        hits,
        total_matches,
        files_scanned,
        estimated_tokens: used,
        truncated,
    }
}

fn empty_report(
    options: &SearchOptions,
    files_scanned: usize,
    note: Option<String>,
) -> SearchReport {
    SearchReport {
        query: options.query.clone(),
        mode: "bm25",
        note,
        hits: Vec::new(),
        total_matches: 0,
        files_scanned,
        estimated_tokens: 0,
        truncated: false,
    }
}

/// `n` lines before and after `line`, trimmed, without the hit itself.
fn context_lines(doc: &FileDoc, line: usize, n: usize) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    let start = line.saturating_sub(n);
    let end = (line + n + 1).min(doc.line_count());
    (start..end)
        .filter(|index| *index != line)
        .map(|index| doc.line(index).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect()
}

/// Cheap token estimate: one token per four characters (rounded up).
pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Token equality with common plural tolerance ("signals" matches "signal"),
/// mirroring the router's word matching so recall does not regress versus the
/// old substring search.
fn token_matches(candidate: &str, query: &str) -> bool {
    if candidate == query {
        return true;
    }
    for (long, short) in [(candidate, query), (query, candidate)] {
        if let Some(rest) = long.strip_prefix(short)
            && matches!(rest, "s" | "es")
        {
            return true;
        }
    }
    false
}

/// Case-insensitive substring test with an allocation-free ASCII fast path.
///
/// Multiline needles skip the fast path: a window search could otherwise
/// assemble a match from bytes belonging to different lines, which the
/// previous `line.to_lowercase().contains(..)` could never do for line input.
fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() && !needle.contains('\n') {
        let needle = needle.as_bytes();
        haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
    } else {
        haystack.to_lowercase().contains(needle)
    }
}

/// Split text into lowercase alphanumeric words.
///
/// Words that are already lowercase ASCII - the common case - are borrowed
/// instead of copied into a fresh `String`, which removes most of the
/// per-token allocations from BM25's two passes.
fn tokens(text: &str) -> Vec<Cow<'_, str>> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| {
            if word
                .bytes()
                .all(|byte| byte.is_ascii() && !byte.is_ascii_uppercase())
            {
                Cow::Borrowed(word)
            } else {
                Cow::Owned(word.to_lowercase())
            }
        })
        .collect()
}

/// Human-readable search report.
pub fn render_human(report: &SearchReport) -> String {
    let mut out = format!(
        "search({}): \"{}\" {} hit(s) of {} match(es) across {} scanned file(s), ~{} tokens{}{}\n",
        report.mode,
        report.query,
        report.hits.len(),
        report.total_matches,
        report.files_scanned,
        report.estimated_tokens,
        if report.truncated { " (truncated)" } else { "" },
        report
            .note
            .as_deref()
            .map(|note| format!(" [{note}]"))
            .unwrap_or_default(),
    );
    for hit in &report.hits {
        out.push_str(&format!(
            "  [{:.2}] {}:{}: {}\n",
            hit.score, hit.path, hit.line, hit.text
        ));
        for line in &hit.context {
            out.push_str(&format!("        | {line}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project_with_sources;

    fn options(query: &str) -> SearchOptions {
        SearchOptions {
            query: query.to_string(),
            ..SearchOptions::default()
        }
    }

    #[test]
    fn finds_case_insensitive_matches() {
        let fixture = project_with_sources(Vec::new());
        let ui = fixture.project.references_dir().join("ui/dioxus-docs");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("llms.txt"), "Dioxus Signals\nuse_signal hook\n").unwrap();
        let web = fixture.project.references_dir().join("web/axum");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("routing.md"), "signals are not axum\n").unwrap();

        let report = run(&fixture.project, &options("SIGNAL")).unwrap();
        assert_eq!(report.hits.len(), 3);
        assert_eq!(report.files_scanned, 2);
        assert!(report.hits[0].path.contains("references/"));
        assert_eq!(report.mode, "bm25");
    }

    #[test]
    fn filters_by_domain_and_source() {
        let fixture = project_with_sources(Vec::new());
        let ui = fixture.project.references_dir().join("ui/dioxus-docs");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("llms.txt"), "signal\n").unwrap();
        let web = fixture.project.references_dir().join("web/axum");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("routing.md"), "signal\n").unwrap();

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                domain: Some("ui".to_string()),
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.contains("dioxus-docs"));

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                source: Some("axum".to_string()),
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.contains("axum"));
    }

    #[test]
    fn honours_per_source_size_limit() {
        let mut source = crate::test_support::http_source("demo");
        source.max_file_bytes = Some(1);
        let fixture = project_with_sources(vec![source]);
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "ab").unwrap();
        let report = run(&fixture.project, &options("a")).unwrap();
        assert_eq!(report.files_scanned, 0);
    }

    #[test]
    fn respects_limit_and_empty_snapshot() {
        let fixture = project_with_sources(Vec::new());
        assert!(
            run(&fixture.project, &options("anything"))
                .unwrap()
                .hits
                .is_empty()
        );

        let core = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&core).unwrap();
        std::fs::write(core.join("doc.md"), "hit\nhit\nhit\n").unwrap();
        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "hit".to_string(),
                limit: 2,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 2);
        assert!(report.truncated);
        assert_eq!(report.total_matches, 3);
    }

    #[test]
    fn ranks_phrase_matches_first() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mixed.md"),
            "borrow rules\nborrow checker error\nthe checker is strict\n",
        )
        .unwrap();

        let report = run(&fixture.project, &options("borrow checker")).unwrap();
        assert_eq!(report.hits[0].line, 2, "{:?}", report.hits);
        assert!(report.hits[0].score > report.hits[1].score);
    }

    #[test]
    fn context_keeps_surrounding_lines() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "one\ntwo\nsignal\nfour\nfive\n").unwrap();

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                context: 1,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 1);
        assert_eq!(report.hits[0].context, vec!["two", "four"]);
    }

    #[test]
    fn max_per_file_dedupes_a_noisy_file() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.md"), "signal\nsignal\nsignal\nsignal\n").unwrap();
        std::fs::write(dir.join("b.md"), "signal\n").unwrap();

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                max_per_file: 2,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.hits.len(), 3);
        assert_eq!(
            report
                .hits
                .iter()
                .filter(|hit| hit.path.ends_with("a.md"))
                .count(),
            2
        );
        assert_eq!(report.total_matches, 3);
    }

    #[test]
    fn token_budget_truncates_hits() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        let mut body = String::new();
        for line in 0..20 {
            body.push_str(&format!(
                "signal line number {line} with some extra words\n"
            ));
        }
        std::fs::write(dir.join("doc.md"), body).unwrap();

        let full = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                max_per_file: 0,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(full.hits.len(), 20);

        let budgeted = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                token_budget: 30,
                max_per_file: 0,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert!(budgeted.hits.len() < full.hits.len());
        assert!(budgeted.truncated);
        assert!(
            budgeted.estimated_tokens <= 30 + estimate_tokens("references/core/demo/doc.md") + 40
        );
    }

    #[test]
    fn falls_back_to_substring_for_punctuation_queries() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "fn f() -> Result<()> {}\nother\n").unwrap();

        let report = run(&fixture.project, &options("->")).unwrap();
        assert_eq!(report.mode, "substring");
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].text.contains("->"));
    }

    #[test]
    fn semantic_without_embeddings_falls_back_with_a_note() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.md"), "signal\n").unwrap();

        let report = run(
            &fixture.project,
            &SearchOptions {
                query: "signal".to_string(),
                semantic: true,
                ..SearchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(report.mode, "bm25");
        assert!(report.note.unwrap().contains("embeddings"));
    }

    #[test]
    fn multiline_needles_never_match_inside_a_single_line() {
        assert!(!contains_ignore_case("alpha", "alpha\nbeta"));
        assert!(contains_ignore_case("alpha\nbeta", "alpha\nbeta"));
        assert!(contains_ignore_case("Alpha", "alpha"));
        assert!(!contains_ignore_case("alpha", "beta"));
    }

    #[test]
    fn substring_fallback_does_not_match_across_lines() {
        let fixture = project_with_sources(Vec::new());
        let dir = fixture.project.references_dir().join("core/demo");
        std::fs::create_dir_all(&dir).unwrap();
        // The whole file contains "->\n--" but no single line does, so a
        // whole-file fast path would wrongly report line 1.
        std::fs::write(dir.join("doc.md"), "x->\n--y\n").unwrap();
        let report = run(&fixture.project, &options("->\n--")).unwrap();
        assert_eq!(report.mode, "substring");
        assert!(report.hits.is_empty(), "{:?}", report.hits);
    }

    #[test]
    fn tokens_lowercase_and_borrow_when_possible() {
        let plain = tokens("plain words");
        assert!(plain.iter().all(|token| matches!(token, Cow::Borrowed(_))));
        let mixed = tokens("Foo BAR baz");
        assert_eq!(mixed.join(" "), "foo bar baz");
        assert!(matches!(mixed[0], Cow::Owned(_)));
        assert!(matches!(mixed[2], Cow::Borrowed(_)));
    }
}
