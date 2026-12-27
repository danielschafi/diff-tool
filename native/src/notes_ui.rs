//! Helpers and GPUI renderers for inline notes, anchors, and detached note history.

use crate::api::SelectedSession;
use crate::review::markers::resolve_in_diff;
use crate::rows::Row;
use crate::selection::Selection;
use crate::wire::{
    Anchor, AnchorSide, DiffFile, DiffResponse, Note, NoteMode, NoteStatus, Session,
};
use gpui::prelude::*;
use gpui::{AnyElement, App, StyleRefinement, Window, div, px, rems};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use std::collections::HashMap;
use std::rc::Rc;

pub type NoteCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Build a wire [`Anchor`] from a diff selection, adding `"worktree"` when
/// reviewing a linked worktree.
pub fn build_anchor(
    selection: Selection,
    diff: &DiffResponse,
    linked_worktree: Option<&str>,
) -> Option<Anchor> {
    let mut anchor = selection.anchor_to(diff)?;
    if let Some(worktree) = linked_worktree.filter(|path| !path.is_empty()) {
        anchor.extra.insert(
            "worktree".to_string(),
            serde_json::Value::String(worktree.to_string()),
        );
    }
    Some(anchor)
}

/// Format an anchor as `"path:line"` or `"path:start–end"`.
pub fn format_anchor_label(anchor: &Anchor) -> String {
    let side = anchor.side.unwrap_or(if anchor.new_line.is_some() {
        AnchorSide::New
    } else {
        AnchorSide::Old
    });
    let (start, end) = match side {
        AnchorSide::Old => (anchor.old_line, anchor.end_old_line),
        AnchorSide::New => (anchor.new_line, anchor.end_new_line),
    };
    match (start, end) {
        (Some(s), Some(e)) if e != s => format!("{}:{s}–{e}", anchor.path),
        (Some(s), _) => format!("{}:{s}", anchor.path),
        (None, _) => anchor.path.clone(),
    }
}

/// Partition saved notes into row-anchored notes and detached ("earlier code") notes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NoteLayout {
    pub by_row: HashMap<usize, Vec<usize>>,
    pub detached: Vec<usize>,
    pub sides: HashMap<usize, AnchorSide>,
    pub current_locations: HashMap<usize, String>,
    pub relocated_hints: HashMap<usize, String>,
}

fn relocated_hint_for(
    anchor: &Anchor,
    marker: &crate::review::markers::Marker,
    files: &[DiffFile],
) -> Option<String> {
    let (saved_start, saved_end) = match marker.side {
        AnchorSide::Old => (anchor.old_line, anchor.end_old_line.or(anchor.old_line)),
        AnchorSide::New => (anchor.new_line, anchor.end_new_line.or(anchor.new_line)),
    };
    let lines = &files.get(marker.file)?.hunks.get(marker.hunk)?.lines;
    let line_num = |row_ix: usize| -> Option<u32> {
        let line = lines.get(row_ix)?;
        match marker.side {
            AnchorSide::Old => line.old_line,
            AnchorSide::New => line.new_line,
        }
    };
    let resolved_start = line_num(marker.start_row);
    let resolved_end = line_num(marker.end_row);
    if resolved_start == saved_start && resolved_end == saved_end {
        return None;
    }
    match (saved_start, saved_end) {
        (Some(s), Some(e)) if e != s => Some(format!("Moved from lines {s}–{e}")),
        (Some(s), _) => Some(format!("Moved from line {s}")),
        _ => None,
    }
}

/// Resolve each note's marker against the diff files and map it to its rendered
/// row index in `rows`. Notes whose marker returns `None` go into `detached`.
pub fn place_notes(notes: &[Note], diff: &DiffResponse, rows: &[Row]) -> NoteLayout {
    place_visible_notes(notes, diff, rows, None)
}

pub fn place_visible_notes(
    notes: &[Note],
    diff: &DiffResponse,
    rows: &[Row],
    hidden: Option<&std::collections::HashSet<String>>,
) -> NoteLayout {
    let mut layout = NoteLayout::default();
    for (note_ix, note) in notes.iter().enumerate() {
        if is_hidden(note, hidden) {
            continue;
        }
        let Some(marker) = resolve_in_diff(&note.anchor, diff) else {
            layout.detached.push(note_ix);
            continue;
        };
        let file = &diff.files[marker.file];
        let lines = &file.hunks[marker.hunk].lines;
        let number = |index: usize| match marker.side {
            AnchorSide::New => lines[index].new_line,
            AnchorSide::Old => lines[index].old_line,
        };
        if let (Some(start), Some(end)) = (number(marker.start_row), number(marker.end_row)) {
            let path = if file.new_path.is_empty() {
                &file.old_path
            } else {
                &file.new_path
            };
            let range = if start == end {
                start.to_string()
            } else {
                format!("{start}–{end}")
            };
            let side = if marker.side == AnchorSide::Old {
                " · old"
            } else {
                ""
            };
            layout
                .current_locations
                .insert(note_ix, format!("{path}:{range}{side}"));
        }
        if let Some(row_ix) = rows.iter().position(|row| match *row {
            Row::Line {
                file,
                hunk,
                left,
                right,
            } => {
                file == marker.file
                    && hunk == marker.hunk
                    && match marker.side {
                        AnchorSide::Old => left == Some(marker.end_row),
                        AnchorSide::New => right == Some(marker.end_row),
                    }
            }
            _ => false,
        }) {
            layout.by_row.entry(row_ix).or_default().push(note_ix);
            layout.sides.insert(note_ix, marker.side);
            if let Some(hint) = relocated_hint_for(&note.anchor, &marker, &diff.files) {
                layout.relocated_hints.insert(note_ix, hint);
            }
        }
    }
    layout
}

pub fn mode_badge_label(mode: NoteMode) -> &'static str {
    match mode {
        NoteMode::Change => "Request change",
        NoteMode::Ask => "Ask a question",
    }
}

pub fn is_hidden(note: &Note, hidden: Option<&std::collections::HashSet<String>>) -> bool {
    is_resolved(note) && hidden.is_some_and(|ids| ids.contains(&note.id))
}

pub fn is_resolved(note: &Note) -> bool {
    note.status == NoteStatus::Answered
        || (note.status == NoteStatus::Sent && (note.answer.is_some() || note.reply.is_some()))
}

pub fn status_badge_label(note: &Note) -> &'static str {
    if is_resolved(note) {
        return "Answered";
    }
    match note.status {
        NoteStatus::Draft => "Draft",
        NoteStatus::Queued => "Queued",
        NoteStatus::Sent => "Sent",
        NoteStatus::Answered => "Answered",
        NoteStatus::Error => "Error",
    }
}

/// Return a target badge label only when the note's destination differs from the
/// active toolbar target.
pub fn note_target_diff_label(
    note_session: Option<&str>,
    active: &SelectedSession,
    sessions: &[&Session],
) -> Option<String> {
    let label_for = |session_id: Option<&str>| -> String {
        match session_id {
            None => "Target: Copy prompt manually".to_string(),
            Some(id) => {
                let name = sessions
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.name.as_deref())
                    .unwrap_or(id);
                format!("Target: {name}")
            }
        }
    };
    match active {
        SelectedSession::Session(active_id) => {
            if note_session == Some(active_id.as_str()) {
                None
            } else {
                Some(label_for(note_session))
            }
        }
        SelectedSession::Manual => {
            if note_session.is_none() {
                None
            } else {
                Some(label_for(note_session))
            }
        }
        SelectedSession::Unselected => Some(label_for(note_session)),
    }
}

pub struct NoteCardProps<'a> {
    pub note: &'a Note,
    pub target_label: Option<String>,
    pub relocated_hint: Option<String>,
    pub busy: bool,
    pub active: bool,
    pub show_anchor_snippet: bool,
    pub send_label: Option<&'a str>,
    pub on_send: Option<NoteCallback>,
    pub preview_label: Option<&'a str>,
    pub on_preview: Option<NoteCallback>,
    pub on_edit: Option<NoteCallback>,
    pub on_delete: Option<NoteCallback>,
    pub on_cancel_queued: Option<NoteCallback>,
}

/// Render the canonical `(mode, status)` badge pair shared by inline note
/// cards and the Review pane.
pub fn render_note_badges(note: &Note, _cx: &App) -> (Tag, Tag) {
    let mode_tag = match note.mode {
        NoteMode::Change => Tag::secondary()
            .outline()
            .small()
            .child(mode_badge_label(note.mode)),
        NoteMode::Ask => Tag::info()
            .outline()
            .small()
            .child(mode_badge_label(note.mode)),
    };
    let status_label = status_badge_label(note);
    let status_tag = if is_resolved(note) {
        Tag::success().outline().small().child(status_label)
    } else {
        match note.status {
            NoteStatus::Draft => Tag::secondary().small().child(status_label),
            NoteStatus::Queued => Tag::warning().small().child(status_label),
            NoteStatus::Sent => Tag::info().small().child(status_label),
            NoteStatus::Answered => Tag::success().small().child(status_label),
            NoteStatus::Error => Tag::danger().small().child(status_label),
        }
    };
    (mode_tag, status_tag)
}

/// Render a saved note card beneath a diff line or in `"Notes on earlier code"`.
pub fn render_note_card(props: NoteCardProps<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let note = props.note;
    let is_draft = note.status == NoteStatus::Draft;
    let is_queued = note.status == NoteStatus::Queued;
    let (mode_tag, status_tag) = render_note_badges(note, cx);

    let mut header = h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(mode_tag)
                .child(status_tag)
                .children(
                    props
                        .target_label
                        .map(|label| Tag::secondary().outline().small().child(label)),
                )
                .children(props.relocated_hint.map(|hint| {
                    let note_id = note.id.clone();
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .debug_selector(move || format!("note-relocated-{note_id}"))
                        .child(hint)
                })),
        );

    if is_draft {
        let mut actions = h_flex().items_center().gap_1();
        let anchor = format_anchor_label(&note.anchor);
        if let Some(on_send) = props.on_send {
            let note_id = note.id.clone();
            let press_id = format!("note-send-{}", note.id);
            let press_for_click = press_id.clone();
            let send_action = props.send_label.unwrap_or("Send");
            let send_tooltip = if send_action == "Copy" {
                "Copy this draft to the clipboard"
            } else {
                "Send this draft to its agent session"
            };
            actions = actions.child(crate::ui::pulse(
                &press_id,
                Button::new(press_id.clone())
                    .small()
                    .outline()
                    .label(send_action)
                    .accessibility_label(format!("{send_action} draft at {anchor}"))
                    .tooltip(send_tooltip)
                    .disabled(props.busy)
                    .debug_selector(move || format!("note-send-{note_id}"))
                    .on_click(move |_, window, cx| {
                        crate::ui::mark_press(&press_for_click);
                        on_send(window, cx);
                    }),
            ));
        }
        if let Some(on_preview) = props.on_preview {
            let note_id = note.id.clone();
            let press_id = format!("note-preview-{}", note.id);
            let press_for_click = press_id.clone();
            actions = actions.child(crate::ui::pulse(
                &press_id,
                Button::new(press_id.clone())
                    .small()
                    .outline()
                    .label(props.preview_label.unwrap_or("Preview"))
                    .accessibility_label(format!("Preview prompt for draft at {anchor}"))
                    .tooltip("Preview the prompt before sending")
                    .disabled(props.busy)
                    .debug_selector(move || format!("note-preview-{note_id}"))
                    .on_click(move |_, window, cx| {
                        crate::ui::mark_press(&press_for_click);
                        on_preview(window, cx);
                    }),
            ));
        }
        if let Some(on_edit) = props.on_edit {
            let note_id = note.id.clone();
            let press_id = format!("note-edit-{}", note.id);
            let press_for_click = press_id.clone();
            actions = actions.child(crate::ui::pulse(
                &press_id,
                Button::new(press_id.clone())
                    .small()
                    .outline()
                    .label("Edit")
                    .disabled(props.busy)
                    .debug_selector(move || format!("note-edit-{note_id}"))
                    .on_click(move |_, window, cx| {
                        crate::ui::mark_press(&press_for_click);
                        on_edit(window, cx);
                    }),
            ));
        }
        if let Some(on_delete) = props.on_delete {
            let note_id = note.id.clone();
            let press_id = format!("note-delete-{}", note.id);
            let press_for_click = press_id.clone();
            actions = actions.child(crate::ui::pulse(
                &press_id,
                Button::new(press_id.clone())
                    .small()
                    .ghost()
                    .danger()
                    .label("Delete")
                    .disabled(props.busy)
                    .debug_selector(move || format!("note-delete-{note_id}"))
                    .on_click(move |_, window, cx| {
                        crate::ui::mark_press(&press_for_click);
                        on_delete(window, cx);
                    }),
            ));
        }
        header = header.child(actions);
    } else if is_queued && let Some(on_cancel) = props.on_cancel_queued {
        let note_id = note.id.clone();
        let press_id = format!("note-cancel-{}", note.id);
        let press_for_click = press_id.clone();
        header = header.child(crate::ui::pulse(
            &press_id,
            Button::new(press_id.clone())
                .small()
                .outline()
                .label("Cancel queued send")
                .disabled(props.busy)
                .debug_selector(move || format!("note-cancel-{note_id}"))
                .on_click(move |_, window, cx| {
                    crate::ui::mark_press(&press_for_click);
                    on_cancel(window, cx);
                }),
        ));
    }

    let mut card = v_flex()
        .id(format!("note-card-{}", note.id))
        .debug_selector({
            let note_id = note.id.clone();
            move || format!("note-card-{note_id}")
        })
        .w_full()
        .min_w_0()
        .gap_2()
        .p_3()
        .rounded(theme.radius)
        .border_1()
        .border_color(if props.active {
            theme.primary
        } else {
            theme.border
        })
        .bg(theme.muted.opacity(0.3))
        .text_color(theme.foreground)
        .child(header);

    if props.show_anchor_snippet {
        card = card.child(
            div()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(format_anchor_label(&note.anchor)),
        );
        if let Some(snippet) = note
            .anchor
            .original_text
            .as_deref()
            .filter(|text| !text.is_empty())
        {
            card = card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(snippet.to_string()),
            );
        }
    }

    card = card.child(
        div()
            .id(format!("note-body-{}", note.id))
            .role(gpui::Role::Label)
            .aria_label(note.body.clone())
            .w_full()
            .min_w_0()
            .text_sm()
            .child(note.body.clone()),
    );

    let agent_reply = match note.mode {
        NoteMode::Ask => note.answer.as_deref().or(note.reply.as_deref()),
        NoteMode::Change => note.reply.as_deref().or(note.answer.as_deref()),
    };
    if let Some(reply) = agent_reply {
        let reply_label = "Agent response";
        let note_id = note.id.clone();
        card = card.child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .pt_2()
                .border_t_1()
                .border_color(theme.border)
                .debug_selector(move || format!("note-reply-{note_id}"))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(reply_label),
                )
                .child(render_agent_response(
                    format!("note-response-{}", note.id),
                    reply,
                )),
        );
    }

    card.into_any_element()
}

/// Render an agent response as selectable Markdown in a compact card.
pub fn render_agent_response(id: impl Into<gpui::ElementId>, text: &str) -> AnyElement {
    TextView::markdown(id, text)
        .style(
            TextViewStyle::default()
                .paragraph_gap(rems(0.5))
                .code_block(StyleRefinement::default().px_2().py_2()),
        )
        .selectable(true)
        .on_link_click(|destination, event, _window, cx| {
            let activate = match event {
                gpui::ClickEvent::Mouse(click) => matches!(
                    click.up.button,
                    gpui::MouseButton::Left | gpui::MouseButton::Middle
                ),
                gpui::ClickEvent::Keyboard(_) => true,
                gpui::ClickEvent::Touch(click) => !click.long_press,
            };
            if activate
                && (destination.starts_with("https://") || destination.starts_with("http://"))
            {
                cx.open_url(destination);
            }
        })
        .text_sm()
        .w_full()
        .min_w_0()
        .into_any_element()
}

/// Quiet `"Notes on earlier code"` section for notes whose anchor does not
/// resolve to any line in the active diff.
pub fn render_detached_notes_section(items: Vec<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .id("detached-notes-section")
        .debug_selector(|| "detached-notes-section".into())
        .w_full()
        .max_w(px(820.))
        .gap_2()
        .px_4()
        .py_3()
        .mt_2()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Notes on earlier code"),
        )
        .children(items)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows;
    use crate::selection::Position;
    use crate::wire::{DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus};

    fn sample_diff() -> DiffResponse {
        DiffResponse {
            previews: Default::default(),
            id: "diff-1".into(),
            revision: "rev-1".into(),
            source: crate::wire::DiffSource::Worktree,
            label: "Worktree".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![DiffFile {
                id: "f1".into(),
                submodule_path: None,
                old_path: "src/a.ts".into(),
                new_path: "src/a.ts".into(),
                status: FileStatus::Modified,
                additions: 2,
                deletions: 1,
                hunks: vec![DiffHunk {
                    header: "@@ -1,2 +1,3 @@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineType::Context,
                            text: "a".into(),
                            old_line: Some(1),
                            new_line: Some(1),
                        },
                        DiffLine {
                            kind: DiffLineType::Add,
                            text: "b".into(),
                            old_line: None,
                            new_line: Some(2),
                        },
                        DiffLine {
                            kind: DiffLineType::Add,
                            text: "c".into(),
                            old_line: None,
                            new_line: Some(3),
                        },
                    ],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 2,
                deletions: 1,
            },
        }
    }

    #[test]
    fn build_anchor_sets_range_revision_and_linked_worktree() {
        let diff = sample_diff();
        let sel = Selection::single(Position {
            file: 0,
            hunk: 0,
            line: 1,
            side: AnchorSide::New,
        })
        .extend(Position {
            file: 0,
            hunk: 0,
            line: 2,
            side: AnchorSide::New,
        })
        .unwrap();
        let anchor = build_anchor(sel, &diff, Some("/tmp/wt")).unwrap();
        assert_eq!(anchor.path, "src/a.ts");
        assert_eq!(anchor.new_line, Some(2));
        assert_eq!(anchor.end_new_line, Some(3));
        assert_eq!(anchor.side, Some(AnchorSide::New));
        assert_eq!(anchor.revision.as_deref(), Some("rev-1"));
        assert_eq!(anchor.original_text.as_deref(), Some("b\nc"));
        assert_eq!(
            anchor.extra.get("worktree").and_then(|v| v.as_str()),
            Some("/tmp/wt")
        );
        assert_eq!(format_anchor_label(&anchor), "src/a.ts:2–3");

        let single = build_anchor(
            Selection::single(Position {
                file: 0,
                hunk: 0,
                line: 0,
                side: AnchorSide::New,
            }),
            &diff,
            None,
        )
        .unwrap();
        assert!(!single.extra.contains_key("worktree"));
        assert_eq!(format_anchor_label(&single), "src/a.ts:1");
    }

    #[test]
    fn place_notes_maps_resolved_markers_and_separates_detached_notes() {
        let diff = sample_diff();
        let row_list = rows::index(&diff, false);
        let mapped_note = Note {
            id: "n1".into(),
            review_id: "diff-1".into(),
            mode: NoteMode::Change,
            body: "Fix b..c".into(),
            anchor: Anchor {
                path: "src/a.ts".into(),
                old_line: None,
                new_line: Some(2),
                end_old_line: None,
                end_new_line: Some(3),
                side: Some(AnchorSide::New),
                revision: Some("rev-1".into()),
                original_text: Some("b\nc".into()),
                extra: Default::default(),
            },
            session_id: None,
            status: NoteStatus::Draft,
            answer: None,
            reply: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let detached_note = Note {
            id: "n2".into(),
            review_id: "diff-1".into(),
            mode: NoteMode::Ask,
            body: "Earlier".into(),
            anchor: Anchor {
                path: "src/removed.ts".into(),
                old_line: Some(9),
                new_line: None,
                end_old_line: None,
                end_new_line: None,
                side: Some(AnchorSide::Old),
                revision: Some("rev-0".into()),
                original_text: Some("old code".into()),
                extra: Default::default(),
            },
            session_id: Some("s1".into()),
            status: NoteStatus::Sent,
            answer: Some("Because".into()),
            reply: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let layout = place_notes(&[mapped_note, detached_note], &diff, &row_list);
        // Row 0 = File, 1 = Hunk, 2 = line 0, 3 = line 1, 4 = line 2 (end_row=2).
        assert_eq!(layout.by_row.get(&4), Some(&vec![0]));
        assert_eq!(layout.detached, vec![1]);
        assert_eq!(layout.sides.get(&0), Some(&AnchorSide::New));
        assert!(layout.relocated_hints.is_empty());
    }

    #[test]
    fn relocated_hints_and_answered_badges_work_for_both_modes() {
        let diff = sample_diff();
        let unified = rows::index(&diff, false);
        let split = rows::index(&diff, true);
        let relocated = Note {
            id: "n-reloc".into(),
            review_id: "diff-1".into(),
            mode: NoteMode::Change,
            body: "Still relevant".into(),
            anchor: Anchor {
                path: "src/a.ts".into(),
                old_line: None,
                new_line: Some(10),
                end_old_line: None,
                end_new_line: Some(11),
                side: Some(AnchorSide::New),
                revision: Some("rev-0".into()),
                original_text: Some("b\nc".into()),
                extra: Default::default(),
            },
            session_id: None,
            status: NoteStatus::Sent,
            answer: None,
            reply: Some("Updated b and c.".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(status_badge_label(&relocated), "Answered");

        for row_list in [&unified, &split] {
            let layout = place_notes(std::slice::from_ref(&relocated), &diff, row_list);
            assert_eq!(layout.by_row.get(&4), Some(&vec![0]));
            assert_eq!(
                layout.relocated_hints.get(&0).map(String::as_str),
                Some("Moved from lines 10–11")
            );
        }
    }

    #[test]
    fn target_diff_label_only_appears_when_different_from_active() {
        let s1 = Session {
            id: "s1".into(),
            name: Some("Alpha".into()),
            status: None,
            cwd: None,
        };
        let sessions = vec![&s1];
        assert_eq!(
            note_target_diff_label(
                Some("s1"),
                &SelectedSession::Session("s1".into()),
                &sessions
            ),
            None
        );
        assert_eq!(
            note_target_diff_label(None, &SelectedSession::Session("s1".into()), &sessions),
            Some("Target: Copy prompt manually".into())
        );
        assert_eq!(
            note_target_diff_label(Some("s1"), &SelectedSession::Manual, &sessions),
            Some("Target: Alpha".into())
        );
        assert_eq!(
            note_target_diff_label(None, &SelectedSession::Manual, &sessions),
            None
        );
    }
}
