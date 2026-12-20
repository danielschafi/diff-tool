//! Paint one virtual diff row as a GPUI element.
use crate::highlight::{Highlights, Side, Span};
use crate::rows::Row;
use crate::wire::{DiffFile, DiffLine, DiffLineType, DiffResponse, FileStatus};
use gpui::prelude::*;
use gpui::{AnyElement, App, HighlightStyle, Hsla, IntoElement, StyledText, div, px};
use gpui_kit::component::ActiveTheme;
const LINE_HEIGHT: f32 = 21.;
const FONT_SIZE: f32 = 13.;
const GUTTER_WIDTH: f32 = 40.;
const SIGN_WIDTH: f32 = 12.;
const TINT_ALPHA: f32 = 0.12;
/// Render a file, hunk or unified/split line row from the real wire diff.
pub fn row(
    diff: &DiffResponse,
    row: Row,
    split: bool,
    highlights: Option<&Highlights>,
    cx: &App,
) -> AnyElement {
    match (row, split) {
        (Row::File { file }, _) => file_row(diff.files.get(file), cx),
        (Row::Hunk { file, hunk }, _) => hunk_row(diff, file, hunk, cx),
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            true,
        ) => split_line_row(diff, file, hunk, left, right, highlights, cx),
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            false,
        ) => unified_line_row(diff, file, hunk, left, right, highlights, cx),
    }
}

/// The browser spells out only A/D/R and falls back to "M" for every other
/// status, so binary files are labelled "M" there too
/// (client/src/App.tsx `statusLabel`).
fn status_letter(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Modified | FileStatus::Binary => "M",
    }
}

fn status(status: FileStatus, cx: &App) -> (&'static str, Hsla) {
    let theme = cx.theme();
    let letter = status_letter(status);
    let color = match status {
        FileStatus::Added => theme.success,
        FileStatus::Deleted => theme.danger,
        _ => theme.foreground,
    };
    (letter, color)
}
/// The browser shows this under the file heading when a file has no text
/// hunks (binary files and files whose whole diff is meta lines).
const NO_TEXT_DIFF_MESSAGE: &str = "No text diff is available for this file.";

fn no_text_diff(file: &DiffFile) -> bool {
    file.hunks.is_empty()
}

fn file_row(file: Option<&DiffFile>, cx: &App) -> AnyElement {
    let Some(file) = file else {
        return div().into_any_element();
    };
    let theme = cx.theme();
    let path = match file.new_path.is_empty() {
        false => file.new_path.as_str(),
        true if !file.old_path.is_empty() => file.old_path.as_str(),
        true => "Untitled file",
    };
    let mut el = div().flex_col();
    let mut header = div().flex().items_center();
    header = header.gap_2().w_full().min_w_0().px_3().py_2();
    header = header.bg(theme.muted).border_b_1().text_sm();
    header = header.border_color(theme.border);
    let (letter, color) = status(file.status, cx);
    let badge = div().flex_none().text_color(color);
    header = header.child(badge.child(letter.to_string()));
    if let Some(module) = file.submodule_path.as_deref().filter(|m| !m.is_empty()) {
        let label = format!("Submodule {module}");
        let module = div().flex_none().text_color(theme.muted_foreground);
        header = header.child(module.child(label));
    }
    let path = div().flex_1().min_w_0().truncate().child(path.to_string());
    header = header.child(path);
    let added = div().flex_none().text_color(theme.success);
    header = header.child(added.child(format!("+{}", file.additions)));
    let removed = div().flex_none().text_color(theme.danger);
    header = header.child(removed.child(format!("-{}", file.deletions)));
    el = el.child(header);
    if no_text_diff(file) {
        let message = div().w_full().min_w_0().px_3().py_2().text_sm();
        el = el.child(
            message
                .text_color(theme.muted_foreground)
                .child(NO_TEXT_DIFF_MESSAGE.to_string()),
        );
    }
    el.into_any_element()
}

fn hunk_row(diff: &DiffResponse, file: usize, hunk: usize, cx: &App) -> AnyElement {
    let Some(block) = diff.files.get(file).and_then(|entry| entry.hunks.get(hunk)) else {
        return div().into_any_element();
    };
    let theme = cx.theme();
    let mut el = div().w_full().min_w_0().px_3().py_1().text_sm();
    el = el.bg(theme.muted.opacity(0.5)).truncate();
    el = el.font_family(theme.mono_font_family.clone());
    el.child(block.header.clone())
        .text_color(theme.muted_foreground)
        .into_any_element()
}

fn get_line(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    index: Option<usize>,
) -> Option<&DiffLine> {
    diff.files.get(file)?.hunks.get(hunk)?.lines.get(index?)
}
fn line_style(kind: Option<DiffLineType>, cx: &App) -> (Hsla, &'static str, Hsla) {
    let theme = cx.theme();
    match kind {
        Some(DiffLineType::Add) => (theme.success.opacity(TINT_ALPHA), "+", theme.success),
        Some(DiffLineType::Delete) => (theme.danger.opacity(TINT_ALPHA), "-", theme.danger),
        Some(DiffLineType::Meta) => (theme.muted.opacity(0.35), " ", theme.muted_foreground),
        _ => (theme.background, " ", theme.muted_foreground),
    }
}

fn is_meta(line: Option<&DiffLine>) -> bool {
    line.is_some_and(|line| line.kind == DiffLineType::Meta)
}

fn gutter(number: Option<u32>, cx: &App) -> AnyElement {
    let color = cx.theme().muted_foreground;
    let text = number.map(|n| n.to_string()).unwrap_or_default();
    let el = div().flex_none().w(px(GUTTER_WIDTH)).text_right();
    el.child(text).text_color(color).into_any_element()
}

fn line_number(line: &DiffLine, old_side: bool) -> Option<u32> {
    if old_side {
        line.old_line
    } else {
        line.new_line
    }
}
fn fg_color((r, g, b): (u8, u8, u8)) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    })
}

fn code_text(text: String, spans: Option<&[Span]>) -> AnyElement {
    match spans {
        Some(spans) if !spans.is_empty() => StyledText::new(text)
            .with_highlights(spans.iter().map(|s| {
                (
                    s.start..s.start + s.len,
                    HighlightStyle::color(fg_color(s.fg)),
                )
            }))
            .into_any_element(),
        _ => text.into_any_element(),
    }
}

fn unified_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    highlights: Option<&Highlights>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let line = left_line.or(right_line);
    if is_meta(line) {
        // Meta lines span the whole row, unnumbered, like the browser.
        let mut el = div().w_full().min_w_0().h(px(LINE_HEIGHT)).px_3();
        el = el
            .line_height(px(LINE_HEIGHT))
            .bg(theme.muted.opacity(0.35));
        let text = line.map(|line| line.text.clone()).unwrap_or_default();
        return el.child(meta_text(text)).into_any_element();
    }
    let (bg, marker, marker_color) = line_style(line.map(|line| line.kind), cx);
    let mut el = div().flex().items_center();
    el = el.gap_1().w_full().min_w_0().h(px(LINE_HEIGHT)).px_3();
    el = el.line_height(px(LINE_HEIGHT)).bg(bg);
    el = el
        .text_size(px(FONT_SIZE))
        .font_family(theme.mono_font_family.clone());
    el = el.child(gutter(left_line.and_then(|line| line.old_line), cx));
    el = el.child(gutter(right_line.and_then(|line| line.new_line), cx));
    let sign = div().flex_none().w(px(SIGN_WIDTH)).text_center();
    let sign = sign.text_color(marker_color);
    el = el.child(sign.child(marker.to_string()));
    let code = div().flex_1().min_w_0().truncate();
    let text = line.map(|line| line.text.clone()).unwrap_or_default();
    let spans = highlights.and_then(|h| {
        let (side, index) = match line.map(|line| line.kind) {
            Some(DiffLineType::Delete) => (Side::Old, left),
            Some(DiffLineType::Add) => (Side::New, right),
            _ => (Side::New, right.or(left)),
        };
        index.and_then(|i| h.get(file, hunk, side, i))
    });
    let code = code
        .text_color(theme.foreground)
        .child(code_text(text, spans));
    el.child(code).into_any_element()
}

fn split_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    highlights: Option<&Highlights>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let left_spans = highlights.and_then(|h| left.and_then(|i| h.get(file, hunk, Side::Old, i)));
    let right_spans = highlights.and_then(|h| right.and_then(|i| h.get(file, hunk, Side::New, i)));
    if is_meta(left_line.or(right_line)) {
        // Meta lines span both split columns once, unnumbered, not twice.
        let mut el = div().w_full().min_w_0().h(px(LINE_HEIGHT)).px_3();
        el = el
            .line_height(px(LINE_HEIGHT))
            .bg(theme.muted.opacity(0.35));
        let text = left_line
            .or(right_line)
            .map(|l| l.text.clone())
            .unwrap_or_default();
        return el.child(meta_text(text)).into_any_element();
    }
    let mut el = div().flex().items_center();
    el = el.w_full().min_w_0().h(px(LINE_HEIGHT));
    el = el.line_height(px(LINE_HEIGHT)).text_size(px(FONT_SIZE));
    el = el.font_family(theme.mono_font_family.clone());
    el = el.child(split_cell(left_line, true, true, left_spans, cx));
    el.child(split_cell(right_line, false, false, right_spans, cx))
        .into_any_element()
}

fn split_cell(
    line: Option<&DiffLine>,
    old_side: bool,
    divider: bool,
    spans: Option<&[Span]>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (tint, marker, marker_color) = line_style(line.map(|l| l.kind), cx);
    let bg = if line.is_some() {
        tint
    } else {
        theme.muted.opacity(0.35)
    };
    let number = line.and_then(|line| line_number(line, old_side));
    let mut cell = div().flex().items_center();
    cell = cell.flex_1().min_w_0().h(px(LINE_HEIGHT)).gap_1().px_3();
    cell = cell.bg(bg);
    if divider {
        cell = cell.border_r_1().border_color(theme.border);
    }
    if let Some(line) = line {
        let sign = div().flex_none().w(px(SIGN_WIDTH)).text_center();
        let sign = sign.text_color(marker_color);
        let code = div().flex_1().min_w_0().truncate();
        let code = code.text_color(theme.foreground);
        cell = cell.child(gutter(number, cx));
        cell = cell.child(sign.child(marker.to_string()));
        cell = cell.child(code.child(code_text(line.text.clone(), spans)));
    }
    cell.into_any_element()
}

fn meta_text(text: String) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .italic()
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffHunk, DiffResponse, DiffSource, DiffSummary, FileStatus};

    fn line(kind: DiffLineType) -> DiffLine {
        DiffLine {
            kind,
            text: String::new(),
            old_line: None,
            new_line: None,
        }
    }

    #[test]
    fn binary_badge_matches_browser_fallback() {
        // client/src/App.tsx `statusLabel` only spells out A/D/R and falls
        // back to "M" for every other status, binary included.
        assert_eq!(status_letter(FileStatus::Binary), "M");
        assert_eq!(status_letter(FileStatus::Modified), "M");
        assert_eq!(status_letter(FileStatus::Added), "A");
        assert_eq!(status_letter(FileStatus::Deleted), "D");
        assert_eq!(status_letter(FileStatus::Renamed), "R");
    }

    #[test]
    fn no_text_diff_message_matches_browser_wording() {
        assert_eq!(
            NO_TEXT_DIFF_MESSAGE,
            "No text diff is available for this file."
        );
        let file = DiffFile {
            id: "f".into(),
            submodule_path: None,
            old_path: String::new(),
            new_path: "b.png".into(),
            status: FileStatus::Binary,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
        };
        assert!(no_text_diff(&file));
    }

    #[test]
    fn meta_lines_are_painted_once_full_width() {
        let diff = DiffResponse {
            id: "d".into(),
            revision: "r".into(),
            source: DiffSource::Worktree,
            label: String::new(),
            base: String::new(),
            target: String::new(),
            files: vec![DiffFile {
                id: "f".into(),
                submodule_path: None,
                old_path: String::new(),
                new_path: "a.txt".into(),
                status: FileStatus::Modified,
                additions: 0,
                deletions: 0,
                hunks: vec![DiffHunk {
                    header: "@@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![line(DiffLineType::Context), line(DiffLineType::Meta)],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 0,
                deletions: 0,
            },
        };
        assert!(is_meta(Some(&diff.files[0].hunks[0].lines[1])));
        // One meta line -> one row; anchors and line indices keep the paired
        // Row::Line shape in both layouts, so navigation never re-numbers.
        for split in [true, false] {
            let rows = crate::rows::index(&diff, split);
            let line_rows: Vec<crate::rows::Row> = rows
                .into_iter()
                .filter(|row| matches!(row, crate::rows::Row::Line { .. }))
                .collect();
            assert_eq!(line_rows.len(), 2);
            assert_eq!(
                line_rows[1],
                crate::rows::Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(1),
                    right: Some(1),
                }
            );
        }
    }
}
