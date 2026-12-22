//! Syntax highlighting spans for diff sides, backed by syntect.
//!
//! This mirrors `client/src/syntax.ts`: each file hunk is highlighted per side
//! as one block so multiline comments and strings carry across rows. Old sides
//! exclude added lines and meta rows; new sides exclude deleted lines and meta
//! rows.
//!
//! ## Grammar substitutions
//!
//! syntect's bundled default syntax dump predates several grammars shipped by
//! `lowlight`, and registers some languages under file extensions rather than
//! language names. When `find_syntax_by_extension(language)` finds no match,
//! [`resolve_syntax`] substitutes:
//!
//! - TypeScript and JS module/JSX extensions (`ts`, `tsx`, `mts`, `cts`,
//!   `jsx`, `mjs`, `cjs`) -> bundled JavaScript (`js`) grammar.
//! - `Dockerfile` / `Containerfile` -> bundled Bash/shell grammar (`bash`,
//!   falling back to `sh`).
//! - `.bashrc` / `.zshrc` (`bash`) -> bundled shell (`sh`) grammar.
//! - `Gemfile` / `Rakefile` (`ruby`) -> bundled Ruby (`rb`) grammar.
//! - `Makefile` / `GNUmakefile` (`makefile`) -> bundled `Makefile` grammar.
//!
//! ## Size limits and plain-text fallback
//!
//! Hunk and line limits match `client/src/syntax.ts` (`MAX_HUNK_LENGTH =
//! 32_000`, `MAX_LINE_LENGTH = 4_000`), measured in Unicode scalar values
//! (`chars().count()`, plus 1 newline slot per line). This avoids rejecting
//! multibyte UTF-8 text prematurely, though non-BMP characters count as 1
//! scalar value here versus 2 UTF-16 code units in JavaScript `text.length`.
//!
//! Highlighting falls back cleanly to plain text (`None`) for unknown
//! syntaxes, empty lines, meta rows, excluded opposite-side rows, oversized
//! lines or hunks, or incomplete/non-UTF-8-boundary span coverage.

use std::sync::OnceLock;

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
    pub dark: bool,
    pub longest_line: usize,
    pub previews:
        std::collections::BTreeMap<String, Vec<(&'static str, std::sync::Arc<gpui::RenderImage>)>>,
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

/// The bundled default syntax set, loaded once and shared immutably.
///
/// Loading the dump is expensive, and the set is never mutated afterwards, so
/// concurrent `compute` calls can share `&'static` references without a mutex.
fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// The bundled default theme set, loaded once and shared immutably.
fn themes() -> &'static ThemeSet {
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    THEMES.get_or_init(ThemeSet::load_defaults)
}

fn theme_for(dark: bool) -> Option<&'static Theme> {
    let themes = themes();
    let theme_name = if dark {
        "base16-ocean.dark"
    } else {
        "base16-ocean.light"
    };
    themes
        .themes
        .get(theme_name)
        .or_else(|| themes.themes.values().next())
}

/// Compute syntax spans for a whole diff response.
pub fn compute(diff: &DiffResponse, dark: bool) -> Highlights {
    let syntaxes = syntaxes();
    let theme = theme_for(dark);

    let mut files = Vec::with_capacity(diff.files.len());
    for file in &diff.files {
        let old_syntax = resolve_syntax(syntaxes, &language_for_path(&file.old_path));
        let new_syntax = resolve_syntax(syntaxes, &language_for_path(&file.new_path));
        let hunks = file
            .hunks
            .iter()
            .map(|hunk| HunkHighlights {
                old: highlight_side(syntaxes, theme, old_syntax, &hunk.lines, Side::Old),
                new: highlight_side(syntaxes, theme, new_syntax, &hunk.lines, Side::New),
            })
            .collect();
        files.push(hunks);
    }
    // Measure off the UI thread, once per diff rather than on each scroll.
    let longest_line = diff
        .files
        .iter()
        .flat_map(|f| &f.hunks)
        .flat_map(|h| &h.lines)
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or_default();
    let mut pixels_left = 16_000_000;
    let mut previews = std::collections::BTreeMap::new();
    for (id, pair) in &diff.previews {
        let mut images = Vec::new();
        for (label, encoded) in [("Before", &pair.before), ("After", &pair.after)] {
            if let Some(data) = encoded
                && let Some(image) = decode_preview(data, &mut pixels_left)
            {
                images.push((label, image));
            }
        }
        if !images.is_empty() {
            previews.insert(id.clone(), images);
        }
    }
    Highlights {
        files,
        dark,
        longest_line,
        previews,
    }
}

// Decode only the first frame, on the existing background indexing thread.
fn decode_preview(encoded: &str, budget: &mut u64) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use base64::Engine as _;
    if encoded.len() > 4 * 1024 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let format = image::guess_format(&bytes).ok()?;
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        return None;
    }
    let reader = || image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let (w, h) = reader().into_dimensions().ok()?;
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > (*budget).min(8_000_000) || w.max(h) > 8192 {
        return None;
    }
    let mut rgba = reader().decode().ok()?.into_rgba8();
    *budget -= pixels;
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(std::sync::Arc::new(gpui::RenderImage::new([
        image::Frame::new(rgba),
    ])))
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
            "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" => {
                syntaxes.find_syntax_by_extension("js")
            }
            "dockerfile" => syntaxes
                .find_syntax_by_extension("bash")
                .or_else(|| syntaxes.find_syntax_by_extension("sh")),
            "bash" => syntaxes.find_syntax_by_extension("sh"),
            "ruby" => syntaxes.find_syntax_by_extension("rb"),
            "makefile" => syntaxes.find_syntax_by_name("Makefile"),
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
    let mut line_buf = String::new();
    for (row, text) in source.iter().enumerate() {
        line_buf.clear();
        line_buf.push_str(text);
        line_buf.push('\n');
        let Ok(ranges) = highlighter.highlight_line(&line_buf, syntaxes) else {
            continue;
        };
        let mut spans = Vec::new();
        let mut offset = 0;
        let mut valid = true;
        for (style, piece) in ranges {
            if offset >= text.len() {
                break;
            }
            let piece_end = offset + piece.len();
            let end = piece_end.min(text.len());
            if !text.is_char_boundary(end) {
                valid = false;
                break;
            }
            if end > offset {
                spans.push(Span {
                    start: offset,
                    len: end - offset,
                    fg: (style.foreground.r, style.foreground.g, style.foreground.b),
                });
                offset = end;
            }
        }
        if valid && !spans.is_empty() && offset == text.len() {
            highlighted[indices[row]] = Some(spans);
        }
    }
    highlighted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffFile, DiffHunk, DiffSource, DiffSummary, FileStatus};

    #[test]
    fn previews_decode_real_images_with_transparency_and_a_shared_pixel_budget() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let png = STANDARD.encode(include_bytes!("../../fixtures/images/sample.png"));
        let jpeg = STANDARD.encode(include_bytes!("../../fixtures/images/sample.jpg"));
        let mut budget = 11;
        assert!(decode_preview("not base64", &mut budget).is_none());
        assert!(decode_preview("iVBORw0KGgo=", &mut budget).is_none());
        assert_eq!(budget, 11);
        let image = decode_preview(&png, &mut budget).unwrap();
        assert_eq!(image.size(0), gpui::size(3.into(), 2.into()));
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[20, 42, 230, 128]);
        assert_eq!(budget, 5);
        assert!(decode_preview(&jpeg, &mut budget).is_none());
        budget = 6;
        let image = decode_preview(&jpeg, &mut budget).unwrap();
        assert_eq!(image.size(0), gpui::size(3.into(), 2.into()));
        assert_eq!(image.as_bytes(0).unwrap()[3], 255);
        assert_eq!(budget, 0);
    }

    fn diff(old_path: &str, new_path: &str, entries: &[(DiffLineType, &str)]) -> DiffResponse {
        DiffResponse {
            previews: Default::default(),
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
    fn repeated_compute_calls_reuse_the_shared_resources_in_both_themes() {
        let response = diff(
            "sample.js",
            "sample.js",
            &[
                (DiffLineType::Delete, "const value = 1"),
                (DiffLineType::Add, "const value = 2"),
            ],
        );

        for dark in [true, false] {
            // Run the same computation repeatedly to exercise the shared
            // static syntax set and theme set across calls.
            for _ in 0..3 {
                let highlights = compute(&response, dark);
                let old = highlights
                    .get(0, 0, Side::Old, 0)
                    .expect("old line highlighted");
                assert_full_coverage("const value = 1", old);
                let new = highlights
                    .get(0, 0, Side::New, 1)
                    .expect("new line highlighted");
                assert_full_coverage("const value = 2", new);
            }
        }

        // The two themes must actually differ so both paths are exercised.
        // (Keywords share a palette color between the two base16-ocean
        // variants, but comments do not. syntect may split a comment into
        // adjacent spans, so match on the leading `//`.)
        let with_comment = diff(
            "sample.js",
            "sample.js",
            &[(DiffLineType::Add, "const value = 1 // note")],
        );
        let dark = compute(&with_comment, true);
        let light = compute(&with_comment, false);
        let dark_span = dark
            .get(0, 0, Side::New, 0)
            .and_then(|spans| span_covering("const value = 1 // note", spans, "//"))
            .expect("dark theme comment span");
        let light_span = light
            .get(0, 0, Side::New, 0)
            .and_then(|spans| span_covering("const value = 1 // note", spans, "//"))
            .expect("light theme comment span");
        assert_ne!(
            dark_span.fg, light_span.fg,
            "expected different colors between themes"
        );
    }

    #[test]
    fn spans_use_exact_byte_offsets_on_utf8_char_boundaries() {
        // "const café = \"日本語\" // 😀" — multibyte characters in the
        // identifier, a string literal, and a trailing comment.
        let text = "const café = \"日本語\" // \u{1f600}";
        let response = diff("sample.js", "sample.js", &[(DiffLineType::Add, text)]);
        let highlights = compute(&response, false);

        let spans = highlights
            .get(0, 0, Side::New, 0)
            .expect("utf-8 line highlighted");

        // Every span boundary must fall on a character boundary and the spans
        // must tile the whole byte range with no gaps or overlaps.
        let mut cursor = 0;
        for span in spans {
            assert_eq!(span.start, cursor, "gap or overlap before {span:?}");
            assert!(
                text.is_char_boundary(span.start),
                "span start {span:?} is not a char boundary of {text:?}"
            );
            let end = span.start + span.len;
            assert!(
                text.is_char_boundary(end),
                "span end {span:?} is not a char boundary of {text:?}"
            );
            cursor = end;
        }
        assert_eq!(
            cursor,
            text.len(),
            "spans do not cover the full byte range of {text:?}"
        );

        // Reconstruction from byte spans must yield the exact original text.
        assert_eq!(reconstruct(text, spans), text);

        // Multibyte tokens must be covered by whole spans, not split mid-codepoint.
        assert!(
            span_covering(text, spans, "café").is_some(),
            "expected a span covering café: {spans:?}"
        );
        assert!(
            span_covering(text, spans, "日本語").is_some(),
            "expected a span covering 日本語: {spans:?}"
        );
        assert!(
            span_covering(text, spans, "\u{1f600}").is_some(),
            "expected a span covering the emoji: {spans:?}"
        );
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
