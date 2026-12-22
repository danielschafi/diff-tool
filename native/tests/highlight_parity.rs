use std::collections::HashSet;

use diff_tool_native::highlight::{Side, Span, compute};
use diff_tool_native::wire::{
    DiffFile, DiffHunk, DiffLine, DiffLineType, DiffResponse, DiffSource, DiffSummary, FileStatus,
};

const MAX_LINE_LENGTH: usize = 4_000;
const MAX_HUNK_LENGTH: usize = 32_000;

fn diff_hunks(
    old_path: &str,
    new_path: &str,
    hunks: Vec<Vec<(DiffLineType, String)>>,
) -> DiffResponse {
    DiffResponse {
        previews: Default::default(),
        id: "parity".to_string(),
        revision: String::new(),
        source: DiffSource::Worktree,
        label: String::new(),
        base: String::new(),
        target: String::new(),
        files: vec![DiffFile {
            id: "parity-file".to_string(),
            submodule_path: None,
            old_path: old_path.to_string(),
            new_path: new_path.to_string(),
            status: FileStatus::Modified,
            additions: 0,
            deletions: 0,
            hunks: hunks
                .into_iter()
                .map(|entries| DiffHunk {
                    header: String::new(),
                    old_start: 1,
                    new_start: 1,
                    lines: entries
                        .into_iter()
                        .map(|(kind, text)| DiffLine {
                            kind,
                            text,
                            old_line: None,
                            new_line: None,
                        })
                        .collect(),
                })
                .collect(),
        }],
        summary: DiffSummary {
            files: 1,
            additions: 0,
            deletions: 0,
        },
    }
}

fn diff(old_path: &str, new_path: &str, entries: &[(DiffLineType, &str)]) -> DiffResponse {
    diff_hunks(
        old_path,
        new_path,
        vec![
            entries
                .iter()
                .map(|(kind, text)| (*kind, (*text).to_string()))
                .collect(),
        ],
    )
}

fn assert_valid_coverage(text: &str, spans: &[Span]) {
    assert!(!spans.is_empty(), "expected spans for {text:?}");
    let mut cursor = 0;
    let mut reconstructed = String::with_capacity(text.len());
    for span in spans {
        assert!(span.len > 0, "expected non-empty span in {spans:?}");
        assert_eq!(span.start, cursor, "gap or overlap before {span:?}");
        assert!(
            text.is_char_boundary(span.start),
            "span start {span:?} is not a UTF-8 boundary of {text:?}"
        );
        let end = span.start + span.len;
        assert!(
            text.is_char_boundary(end),
            "span end {span:?} is not a UTF-8 boundary of {text:?}"
        );
        reconstructed.push_str(&text[span.start..end]);
        cursor = end;
    }
    assert_eq!(cursor, text.len(), "spans do not cover full line {text:?}");
    assert_eq!(
        reconstructed, text,
        "reconstructed line must match input byte-for-byte"
    );
}

fn span_covering<'a>(text: &'a str, spans: &'a [Span], needle: &str) -> Option<&'a Span> {
    let start = text.find(needle)?;
    let end = start + needle.len();
    spans
        .iter()
        .find(|span| span.start <= start && span.start + span.len >= end)
}

fn distinct_colors(spans: &[Span]) -> usize {
    spans
        .iter()
        .map(|span| span.fg)
        .collect::<HashSet<_>>()
        .len()
}

fn js_string_line_of_chars(ch: char, target_chars: usize) -> String {
    let prefix = "const s = \"";
    let suffix = "\";";
    let filler_len = target_chars - prefix.chars().count() - suffix.chars().count();
    let mut line = String::with_capacity(prefix.len() + filler_len * ch.len_utf8() + suffix.len());
    line.push_str(prefix);
    line.extend(std::iter::repeat_n(ch, filler_len));
    line.push_str(suffix);
    assert_eq!(line.chars().count(), target_chars);
    line
}

#[test]
fn rename_highlights_old_and_new_sides_with_own_grammars_in_both_palettes() {
    let response = diff(
        "src/sample.py",
        "src/sample.TS",
        &[
            (DiffLineType::Delete, "def example():"),
            (DiffLineType::Add, "const example = 42"),
        ],
    );

    for dark in [true, false] {
        let highlights = compute(&response, dark);

        let old_text = "def example():";
        let old = highlights
            .get(0, 0, Side::Old, 0)
            .expect("old delete line highlighted");
        assert_valid_coverage(old_text, old);
        let def_span = span_covering(old_text, old, "def").expect("def keyword span");
        let old_ident = span_covering(old_text, old, "example").expect("old identifier span");
        assert_ne!(
            def_span.fg, old_ident.fg,
            "dark={dark}: def keyword should differ from identifier"
        );

        let new_text = "const example = 42";
        let new = highlights
            .get(0, 0, Side::New, 1)
            .expect("new add line highlighted");
        assert_valid_coverage(new_text, new);
        let const_span = span_covering(new_text, new, "const").expect("const keyword span");
        let new_ident = span_covering(new_text, new, "example").expect("new identifier span");
        assert_ne!(
            const_span.fg, new_ident.fg,
            "dark={dark}: const keyword should differ from identifier"
        );

        assert!(highlights.get(0, 0, Side::Old, 1).is_none());
        assert!(highlights.get(0, 0, Side::New, 0).is_none());
    }

    let unknown_to_known = diff(
        "notes.unknown",
        "src/lib.rs",
        &[
            (DiffLineType::Delete, "fn old_item() {}"),
            (DiffLineType::Add, "fn new_item() {}"),
        ],
    );
    let known_to_unknown = diff(
        "src/lib.rs",
        "notes.unknown",
        &[
            (DiffLineType::Delete, "fn old_item() {}"),
            (DiffLineType::Add, "fn new_item() {}"),
        ],
    );

    for dark in [true, false] {
        let u2k = compute(&unknown_to_known, dark);
        assert!(u2k.get(0, 0, Side::Old, 0).is_none());
        let new = u2k
            .get(0, 0, Side::New, 1)
            .expect("known new side highlighted");
        assert_valid_coverage("fn new_item() {}", new);

        let k2u = compute(&known_to_unknown, dark);
        let old = k2u
            .get(0, 0, Side::Old, 0)
            .expect("known old side highlighted");
        assert_valid_coverage("fn old_item() {}", old);
        assert!(k2u.get(0, 0, Side::New, 1).is_none());
    }
}

#[test]
fn multiline_tokens_stay_on_right_side_and_preserve_text_in_both_palettes() {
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

    for dark in [true, false] {
        let highlights = compute(&response, dark);

        let open_comment = highlights
            .get(0, 0, Side::Old, 0)
            .expect("old comment opener highlighted");
        assert_valid_coverage("/*", open_comment);

        let old_ctx = highlights
            .get(0, 0, Side::Old, 3)
            .expect("old context line highlighted as comment");
        assert_valid_coverage(text, old_ctx);
        assert!(
            old_ctx.iter().all(|span| span.fg == open_comment[0].fg),
            "dark={dark}: old context line should stay in comment color: {old_ctx:?}"
        );

        let new_ctx = highlights
            .get(0, 0, Side::New, 3)
            .expect("new context line highlighted");
        assert_valid_coverage(text, new_ctx);
        let keyword = span_covering(text, new_ctx, "const").expect("const span");
        let string = span_covering(text, new_ctx, "<tag> & café").expect("string span");
        assert_ne!(
            keyword.fg, string.fg,
            "dark={dark}: keyword and string should have distinct colors"
        );

        assert!(highlights.get(0, 0, Side::Old, 2).is_none());
        assert!(highlights.get(0, 0, Side::New, 2).is_none());
        assert!(highlights.get(0, 0, Side::Old, 4).is_none());
        assert!(highlights.get(0, 0, Side::New, 4).is_none());
    }
}

#[test]
fn both_palettes_produce_distinct_theme_colors() {
    let text = "const message = \"hello\"; // trailing note";
    let response = diff("sample.js", "sample.js", &[(DiffLineType::Add, text)]);

    let dark = compute(&response, true);
    let light = compute(&response, false);

    let dark_spans = dark.get(0, 0, Side::New, 0).expect("dark spans");
    let light_spans = light.get(0, 0, Side::New, 0).expect("light spans");
    assert_valid_coverage(text, dark_spans);
    assert_valid_coverage(text, light_spans);

    assert!(
        distinct_colors(dark_spans) >= 3,
        "expected multiple token colors in dark theme: {dark_spans:?}"
    );
    assert!(
        distinct_colors(light_spans) >= 3,
        "expected multiple token colors in light theme: {light_spans:?}"
    );

    let dark_comment = span_covering(text, dark_spans, "//").expect("dark comment");
    let light_comment = span_covering(text, light_spans, "//").expect("light comment");
    assert_ne!(
        dark_comment.fg, light_comment.fg,
        "expected different comment colors across palettes"
    );

    let dark_colors: HashSet<_> = dark_spans.iter().map(|span| span.fg).collect();
    let light_colors: HashSet<_> = light_spans.iter().map(|span| span.fg).collect();
    assert_ne!(
        dark_colors, light_colors,
        "expected dark and light palettes to differ"
    );
}

#[test]
fn special_filenames_and_grammar_substitutions_highlight_in_both_palettes() {
    let cases = [
        (".bashrc", "export PATH=\"$HOME/bin:$PATH\""),
        (".zshrc", "if [ -n \"$ZSH\" ]; then echo ok; fi"),
        ("Dockerfile", "RUN echo \"build\" # comment"),
        ("Containerfile", "ENV MODE=\"prod\" # comment"),
        ("deploy/DockerFile", "RUN echo \"nested\" # comment"),
        ("Gemfile", "gem 'rails', '~> 7.0'"),
        ("Rakefile", "task :default => :test"),
        ("Makefile", "all: build # target"),
        ("GNUmakefile", "CC = gcc # compiler"),
        ("src/app.ts", "const count: number = 42;"),
        ("src/app.tsx", "const label = \"hello\";"),
        ("src/mod.mts", "export const ok = true;"),
        ("src/mod.cts", "const ok = true;"),
        ("src/view.jsx", "const label = \"hello\";"),
        ("src/mod.mjs", "export const ok = true;"),
        ("src/mod.cjs", "const ok = true;"),
    ];

    for (path, line) in cases {
        let response = diff(path, path, &[(DiffLineType::Add, line)]);
        for dark in [true, false] {
            let highlights = compute(&response, dark);
            let spans = highlights
                .get(0, 0, Side::New, 0)
                .unwrap_or_else(|| panic!("expected spans for {path} (dark={dark})"));
            assert_valid_coverage(line, spans);
            assert!(
                distinct_colors(spans) >= 2,
                "expected at least 2 distinct colors for {path} (dark={dark}), got {spans:?}"
            );
        }
    }
}

#[test]
fn unknown_files_dotfiles_and_out_of_bounds_fall_back_to_plain_text() {
    let unknown_paths = ["file.unknown", "README", ".gitignore", ""];
    for path in unknown_paths {
        let response = diff(path, path, &[(DiffLineType::Add, "const value = 1")]);
        for dark in [true, false] {
            let highlights = compute(&response, dark);
            assert!(
                highlights.get(0, 0, Side::New, 0).is_none(),
                "expected plain-text fallback for {path:?} (dark={dark})"
            );
            assert!(highlights.get(0, 0, Side::Old, 0).is_none());
        }
    }

    let known = diff(
        "sample.js",
        "sample.js",
        &[(DiffLineType::Add, "const value = 1")],
    );
    let highlights = compute(&known, true);
    assert!(highlights.get(1, 0, Side::New, 0).is_none());
    assert!(highlights.get(0, 1, Side::New, 0).is_none());
    assert!(highlights.get(0, 0, Side::New, 1).is_none());
}

#[test]
fn near_limit_and_over_limit_lines_for_ascii_and_unicode() {
    for ch in ['a', 'é', '😀'] {
        let at_limit = js_string_line_of_chars(ch, MAX_LINE_LENGTH);
        let over_limit = js_string_line_of_chars(ch, MAX_LINE_LENGTH + 1);

        let at_response = diff("sample.js", "sample.js", &[(DiffLineType::Add, &at_limit)]);
        let over_response = diff(
            "sample.js",
            "sample.js",
            &[(DiffLineType::Add, &over_limit)],
        );

        for dark in [true, false] {
            let at_hl = compute(&at_response, dark);
            let spans = at_hl.get(0, 0, Side::New, 0).unwrap_or_else(|| {
                panic!("expected {ch:?} line at {MAX_LINE_LENGTH} chars highlighted (dark={dark})")
            });
            assert_valid_coverage(&at_limit, spans);

            let over_hl = compute(&over_response, dark);
            assert!(
                over_hl.get(0, 0, Side::New, 0).is_none(),
                "expected {ch:?} line at {} chars unhighlighted (dark={dark})",
                MAX_LINE_LENGTH + 1
            );
        }
    }
}

#[test]
fn near_limit_and_over_limit_hunks_with_side_and_hunk_isolation() {
    for ch in ['a', 'é'] {
        let line = js_string_line_of_chars(ch, 3_999);
        assert_eq!(8 * (line.chars().count() + 1), MAX_HUNK_LENGTH);

        let mut at_entries = vec![(DiffLineType::Context, line.clone()); 8];
        let at_response = diff_hunks("sample.js", "sample.js", vec![at_entries.clone()]);
        at_entries.push((DiffLineType::Context, String::new()));
        let over_response = diff_hunks("sample.js", "sample.js", vec![at_entries]);

        for dark in [true, false] {
            let at_hl = compute(&at_response, dark);
            for row in 0..8 {
                let spans = at_hl.get(0, 0, Side::New, row).unwrap_or_else(|| {
                    panic!(
                        "expected row {row} highlighted at exact hunk limit ({ch:?}, dark={dark})"
                    )
                });
                assert_valid_coverage(&line, spans);
            }

            let over_hl = compute(&over_response, dark);
            for row in 0..9 {
                assert!(
                    over_hl.get(0, 0, Side::Old, row).is_none(),
                    "expected old row {row} unhighlighted over hunk limit ({ch:?}, dark={dark})"
                );
                assert!(
                    over_hl.get(0, 0, Side::New, row).is_none(),
                    "expected new row {row} unhighlighted over hunk limit ({ch:?}, dark={dark})"
                );
            }
        }
    }

    let oversized = js_string_line_of_chars('a', MAX_LINE_LENGTH + 1);
    let side_isolation_add = diff(
        "sample.js",
        "sample.js",
        &[
            (DiffLineType::Delete, "const oldVal = 1;"),
            (DiffLineType::Context, "const shared = 2;"),
            (DiffLineType::Add, &oversized),
        ],
    );
    let side_isolation_del = diff(
        "sample.js",
        "sample.js",
        &[
            (DiffLineType::Delete, &oversized),
            (DiffLineType::Context, "const shared = 2;"),
            (DiffLineType::Add, "const newVal = 3;"),
        ],
    );
    let oversized_meta = diff(
        "sample.js",
        "sample.js",
        &[
            (DiffLineType::Context, "const shared = 2;"),
            (DiffLineType::Meta, &"m".repeat(5_000)),
        ],
    );
    let hunk_isolation = diff_hunks(
        "sample.js",
        "sample.js",
        vec![
            vec![(DiffLineType::Add, oversized.clone())],
            vec![(DiffLineType::Add, "const ok = 1;".to_string())],
        ],
    );

    for dark in [true, false] {
        let add_hl = compute(&side_isolation_add, dark);
        assert!(add_hl.get(0, 0, Side::New, 2).is_none());
        assert!(add_hl.get(0, 0, Side::New, 1).is_none());
        assert_valid_coverage(
            "const oldVal = 1;",
            add_hl
                .get(0, 0, Side::Old, 0)
                .expect("old delete stays highlighted"),
        );
        assert_valid_coverage(
            "const shared = 2;",
            add_hl
                .get(0, 0, Side::Old, 1)
                .expect("old context stays highlighted"),
        );

        let del_hl = compute(&side_isolation_del, dark);
        assert!(del_hl.get(0, 0, Side::Old, 0).is_none());
        assert!(del_hl.get(0, 0, Side::Old, 1).is_none());
        assert_valid_coverage(
            "const shared = 2;",
            del_hl
                .get(0, 0, Side::New, 1)
                .expect("new context stays highlighted"),
        );
        assert_valid_coverage(
            "const newVal = 3;",
            del_hl
                .get(0, 0, Side::New, 2)
                .expect("new add stays highlighted"),
        );

        let meta_hl = compute(&oversized_meta, dark);
        assert_valid_coverage(
            "const shared = 2;",
            meta_hl
                .get(0, 0, Side::Old, 0)
                .expect("old unaffected by meta"),
        );
        assert_valid_coverage(
            "const shared = 2;",
            meta_hl
                .get(0, 0, Side::New, 0)
                .expect("new unaffected by meta"),
        );
        assert!(meta_hl.get(0, 0, Side::Old, 1).is_none());
        assert!(meta_hl.get(0, 0, Side::New, 1).is_none());

        let hunk_hl = compute(&hunk_isolation, dark);
        assert!(hunk_hl.get(0, 0, Side::New, 0).is_none());
        assert_valid_coverage(
            "const ok = 1;",
            hunk_hl
                .get(0, 1, Side::New, 0)
                .expect("second hunk stays highlighted"),
        );
    }
}

#[test]
fn precise_utf8_boundaries_for_multibyte_scripts_and_crlf() {
    let text = "\tconst café = \"e\u{0301} 日本語 😀 👩\u{200d}🔬\"; // note\r";
    let response = diff("sample.js", "sample.js", &[(DiffLineType::Add, text)]);

    for dark in [true, false] {
        let highlights = compute(&response, dark);
        let spans = highlights
            .get(0, 0, Side::New, 0)
            .expect("multibyte CRLF line highlighted");
        assert_valid_coverage(text, spans);

        for token in ["café", "e\u{0301}", "日本語", "😀", "👩\u{200d}🔬"] {
            assert!(
                span_covering(text, spans, token).is_some(),
                "dark={dark}: expected span covering {token:?} in {spans:?}"
            );
        }
    }
}
