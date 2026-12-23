//! Paint one virtual diff row as a GPUI element.
use crate::highlight::{Highlights, Side, Span};
use crate::rows::Row;
use crate::selection::{Position, Selection};
use crate::wire::{AnchorSide, DiffFile, DiffLine, DiffLineType, DiffResponse, FileStatus};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Div, HighlightStyle, Hsla, IntoElement, Stateful, StyledText, Window, div, px,
};
use gpui_kit::component::ActiveTheme;
use std::rc::Rc;
const LINE_HEIGHT: f32 = 21.;

pub fn line_height() -> gpui::Pixels {
    px(LINE_HEIGHT)
}
const FONT_SIZE: f32 = 13.;
const GUTTER_WIDTH: f32 = 40.;
const ACTION_WIDTH: f32 = 28.;
const COMMENT_GROUP: &str = "comment-line";
const SIGN_WIDTH: f32 = 12.;
const TINT_ALPHA: f32 = 0.12;

/// Receives a clicked source position and whether Shift was held.
pub type SelectHandler = Rc<dyn Fn(Position, bool, &mut Window, &mut App)>;

/// Byte offset from the shaped text, or None on leaving the code cell.
pub type SymbolMove = Rc<dyn Fn(Position, Option<usize>, &mut App)>;
pub struct SymbolHandler {
    pub on_move: SymbolMove,
    pub focused: Option<(Position, std::ops::Range<usize>)>,
}

/// Receives a clicked `+` comment trigger position and whether Shift was held.
pub type CommentHandler = Rc<dyn Fn(Position, bool, &mut Window, &mut App)>;

#[derive(Clone, Copy)]
pub struct RowView<'a> {
    pub split: bool,
    pub wrap: bool,
    pub row_ix: usize,
    pub scroll_x: f32,
    pub highlights: Option<&'a Highlights>,
    pub selection: Option<&'a Selection>,
    pub select: Option<&'a SelectHandler>,
    pub comment: Option<&'a CommentHandler>,
    pub symbol: Option<&'a SymbolHandler>,
}

/// Render a file, hunk or unified/split line row from the real wire diff.
pub fn row(diff: &DiffResponse, row: Row, view: RowView<'_>, cx: &App) -> AnyElement {
    match (row, view.split) {
        (Row::File { file }, _) => file_row(diff.files.get(file), view.highlights, cx),
        (Row::Hunk { file, hunk }, _) => hunk_row(diff, file, hunk, cx),
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            true,
        ) => split_line_row(diff, file, hunk, left, right, view, cx),
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            false,
        ) => unified_line_row(diff, file, hunk, left, right, view, cx),
    }
}

/// The browser spells out only A/D/R and falls back to "M" for every other
/// status, so binary files are labelled "M" there too
/// (client/src/App.tsx `statusLabel`).
pub fn status_letter(status: FileStatus) -> &'static str {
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

fn file_row(file: Option<&DiffFile>, highlights: Option<&Highlights>, cx: &App) -> AnyElement {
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
    let path = div()
        .id(format!("file-title-{}", file.id))
        .role(gpui::Role::Heading)
        .aria_label(format!(
            "{path}, {} additions, {} deletions",
            file.additions, file.deletions
        ))
        .flex_1()
        .min_w_0()
        .truncate()
        .child(path.to_string());
    header = header.child(path);
    let added = div().flex_none().text_color(theme.success);
    header = header.child(added.child(crate::ui::format_additions(file.additions)));
    let removed = div().flex_none().text_color(theme.danger);
    header = header.child(removed.child(crate::ui::format_deletions(file.deletions)));
    el = el.child(header);
    if let Some(images) = highlights.and_then(|h| h.previews.get(&file.id)) {
        el = el.child(
            div()
                .flex()
                .w_full()
                .gap_2()
                .p_2()
                .children(images.iter().map(|(label, image)| {
                    div().flex_1().min_w_0().text_sm().child(*label).child(
                        gpui::img(image.clone())
                            .w_full()
                            .h(px(260.))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                })),
        );
    } else if no_text_diff(file) {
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
    el.id(format!("hunk-{file}-{hunk}"))
        .role(gpui::Role::Label)
        .aria_label(block.header.clone())
        .child(block.header.clone())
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

fn side_position(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    line: Option<usize>,
    side: AnchorSide,
) -> Option<Position> {
    line.and_then(|line| Position::for_line(diff, file, hunk, line, side))
}

fn unified_position(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
) -> Option<Position> {
    side_position(diff, file, hunk, right, AnchorSide::New)
        .or_else(|| side_position(diff, file, hunk, left, AnchorSide::Old))
}

fn is_selected(selection: Option<&Selection>, position: Option<Position>) -> bool {
    selection
        .zip(position)
        .is_some_and(|(selection, position)| selection.contains(position))
}

fn unified_selected(
    view: RowView<'_>,
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
) -> bool {
    let Some(selection) = view.selection else {
        return false;
    };
    let old = side_position(diff, file, hunk, left, AnchorSide::Old);
    let new = side_position(diff, file, hunk, right, AnchorSide::New);
    is_selected(Some(selection), old) || is_selected(Some(selection), new)
}

fn wire_select(
    mut el: Stateful<Div>,
    position: Option<Position>,
    select: Option<&SelectHandler>,
    selector: String,
) -> Stateful<Div> {
    if let (Some(position), Some(select)) = (position, select) {
        let select = select.clone();
        el = el
            .cursor_pointer()
            .debug_selector(move || selector)
            .on_click(move |event, window, cx| {
                select(position, event.modifiers().shift, window, cx);
            });
    }
    el
}

fn gutter(number: Option<u32>, cx: &App) -> AnyElement {
    let color = cx.theme().muted_foreground;
    let text = number.map(|n| n.to_string()).unwrap_or_default();
    let el = div().flex_none().w(px(GUTTER_WIDTH)).text_right();
    el.child(text).text_color(color).into_any_element()
}

fn action_slot(
    position: Option<Position>,
    comment: Option<&CommentHandler>,
    selector: String,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let slot = div().flex_none().w(px(ACTION_WIDTH)).h(px(LINE_HEIGHT));
    let Some((position, comment)) = position.zip(comment) else {
        return slot.into_any_element();
    };
    let comment = comment.clone();
    slot.child(
        div()
            .id(selector.clone())
            .role(gpui::Role::Button)
            .aria_label("Add review note")
            .debug_selector(move || selector)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .opacity(0.)
            .bg(theme.muted_foreground.opacity(0.22))
            .group_hover(COMMENT_GROUP, |s| s.opacity(1.))
            .hover(|s| s.opacity(1.).bg(theme.muted_foreground.opacity(0.35)))
            .active(|s| s.opacity(0.6))
            .cursor_pointer()
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                comment(position, event.modifiers().shift, window, cx);
            })
            .child(
                div()
                    .relative()
                    .size(px(12.))
                    .child(
                        div()
                            .absolute()
                            .top(px(5.))
                            .w_full()
                            .h(px(2.))
                            .bg(theme.foreground),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(5.))
                            .h_full()
                            .w(px(2.))
                            .bg(theme.foreground),
                    ),
            ),
    )
    .into_any_element()
}

/// Scroll only code, never the gutters, headers or split divider.
pub fn max_scroll_x(longest: usize, split: bool, width: f32) -> f32 {
    let (pane, gutters) = if split {
        (width / 2., GUTTER_WIDTH)
    } else {
        (width, 2. * GUTTER_WIDTH)
    };
    let available = pane - gutters - ACTION_WIDTH - SIGN_WIDTH - 32.;
    (longest as f32 * FONT_SIZE * 0.62 - available).max(0.)
}

fn code_cell(
    text: String,
    spans: Option<&[Span]>,
    scroll_x: f32,
    wrap: bool,
    symbol: Option<(Position, &SymbolHandler)>,
    cx: &App,
) -> Div {
    let el = div().flex_1().min_w_0().text_color(cx.theme().foreground);
    let content = if let Some((position, handler)) =
        symbol.filter(|(p, _)| p.side == AnchorSide::New)
    {
        let text =
            if let Some((_, range)) = handler.focused.as_ref().filter(|(p, _)| *p == position) {
                let highlight = HighlightStyle {
                    background_color: Some(cx.theme().primary.opacity(0.25)),
                    ..Default::default()
                };
                StyledText::new(text).with_highlights(gpui::combine_highlights(
                    code_styles(spans, cx.theme().mode.is_dark()),
                    [(range.clone(), highlight)],
                ))
            } else {
                StyledText::new(text).with_highlights(code_styles(spans, cx.theme().mode.is_dark()))
            };
        let layout = text.layout().clone();
        let moved = handler.on_move.clone();
        let left = handler.on_move.clone();
        div()
            .id("symbol-hit")
            .debug_selector(move || {
                format!(
                    "symbol-hit-{}-{}-{}",
                    position.file, position.hunk, position.line
                )
            })
            .on_mouse_move(move |event, _, cx| {
                moved(position, layout.index_for_position(event.position).ok(), cx)
            })
            .on_hover(move |inside, _, cx| {
                if !inside {
                    left(position, None, cx);
                }
            })
            .child(text)
            .into_any_element()
    } else if spans.is_some_and(|s| !s.is_empty()) {
        StyledText::new(text)
            .with_highlights(code_styles(spans, cx.theme().mode.is_dark()))
            .into_any_element()
    } else {
        text.into_any_element()
    };
    if wrap {
        el.child(div().w_full().min_w_0().whitespace_normal().child(content))
    } else {
        el.overflow_hidden()
            .child(div().ml(px(-scroll_x)).whitespace_nowrap().child(content))
    }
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

fn syntax_color(fg: (u8, u8, u8), dark: bool) -> Hsla {
    let mut color = fg_color(fg);
    // The light syntax theme includes pale colors that disappear against the
    // added, removed and selected row tints. Preserve hue while darkening them.
    if !dark {
        color.l = color.l.min(0.25);
    }
    color
}

fn code_styles(
    spans: Option<&[Span]>,
    dark: bool,
) -> impl Iterator<Item = (std::ops::Range<usize>, HighlightStyle)> {
    spans.unwrap_or_default().iter().map(move |s| {
        (
            s.start..s.start + s.len,
            HighlightStyle::color(syntax_color(s.fg, dark)),
        )
    })
}

fn accessible_line(line: &DiffLine, old_side: bool, selected: bool) -> String {
    let side = match line.kind {
        DiffLineType::Add => "Added",
        DiffLineType::Delete => "Removed",
        _ if old_side => "Old",
        _ => "New",
    };
    let number = line_number(line, old_side).unwrap_or_default();
    let state = if selected { "Selected, " } else { "" };
    format!("{state}{side} line {number}, {}", line.text)
}

fn unified_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    view: RowView<'_>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let line = left_line.or(right_line);
    if is_meta(line) {
        // Meta lines span the whole row, unnumbered, like the browser.
        let mut el = div().w_full().min_w_0().px_3();
        el = if view.wrap {
            el.min_h(px(LINE_HEIGHT))
        } else {
            el.h(px(LINE_HEIGHT))
        };
        el = el
            .line_height(px(LINE_HEIGHT))
            .bg(theme.muted.opacity(0.35));
        let text = line.map(|line| line.text.clone()).unwrap_or_default();
        return el.child(meta_text(text, view.wrap)).into_any_element();
    }
    let (bg, marker, marker_color) = line_style(line.map(|line| line.kind), cx);
    let selected = unified_selected(view, diff, file, hunk, left, right);
    let bg = if selected { theme.selection } else { bg };
    let selector = format!("diff-row-{}", view.row_ix);
    let mut el = div().id(selector.clone()).flex();
    el = if view.wrap {
        el.items_start()
    } else {
        el.items_center()
    };
    el = el
        .group(COMMENT_GROUP)
        .gap_1()
        .w_full()
        .min_w_0()
        .pl_1()
        .pr_3();
    el = if view.wrap {
        el.min_h(px(LINE_HEIGHT))
    } else {
        el.h(px(LINE_HEIGHT))
    };
    el = el.line_height(px(LINE_HEIGHT)).bg(bg);
    el = el
        .text_size(px(FONT_SIZE))
        .font_family(theme.mono_font_family.clone());
    let position = unified_position(diff, file, hunk, left, right);
    if let Some(line) = line {
        el = el.role(gpui::Role::Label).aria_label(accessible_line(
            line,
            line.kind == DiffLineType::Delete,
            selected,
        ));
    }
    el = el.child(action_slot(
        position,
        view.comment,
        format!("diff-add-{}", view.row_ix),
        cx,
    ));
    el = el.child(gutter(left_line.and_then(|line| line.old_line), cx));
    el = el.child(gutter(right_line.and_then(|line| line.new_line), cx));
    let sign = div().flex_none().w(px(SIGN_WIDTH)).text_center();
    let sign = sign.text_color(marker_color);
    el = el.child(sign.child(marker.to_string()));
    let text = line.map(|line| line.text.clone()).unwrap_or_default();
    let spans = view.highlights.and_then(|h| {
        let (side, index) = match line.map(|line| line.kind) {
            Some(DiffLineType::Delete) => (Side::Old, left),
            Some(DiffLineType::Add) => (Side::New, right),
            _ => (Side::New, right.or(left)),
        };
        index.and_then(|i| h.get(file, hunk, side, i))
    });
    let code = code_cell(
        text,
        spans,
        view.scroll_x,
        view.wrap,
        position.zip(view.symbol),
        cx,
    );
    el = wire_select(el, position, view.select, selector);
    el.child(code).into_any_element()
}

fn split_line_row(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    left: Option<usize>,
    right: Option<usize>,
    view: RowView<'_>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let left_line = get_line(diff, file, hunk, left);
    let right_line = get_line(diff, file, hunk, right);
    let left_spans = view
        .highlights
        .and_then(|h| left.and_then(|i| h.get(file, hunk, Side::Old, i)));
    let right_spans = view
        .highlights
        .and_then(|h| right.and_then(|i| h.get(file, hunk, Side::New, i)));
    if is_meta(left_line.or(right_line)) {
        // Meta lines span both split columns once, unnumbered, not twice.
        let mut el = div().w_full().min_w_0().px_3();
        el = if view.wrap {
            el.min_h(px(LINE_HEIGHT))
        } else {
            el.h(px(LINE_HEIGHT))
        };
        el = el
            .line_height(px(LINE_HEIGHT))
            .bg(theme.muted.opacity(0.35));
        let text = left_line
            .or(right_line)
            .map(|l| l.text.clone())
            .unwrap_or_default();
        return el.child(meta_text(text, view.wrap)).into_any_element();
    }
    let old_position = side_position(diff, file, hunk, left, AnchorSide::Old);
    let new_position = side_position(diff, file, hunk, right, AnchorSide::New);
    let old_selected = is_selected(view.selection, old_position);
    let new_selected = is_selected(view.selection, new_position);
    let mut el = div().flex();
    el = if view.wrap {
        el.items_stretch()
    } else {
        el.items_center()
    };
    el = el.w_full().min_w_0();
    el = if view.wrap {
        el.min_h(px(LINE_HEIGHT))
    } else {
        el.h(px(LINE_HEIGHT))
    };
    el = el.line_height(px(LINE_HEIGHT)).text_size(px(FONT_SIZE));
    el = el.font_family(theme.mono_font_family.clone());
    el = el.child(split_cell(
        SplitCell {
            line: left_line,
            old_side: true,
            divider: true,
            spans: left_spans,
            scroll_x: view.scroll_x,
            wrap: view.wrap,
            selected: old_selected,
            position: old_position,
            symbol: None,
            select: view.select,
            comment: view.comment,
            row_ix: view.row_ix,
        },
        cx,
    ));
    el.child(split_cell(
        SplitCell {
            line: right_line,
            old_side: false,
            divider: false,
            spans: right_spans,
            scroll_x: view.scroll_x,
            wrap: view.wrap,
            selected: new_selected,
            position: new_position,
            symbol: view.symbol,
            select: view.select,
            comment: view.comment,
            row_ix: view.row_ix,
        },
        cx,
    ))
    .into_any_element()
}

struct SplitCell<'a> {
    line: Option<&'a DiffLine>,
    old_side: bool,
    divider: bool,
    scroll_x: f32,
    wrap: bool,
    spans: Option<&'a [Span]>,
    selected: bool,
    position: Option<Position>,
    symbol: Option<&'a SymbolHandler>,
    select: Option<&'a SelectHandler>,
    comment: Option<&'a CommentHandler>,
    row_ix: usize,
}

fn split_cell(cell: SplitCell<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let SplitCell {
        line,
        old_side,
        divider,
        scroll_x,
        wrap,
        spans,
        selected,
        position,
        symbol,
        select,
        comment,
        row_ix,
    } = cell;
    let (tint, marker, marker_color) = line_style(line.map(|l| l.kind), cx);
    let bg = if selected {
        theme.selection
    } else if line.is_some() {
        tint
    } else {
        theme.muted.opacity(0.35)
    };
    let number = line.and_then(|line| line_number(line, old_side));
    let side = if old_side { "old" } else { "new" };
    let selector = format!("diff-row-{row_ix}-{side}");
    let add_selector = format!("diff-add-{row_ix}-{side}");
    let mut el = div().id(selector.clone()).flex();
    el = if wrap {
        el.items_start()
    } else {
        el.items_center()
    };
    el = el
        .group(COMMENT_GROUP)
        .flex_1()
        .min_w_0()
        .gap_1()
        .pl_1()
        .pr_3();
    el = if wrap {
        el.min_h(px(LINE_HEIGHT))
    } else {
        el.h(px(LINE_HEIGHT))
    };
    el = el.bg(bg);
    if divider {
        el = el.border_r_1().border_color(theme.border);
    }
    if let Some(line) = line {
        el = el
            .role(gpui::Role::Label)
            .aria_label(accessible_line(line, old_side, selected));
        let sign = div().flex_none().w(px(SIGN_WIDTH)).text_center();
        let sign = sign.text_color(marker_color);
        let code = code_cell(
            line.text.clone(),
            spans,
            scroll_x,
            wrap,
            position.zip(symbol),
            cx,
        );
        el = el.child(action_slot(position, comment, add_selector, cx));
        el = el.child(gutter(number, cx));
        el = el.child(sign.child(marker.to_string()));
        el = el.child(code);
    }
    wire_select(el, position, select, selector).into_any_element()
}

fn meta_text(text: String, wrap: bool) -> AnyElement {
    let el = div().flex_1().min_w_0().italic();
    let el = if wrap {
        el.whitespace_normal()
    } else {
        el.truncate()
    };
    el.child(text).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffHunk, DiffResponse, DiffSource, DiffSummary, FileStatus};

    #[test]
    fn light_syntax_colors_are_darkened_without_changing_dark_mode() {
        for fg in [(255, 255, 255), (180, 160, 70), (20, 60, 90)] {
            let original = fg_color(fg);
            let light = syntax_color(fg, false);
            let dark = syntax_color(fg, true);
            assert!(light.l <= 0.25);
            assert_eq!(light.h, original.h);
            assert_eq!(light.s, original.s);
            assert_eq!(dark, original);
        }
    }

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
    fn selection_marks_source_side_for_deleted_rows_and_old_context() {
        use crate::selection::Selection;
        use crate::wire::AnchorSide::{New, Old};

        let diff = DiffResponse {
            previews: Default::default(),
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
                additions: 1,
                deletions: 2,
                hunks: vec![DiffHunk {
                    header: "@@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineType::Context,
                            text: "top".into(),
                            old_line: Some(1),
                            new_line: Some(1),
                        },
                        DiffLine {
                            kind: DiffLineType::Delete,
                            text: "a".into(),
                            old_line: Some(2),
                            new_line: None,
                        },
                        DiffLine {
                            kind: DiffLineType::Delete,
                            text: "b".into(),
                            old_line: Some(3),
                            new_line: None,
                        },
                        DiffLine {
                            kind: DiffLineType::Add,
                            text: "c".into(),
                            old_line: None,
                            new_line: Some(2),
                        },
                        DiffLine {
                            kind: DiffLineType::Context,
                            text: "end".into(),
                            old_line: Some(4),
                            new_line: Some(3),
                        },
                    ],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 1,
                deletions: 2,
            },
        };
        let position = |line, side| Position {
            file: 0,
            hunk: 0,
            line,
            side,
        };
        let deleted = Selection::single(position(1, Old))
            .extend(position(2, Old))
            .unwrap();
        let view = RowView {
            split: false,
            wrap: false,
            row_ix: 0,
            scroll_x: 0.,
            highlights: None,
            selection: Some(&deleted),
            select: None,
            comment: None,
            symbol: None,
        };
        assert!(unified_selected(view, &diff, 0, 0, Some(1), None));
        assert!(unified_selected(view, &diff, 0, 0, Some(2), None));
        assert!(!unified_selected(view, &diff, 0, 0, None, Some(3)));
        assert!(!unified_selected(view, &diff, 0, 0, Some(0), Some(0)));
        assert!(is_selected(
            view.selection,
            side_position(&diff, 0, 0, Some(1), Old)
        ));
        assert!(!is_selected(
            view.selection,
            side_position(&diff, 0, 0, Some(1), New)
        ));

        let old_context = Selection::single(position(0, Old));
        let context_view = RowView {
            selection: Some(&old_context),
            ..view
        };
        assert!(unified_selected(
            context_view,
            &diff,
            0,
            0,
            Some(0),
            Some(0)
        ));
        assert!(is_selected(
            context_view.selection,
            side_position(&diff, 0, 0, Some(0), Old)
        ));
        assert!(!is_selected(
            context_view.selection,
            side_position(&diff, 0, 0, Some(0), New)
        ));
        assert!(!unified_selected(
            context_view,
            &diff,
            0,
            0,
            Some(4),
            Some(4)
        ));
    }

    #[test]
    fn meta_lines_are_painted_once_full_width() {
        let diff = DiffResponse {
            previews: Default::default(),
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

    /// Renders one unified context row whose text can be swapped between
    /// draws, so a test can measure how different strings soft-wrap.
    struct WrappedRowView {
        text: String,
    }

    impl gpui::Render for WrappedRowView {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            // The debug selector mirrors the wrapper `main.rs` puts around
            // rows so tests can read the rendered row bounds. The outer div
            // fills the window so the measured div gets a definite width,
            // like the list that hosts rows in the real app.
            div().child(
                div()
                    .w_full()
                    .debug_selector(|| "wrap-test-row".into())
                    .child(row(
                        &single_line_diff(&self.text),
                        crate::rows::Row::Line {
                            file: 0,
                            hunk: 0,
                            left: Some(0),
                            right: Some(0),
                        },
                        RowView {
                            split: false,
                            wrap: true,
                            row_ix: 0,
                            scroll_x: 0.,
                            highlights: None,
                            selection: None,
                            select: None,
                            comment: None,
                            symbol: None,
                        },
                        cx,
                    )),
            )
        }
    }

    fn single_line_diff(text: &str) -> DiffResponse {
        DiffResponse {
            previews: Default::default(),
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
                    lines: vec![DiffLine {
                        kind: DiffLineType::Context,
                        text: text.into(),
                        old_line: Some(1),
                        new_line: Some(1),
                    }],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 0,
                deletions: 0,
            },
        }
    }

    /// Set the row text, draw the window and return the rendered row height
    /// from the `wrap-test-row` debug selector.
    fn rendered_row_height(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<WrappedRowView>,
        text: &str,
    ) -> gpui::Pixels {
        cx.update(|_, cx| view.update(cx, |view, _| view.text = text.to_string()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds("wrap-test-row")
            .unwrap_or_else(|| panic!("missing debug selector wrap-test-row"))
            .size
            .height
    }

    #[gpui::test]
    fn leading_spaces_survive_actual_soft_wrap(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|_window, _cx| WrappedRowView {
            text: "x".repeat(64),
        });
        cx.simulate_resize(gpui::size(px(1536.), px(400.)));

        let fits_one_line = |cx: &mut gpui::VisualTestContext, text: &str| {
            rendered_row_height(cx, &view, text) == px(LINE_HEIGHT)
        };

        // Find the longest run of `x` that still fits on one visual line in
        // this window; anything wider soft-wraps and grows the row.
        let mut lo = 1;
        let mut hi = 64;
        while fits_one_line(cx, &"x".repeat(hi)) {
            lo = hi;
            hi *= 2;
            assert!(hi <= 16384, "row never wrapped; is text shaping broken?");
        }
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if fits_one_line(cx, &"x".repeat(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }

        // Control: one `x` short of the wrap point stays on a single line.
        let tail = "x".repeat(lo.saturating_sub(1));
        assert_eq!(rendered_row_height(cx, &view, &tail), px(LINE_HEIGHT));

        // The same tail prefixed with leading spaces must cross the wrap
        // width and soft-wrap onto a second line, proving the spaces still
        // consume layout width. A regression that collapses leading
        // whitespace under wrap renders this flush-left like `tail` and
        // fails here. Sixteen spaces are wider than one `x` in any font.
        let indented = format!("{}{tail}", " ".repeat(16));
        assert_eq!(
            rendered_row_height(cx, &view, &indented),
            px(2. * LINE_HEIGHT)
        );
    }
}
