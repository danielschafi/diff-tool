//! Syntax highlighting spans for diff sides, backed by syntect.
//!
//! This mirrors `client/src/syntax.ts`: each file hunk is highlighted per side
//! as one block so multiline comments and strings carry across rows. Old sides
//! exclude added lines and meta rows; new sides exclude deleted lines and meta
//! rows. Highlighting is skipped for a side when its syntax is unknown, when it
//! has no highlightable rows, or when the block exceeds the same size limits as
//! the client.

use crate::wire::{DiffLine, DiffLineType, DiffResponse};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

const MAX_HUNK_LENGTH: usize = 32_000;
const MAX_LINE_LENGTH: usize = 4_000;

/// Which side of a diff hunk a line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Old,
    New,
}

/// One styled run of bytes within a diff line's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Byte offset into the line's text.
    pub start: usize,
    /// Length of the run in bytes.
    pub len: usize,
    /// Foreground color from the active syntect theme.
    pub fg: (u8, u8, u8),
}

#[derive(Debug, Default)]
struct HunkHighlights {
    old: Vec<Option<Vec<Span>>>,
    new: Vec<Option<Vec<Span>>>,
}

/// Highlight spans for every file and hunk in a diff.
#[derive(Debug, Default)]
pub struct Highlights {
    files: Vec<Vec<HunkHighlights>>,
}

impl Highlights {
    /// Spans for `line` within the given file/hunk and side, if highlighted.
    pub fn get(&self, file: usize, hunk: usize, side: Side, line: usize) -> Option<&[Span]> {
        let hunk = self.files.get(file)?.get(hunk)?;
        let lines = match side {
            Side::Old => &hunk.old,
            Side::New => &hunk.new,
        };
        lines.get(line)?.as_deref()
    }
}

/// Compute syntax spans for a whole diff response.
pub fn compute(diff: &DiffResponse, dark: bool) -> Highlights {
    let syntaxes = SyntaxSet::load_defaults_newlines();
    let themes = ThemeSet::load_defaults();
    let theme_name = if dark {
        "base16-ocean.dark"
    } else {
        "base16-ocean.light"
    };
    let theme = themes
        .themes
        .get(theme_name)
        .or_else(|| themes.themes.values().next());

    let mut files = Vec::with_capacity(diff.files.len());
    for file in &diff.files {
        let old_syntax = resolve_syntax(&syntaxes, &language_for_path(&file.old_path));
        let new_syntax = resolve_syntax(&syntaxes, &language_for_path(&file.new_path));
        let hunks = file
            .hunks
            .iter()
            .map(|hunk| HunkHighlights {
                old: highlight_side(&syntaxes, theme, old_syntax, &hunk.lines, Side::Old),
                new: highlight_side(&syntaxes, theme, new_syntax, &hunk.lines, Side::New),
            })
            .collect();
        files.push(hunks);
    }
    Highlights { files }
}

fn language_for_path(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or("").to_lowercase();
    match name.as_str() {
        ".bashrc" | ".zshrc" => "bash".to_string(),
        "containerfile" | "dockerfile" => "dockerfile".to_string(),
        "gemfile" | "rakefile" => "ruby".to_string(),
        "gnumakefile" | "makefile" => "makefile".to_string(),
        _ => match name.rfind('.') {
            Some(dot) if dot > 0 => name[dot + 1..].to_string(),
            _ => String::new(),
        },
    }
}

fn resolve_syntax<'a>(syntaxes: &'a SyntaxSet, language: &str) -> Option<&'a SyntaxReference> {
    if language.is_empty() {
        return None;
    }
    // syntect's bundled default dump predates the TypeScript and Dockerfile
    // packages that lowlight ships, so approximate them with the closest
    // bundled grammar instead of dropping their highlighting entirely.
    syntaxes
        .find_syntax_by_extension(language)
        .or_else(|| match language {
            "ts" | "tsx" | "mts" | "cts" => syntaxes.find_syntax_by_extension("js"),
            "dockerfile" => syntaxes.find_syntax_by_extension("bash"),
            _ => None,
        })
}

fn highlight_side(
    syntaxes: &SyntaxSet,
    theme: Option<&Theme>,
    syntax: Option<&SyntaxReference>,
    lines: &[DiffLine],
    side: Side,
) -> Vec<Option<Vec<Span>>> {
    let Some((syntax, theme)) = syntax.zip(theme) else {
        return Vec::new();
    };
    let excluded = match side {
        Side::Old => DiffLineType::Add,
        Side::New => DiffLineType::Delete,
    };
    let mut indices = Vec::new();
    let mut source: Vec<&str> = Vec::new();
    let mut length = 0;
    for (index, line) in lines.iter().enumerate() {
        if line.kind == excluded || line.kind == DiffLineType::Meta {
            continue;
        }
        let chars = line.text.chars().count();
        length += chars + 1;
        if length > MAX_HUNK_LENGTH || chars > MAX_LINE_LENGTH {
            return Vec::new();
        }
        indices.push(index);
        source.push(&line.text);
    }
    if source.is_empty() {
        return Vec::new();
    }

    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut highlighted = vec![None; lines.len()];
    for (row, text) in source.iter().enumerate() {
        let with_newline = format!("{text}\n");
        let Ok(ranges) = highlighter.highlight_line(&with_newline, syntaxes) else {
            continue;
        };
        let mut spans = Vec::new();
        let mut offset = 0;
        for (style, piece) in ranges {
            if offset >= text.len() {
                break;
            }
            let piece_end = offset + piece.len();
            let end = piece_end.min(text.len());
            if end > offset {
                spans.push(Span {
                    start: offset,
                    len: end - offset,
                    fg: (style.foreground.r, style.foreground.g, style.foreground.b),
                });
                offset = end;
            }
        }
        if !spans.is_empty() {
            highlighted[indices[row]] = Some(spans);
        }
    }
    highlighted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffFile, DiffHunk, DiffSource, DiffSummary, FileStatus};

    fn diff(old_path: &str, new_path: &str, entries: &[(DiffLineType, &str)]) -> DiffResponse {
        DiffResponse {
            id: "test".to_string(),
            revision: String::new(),
            source: DiffSource::Worktree,
            label: String::new(),
            base: String::new(),
            target: String::new(),
            files: vec![DiffFile {
                id: "test".to_string(),
                submodule_path: None,
                old_path: old_path.to_string(),
                new_path: new_path.to_string(),
                status: FileStatus::Modified,
                additions: 0,
                deletions: 0,
                hunks: vec![DiffHunk {
                    header: String::new(),
                    old_start: 1,
                    new_start: 1,
                    lines: entries
                        .iter()
                        .map(|(kind, text)| DiffLine {
                            kind: *kind,
                            text: (*text).to_string(),
                            old_line: None,
                            new_line: None,
                        })
                        .collect(),
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 0,
                deletions: 0,
            },
        }
    }

    /// Rebuild a diff line from its spans plus any unstyled gaps between them.
    fn reconstruct(text: &str, spans: &[Span]) -> String {
        let mut out = String::new();
        let mut cursor = 0;
        for span in spans {
            if span.start > cursor {
                out.push_str(&text[cursor..span.start]);
            }
            let end = span.start + span.len;
            out.push_str(&text[span.start..end]);
            cursor = end;
        }
        out.push_str(&text[cursor..]);
        out
    }

    /// Find a span that covers at least part of `needle` in `text`.
    fn span_covering<'a>(text: &'a str, spans: &'a [Span], needle: &str) -> Option<&'a Span> {
        let start = text.find(needle)?;
        let end = start + needle.len();
        spans
            .iter()
            .find(|span| span.start <= start && span.start + span.len >= end)
    }

    /// Assert that spans fully partition the line text with no gaps.
    fn assert_full_coverage(text: &str, spans: &[Span]) {
        assert!(!spans.is_empty(), "expected spans for {text:?}");
        let mut cursor = 0;
        for span in spans {
            assert_eq!(span.start, cursor, "gap or overlap before {span:?}");
            cursor = span.start + span.len;
        }
        assert_eq!(cursor, text.len(), "spans do not cover full line {text:?}");
    }

    #[test]
    fn highlights_the_old_and_new_sides_of_a_rename_using_their_own_languages() {
        let response = diff(
            "src/sample.py",
            "src/sample.TS",
            &[
                (DiffLineType::Delete, "def example():"),
                (DiffLineType::Add, "const example = 42"),
            ],
        );
        let highlights = compute(&response, true);

        let old_line = "def example():";
        let old = highlights
            .get(0, 0, Side::Old, 0)
            .expect("old delete line highlighted");
        assert_full_coverage(old_line, old);
        assert_eq!(reconstruct(old_line, old), old_line);
        assert!(
            span_covering(old_line, old, "def").is_some(),
            "expected keyword span for def: {old:?}"
        );

        let new_line = "const example = 42";
        let new = highlights
            .get(0, 0, Side::New, 1)
            .expect("new add line highlighted");
        assert_full_coverage(new_line, new);
        assert_eq!(reconstruct(new_line, new), new_line);
        assert!(
            span_covering(new_line, new, "const").is_some(),
            "expected keyword span for const: {new:?}"
        );

        assert!(highlights.get(0, 0, Side::Old, 1).is_none());
        assert!(highlights.get(0, 0, Side::New, 0).is_none());
    }

    #[test]
    fn keeps_multiline_tokens_on_the_right_side_and_preserves_the_original_text() {
        let text = "\tconst value = \"<tag> & café\"  ";
        let response = diff(
            "sample.js",
            "sample.js",
            &[
                (DiffLineType::Delete, "/*"),
                (DiffLineType::Add, "// replacement"),
                (DiffLineType::Context, ""),
                (DiffLineType::Context, text),
                (DiffLineType::Meta, "\\ No newline at end of file"),
            ],
        );
        let highlights = compute(&response, false);

        let old = highlights
            .get(0, 0, Side::Old, 3)
            .expect("old context line highlighted as comment");
        assert_full_coverage(text, old);
        assert_eq!(reconstruct(text, old), text);

        let new = highlights
            .get(0, 0, Side::New, 3)
            .expect("new context line highlighted");
        assert_eq!(reconstruct(text, new), text);
        assert!(
            span_covering(text, new, "<tag> & café").is_some(),
            "expected string span covering <tag> & café: {new:?}"
        );

        assert!(highlights.get(0, 0, Side::New, 2).is_none());
        assert!(highlights.get(0, 0, Side::New, 4).is_none());
        assert!(highlights.get(0, 0, Side::Old, 4).is_none());
    }

    #[test]
    fn leaves_unknown_files_and_oversized_lines_unhighlighted() {
        let unknown = diff(
            "",
            "file.unknown",
            &[(DiffLineType::Add, "const value = 1")],
        );
        let highlights = compute(&unknown, true);
        assert!(highlights.get(0, 0, Side::New, 0).is_none());

        let long_line = "a".repeat(5_000);
        let oversized = diff("", "file.js", &[(DiffLineType::Add, &long_line)]);
        let highlights = compute(&oversized, true);
        assert!(highlights.get(0, 0, Side::New, 0).is_none());
    }
}
