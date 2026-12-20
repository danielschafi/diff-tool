//! Paint one virtual diff row as a GPUI element.
use crate::rows::Row;
use crate::wire::{DiffFile, DiffLine, DiffLineType, DiffResponse, FileStatus};
use gpui::prelude::*;
use gpui::{AnyElement, App, Hsla, IntoElement, div, px};
use gpui_kit::component::ActiveTheme;
const LINE_HEIGHT: f32 = 21.;
const FONT_SIZE: f32 = 13.;
const GUTTER_WIDTH: f32 = 40.;
const SIGN_WIDTH: f32 = 12.;
const TINT_ALPHA: f32 = 0.12;
/// Render a file, hunk or unified/split line row from the real wire diff.
pub fn row(diff: &DiffResponse, row: Row, split: bool, cx: &App) -> AnyElement {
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
        ) => split_line_row(diff, file, hunk, left, right, cx),
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            false,
        ) => unified_line_row(diff, file, hunk, left, right, cx),
    }
}

fn status(status: FileStatus, cx: &App) -> (&'static str, Hsla) {
    let theme = cx.theme();
    match status {
        FileStatus::Added => ("A", theme.success),
        FileStatus::Deleted => ("D", theme.danger),
        FileStatus::Renamed => ("R", theme.foreground),
        FileStatus::Modified => ("M", theme.foreground),
        FileStatus::Binary => ("B", theme.foreground),
    }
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
    let mut el = div().flex().items_center();
    el = el.gap_2().w_full().min_w_0().px_3().py_2();
    el = el.bg(theme.muted).border_b_1().text_sm();
    el = el.border_color(theme.border);
    let (letter, color) = status(file.status, cx);
    let badge = div().flex_none().text_color(color);
    el = el.child(badge.child(letter.to_string()));
    if let Some(module) = file.submodule_path.as_deref().filter(|m| !m.is_empty()) {
        let label = format!("Submodule {module}");
        let module = div().flex_none().text_color(theme.muted_foreground);
        el = el.child(module.child(label));
    }
    let path = div().flex_1().min_w_0().truncate().child(path.to_string());
    el = el.child(path);
    let added = div().flex_none().text_color(theme.success);
    el = el.child(added.child(format!("+{}", file.additions)));
    let removed = div().flex_none().text_color(theme.danger);
    el.child(removed.child(format!("-{}", file.deletions)))
        .into_any_element()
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

fn get_line<'a>(
    diff: &'a DiffResponse,
    file: usize,
    hunk: usize,
    index: Option<usize>,
) -> Option<&'a DiffLine> {
    diff.files.get(file)?.hunks.get(hunk)?.lines.get(index?)
}
fn line_style(kind: Option<DiffLineType>, cx: &App) -> (Hsla, &'static str, Hsla) {
    let theme = cx.theme();
    match kind {
        Some(DiffLineType::Add) => (theme.success.opacity(TINT_ALPHA), "+", theme.success),
        Some(DiffLineType::Delete) => (theme.danger.opacity(TINT_ALPHA), "-", theme.danger),
        _ => (theme.background, " ", theme.muted_foreground),
    }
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
fn unified_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let line = left_line.or(right_line);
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
    let code = code.text_color(theme.foreground).child(text);
    el.child(code).into_any_element()
}

fn split_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let mut el = div().flex().items_center();
    el = el.w_full().min_w_0().h(px(LINE_HEIGHT));
    el = el.line_height(px(LINE_HEIGHT)).text_size(px(FONT_SIZE));
    el = el.font_family(theme.mono_font_family.clone());
    el = el.child(split_cell(left_line, true, true, cx));
    el.child(split_cell(right_line, false, false, cx))
        .into_any_element()
}

fn split_cell(line: Option<&DiffLine>, old_side: bool, divider: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (tint, marker, marker_color) = line_style(line.map(|l| l.kind), cx);
    let bg = if line.is_some() {
        tint
    } else {
        theme.muted.opacity(0.35)
    };
    let number = line.map(|line| line_number(line, old_side));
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
        cell = cell.child(code.child(line.text.clone()));
    }
    cell.into_any_element()
}
