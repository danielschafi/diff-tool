//! A second view of the current review's saved notes. All mutations use the
//! same editor, delivery preview and server IDs as the inline view.
use super::*;

pub(super) const WIDTH: f32 = 344.;

#[derive(Default)]
pub(super) struct Pane {
    pub(super) open: bool,
    pub(super) selected: Option<String>,
    scroll: gpui::ScrollHandle,
    confirm_delete: Option<String>,
}

impl Review {
    pub(super) fn toggle_review_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.open = !self.pane.open;
        self.pane.confirm_delete = None;
        self.answer_id = None;
        if self.composer.is_none() {
            self.diff_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn jump_to_note(&mut self, id: &str, wide: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.iter().find(|n| n.id == id) else {
            return;
        };
        let Some(marker) = self
            .loaded
            .as_ref()
            .and_then(|l| resolve_in_diff(&note.anchor, &l.diff))
        else {
            return;
        };
        if self.single_file && self.composer_on_other_file(marker.file) {
            self.notes_notice = Some("Finish the current comment before switching files.".into());
            cx.notify();
            return;
        }
        let start = Position {
            file: marker.file,
            hunk: marker.hunk,
            line: marker.start_row,
            side: marker.side,
        };
        self.jump_to_line(start, cx);
        self.selection = Selection::single(start).extend(Position {
            line: marker.end_row,
            ..start
        });
        self.pane.selected = Some(id.to_owned());
        self.pane.confirm_delete = None;
        self.pane.open = wide;
        self.diff_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn pane_notes(&self, loaded: &Loaded) -> Vec<usize> {
        let hidden = loaded.hidden(&self.store);
        let mut indices: Vec<_> = self
            .notes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| (!notes_ui::is_hidden(n, hidden)).then_some(i))
            .collect();
        if self.pane.open {
            indices.sort_by_key(|&i| &self.notes[i].created_at);
        }
        indices
    }

    pub(super) fn compact_note(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        if let Some(i) = self
            .pane_notes(loaded)
            .iter()
            .position(|&i| self.notes[i].id == id)
        {
            self.pane.scroll.scroll_to_top_of_item(i);
            self.pane.selected = Some(id.to_owned());
            self.pane.confirm_delete = None;
            cx.notify();
        }
    }

    pub(super) fn review_panel(
        &self,
        indices: &[usize],
        layout: &NoteLayout,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let mut list = div()
            .id("review-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.pane.scroll)
            .p_2();
        if indices.is_empty() {
            list = list.child(div().p_3().text_sm().text_color(theme.muted_foreground)
                .child("Select a line and press C to ask a question or request a change. Saved drafts and agent responses appear here."));
        }
        let busy = self.note_action_busy.is_some()
            || self.copy_drafts_task.is_some()
            || self.switching
            || self.composer.is_some();
        for &i in indices {
            let n = &self.notes[i];
            let detached = layout.detached.contains(&i);
            let selected = self.pane.selected.as_ref() == Some(&n.id);
            let label = layout
                .current_locations
                .get(&i)
                .cloned()
                .unwrap_or_else(|| notes_ui::format_anchor_label(&n.anchor));
            let id = n.id.clone();
            let reply = match n.mode {
                NoteMode::Ask => n.answer.as_ref().or(n.reply.as_ref()),
                NoteMode::Change => n.reply.as_ref().or(n.answer.as_ref()),
            };
            let mut card = div()
                .mb_2()
                .w_full()
                .min_w_0()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .bg(theme.background)
                .rounded(theme.radius)
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} · {}",
                            notes_ui::mode_badge_label(n.mode),
                            notes_ui::status_badge_label(n)
                        )),
                );
            if detached {
                card = card
                    .child(div().text_xs().child(format!("Earlier code · {label}")))
                    .when_some(n.anchor.original_text.as_ref(), |c, t| {
                        c.child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .child(t.clone()),
                        )
                    })
                    .child(div().text_sm().child(n.body.clone()));
            } else {
                let debug = format!("review-jump-{id}");
                let accessible = format!(
                    "Show {label}. {}. {}",
                    n.body,
                    reply.map_or("", String::as_str)
                );
                card = card
                    .child(
                        div()
                            .id(format!("review-location-{id}"))
                            .cursor_pointer()
                            .debug_selector(move || debug.clone())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.jump_to_note(&id, wide, window, cx)
                            }))
                            .child(div().text_sm().child(n.body.clone())),
                    )
                    .child(
                        Button::new(format!("review-go-{}", n.id))
                            .small()
                            .ghost()
                            .accessibility_label(accessible)
                            .tooltip(label.clone())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .child(format!("Go to {label}")),
                            )
                            .on_click({
                                let id = n.id.clone();
                                cx.listener(move |v, _, w, cx| v.jump_to_note(&id, wide, w, cx))
                            }),
                    );
            }
            if let Some(reply) = reply {
                card = card.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Agent response"),
                        )
                        .child(div().text_sm().child(reply.clone())),
                );
            }
            if n.status == NoteStatus::Draft {
                let id = n.id.clone();
                let edit_id = id.clone();
                let copy_id = id.clone();
                let preview_id = id.clone();
                let confirming = self.pane.confirm_delete.as_ref() == Some(&id);
                let mut actions = div().flex().flex_wrap().gap_1();
                if confirming {
                    actions = actions.child(
                        Button::new(format!("review-keep-{id}"))
                            .small()
                            .label("Keep")
                            .debug_selector({
                                let id = id.clone();
                                move || format!("review-keep-{id}")
                            })
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.pane.confirm_delete = None;
                                cx.notify()
                            })),
                    );
                } else {
                    actions = actions
                        .child(
                            Button::new(format!("review-edit-{id}"))
                                .small()
                                .label("Edit")
                                .disabled(busy)
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("review-edit-{id}")
                                })
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    if let Some(note) =
                                        v.notes.iter().find(|n| n.id == edit_id).cloned()
                                    {
                                        v.open_composer_for_edit(note, w, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new(format!("review-copy-{id}"))
                                .small()
                                .label("Copy")
                                .disabled(busy || detached)
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("review-copy-{id}")
                                })
                                .on_click(
                                    cx.listener(move |v, _, _, cx| v.copy_one_draft(&copy_id, cx)),
                                ),
                        );
                    if n.session_id
                        .as_deref()
                        .is_some_and(|s| s.starts_with("pi:"))
                    {
                        actions = actions.child(
                            Button::new(format!("review-preview-{id}"))
                                .small()
                                .label("Preview send")
                                .disabled(busy || detached)
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("review-preview-{id}")
                                })
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.preview_one_draft(&preview_id, cx)
                                })),
                        );
                    }
                }
                card =
                    card.child(div().text_xs().text_color(theme.muted_foreground).child(
                        if detached {
                            "Check the original code before including this draft in Batch."
                                .to_owned()
                        } else {
                            n.session_id.as_ref().map_or_else(
                                || "Clipboard · Not sent".into(),
                                |s| format!("To {s} · Not sent"),
                            )
                        },
                    ))
                    .child(
                        actions.child(
                            Button::new(format!("review-delete-{id}"))
                                .small()
                                .ghost()
                                .danger()
                                .disabled(busy)
                                .label(if confirming { "Delete draft" } else { "Delete" })
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("review-delete-{id}")
                                })
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if confirming {
                                        v.pane.confirm_delete = None;
                                        v.delete_note(id.clone(), cx)
                                    } else {
                                        v.pane.confirm_delete = Some(id.clone());
                                        cx.notify()
                                    }
                                })),
                        ),
                    );
            }
            list = list.child(card);
        }
        div()
            .debug_selector(|| "review-pane".into())
            .flex()
            .flex_col()
            .min_h_0()
            .h_full()
            .when(wide, |p| {
                p.w(px(WIDTH))
                    .flex_none()
                    .border_l_1()
                    .border_color(theme.border)
            })
            .when(!wide, |p| {
                p.flex_1().min_w_0().track_focus(&self.diff_focus)
            })
            .bg(theme.muted.opacity(0.35))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .child(format!("Review ({})", indices.len()))
                    .child(
                        Button::new("review-close")
                            .small()
                            .ghost()
                            .label("Close")
                            .on_click(cx.listener(|v, _, w, cx| v.toggle_review_pane(w, cx))),
                    ),
            )
            .child(list)
            .into_any_element()
    }
}
