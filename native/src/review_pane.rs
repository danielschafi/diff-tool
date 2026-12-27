//! A second view of the current review's saved notes. All mutations use the
//! same editor, delivery preview and server IDs as the inline view.
use super::*;
use diff_tool_native::ui::{mark_press, pulse};
use gpui_kit::component::h_flex;

pub(super) fn width(preferred: Option<u16>, available: f32) -> f32 {
    f32::from(preferred.unwrap_or(344)).clamp(300., (available - 500.).clamp(300., 640.))
}

#[derive(Default)]
pub(super) struct Pane {
    pub(super) open: bool,
    pub(super) selected: Option<String>,
    pub(super) deleted: Option<Note>,
    pub(super) resizing: bool,
    scroll: gpui::ScrollHandle,
    expanded_history: std::collections::HashSet<String>,
}

impl Review {
    pub(super) fn is_unread(&self, n: &Note) -> bool {
        (n.answer.is_some() || n.reply.is_some())
            && self.store.read_replies.get(&n.id) != Some(&n.updated_at)
    }

    pub(super) fn read_reply(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(n) = self.notes.iter().find(|n| n.id == id && self.is_unread(n)) {
            self.store
                .read_replies
                .insert(id.to_owned(), n.updated_at.clone());
            self.save_store(cx);
            cx.notify();
        }
    }

    fn hide_reply(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        let Some(n) = self
            .notes
            .iter()
            .find(|n| n.id == id && notes_ui::is_resolved(n))
        else {
            return;
        };
        self.store
            .read_replies
            .insert(id.to_owned(), n.updated_at.clone());
        self.store
            .hidden_answers
            .entry(loaded.answer_scope())
            .or_default()
            .insert(id.to_owned());
        self.save_store(cx);
        self.sync_list_for_notes();
        cx.notify();
    }

    // Hiding is local and applies to a particular answer, never a newer reply.
    pub(super) fn reveal_changed_replies(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        let Some(hidden) = self.store.hidden_answers.get_mut(&loaded.answer_scope()) else {
            return;
        };
        let mut changed = false;
        for note in &self.notes {
            if self
                .store
                .read_replies
                .get(&note.id)
                .is_some_and(|stamp| *stamp != note.updated_at)
            {
                changed |= hidden.remove(&note.id);
            }
        }
        if changed {
            self.save_store(cx);
        }
    }

    pub(super) fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if self.switching || self.note_action_busy.is_some() {
            return;
        }
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let Some(note) = self.pane.deleted.take() else {
            return;
        };
        let request = CreateNoteRequest {
            review_id: note.review_id,
            session_id: note.session_id,
            mode: note.mode,
            body: note.body,
            anchor: note.anchor,
        };
        let generation = (self.generation, self.notes_generation);
        self.note_action_busy = Some((note.id, NoteActionKind::UndoingDelete));
        self.notes_notice = Some("Restoring draft…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.create_note(&request) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if generation != (view.generation, view.notes_generation) {
                    return;
                }
                view.note_action_busy = None;
                match result {
                    Ok(restored) => {
                        if !view.notes.iter().any(|n| n.id == restored.id) {
                            view.notes.push(restored);
                        }
                        view.notes_notice = Some("Draft restored · Not sent".into());
                        view.sync_list_for_notes();
                    }
                    Err(err) => {
                        view.notes_notice = None;
                        view.notes_error =
                            Some(format!("Check Review before retrying the restore. {err}"));
                        view.notes_error_from_load = false;
                        view.reload_notes_and_reconcile(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_review_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane.open = !self.pane.open;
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
        self.read_reply(id, cx);
        self.pane.selected = Some(id.to_owned());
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
            self.pane.expanded_history.insert(id.to_owned());
            self.read_reply(id, cx);
            self.pane.selected = Some(id.to_owned());
            cx.notify();
        }
    }

    pub(super) fn review_panel(
        &self,
        indices: &[usize],
        layout: &NoteLayout,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let wide = width > 0.;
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
            let sending = self.is_sending_note(&n.id);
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
            let (mode_tag, status_tag) = notes_ui::render_note_badges(n, cx);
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
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(mode_tag)
                        .child(status_tag),
                );
            if detached && reply.is_some() && !self.is_unread(n) {
                let expanded = self.pane.expanded_history.contains(&id);
                let history_id = id.clone();
                let press_id = format!("earlier-{id}");
                let press_for_click = press_id.clone();
                card = card.child(pulse(
                    &press_id,
                    Button::new(press_id.clone())
                        .small()
                        .ghost()
                        .tooltip(label.clone())
                        .debug_selector({
                            let id = id.clone();
                            move || format!("earlier-{id}")
                        })
                        .child(div().truncate().min_w_0().child(if expanded {
                            "Collapse earlier reply".to_owned()
                        } else {
                            format!("Earlier code · {label}")
                        }))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            mark_press(&press_for_click);
                            if !v.pane.expanded_history.remove(&history_id) {
                                v.pane.expanded_history.insert(history_id.clone());
                            }
                            cx.notify();
                        })),
                ));
                if !expanded {
                    list = list.child(card.child(div().text_sm().truncate().child(n.body.clone())));
                    continue;
                }
            }
            if detached {
                card = card
                    .child(div().text_xs().child(format!("Earlier code · {label}")))
                    .when_some(n.anchor.original_text.as_ref(), |c, t| {
                        c.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .px_2()
                                .py_1()
                                .rounded(theme.radius)
                                .bg(theme.muted.opacity(0.3))
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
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
                let go_press_id = format!("review-go-{}", n.id);
                let go_press_for_click = go_press_id.clone();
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
                    .child(pulse(
                        &go_press_id,
                        Button::new(go_press_id.clone())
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
                                cx.listener(move |v, _, w, cx| {
                                    mark_press(&go_press_for_click);
                                    v.jump_to_note(&id, wide, w, cx)
                                })
                            }),
                    ));
            }
            if let Some(reply) = reply {
                let id = n.id.clone();
                let read_id = id.clone();
                let hide_id = id.clone();
                let unread = self.is_unread(n);
                let read_press_id = format!("read-{read_id}");
                let read_press_for_click = read_press_id.clone();
                let hide_press_id = format!("hide-{hide_id}");
                let hide_press_for_click = hide_press_id.clone();
                let controls = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(if unread {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(if unread {
                                "● New reply"
                            } else {
                                "Agent response"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .when(unread, |bar| {
                                bar.child(pulse(
                                    &read_press_id,
                                    Button::new(read_press_id.clone())
                                        .small()
                                        .ghost()
                                        .label("Mark read")
                                        .debug_selector({
                                            let id = read_id.clone();
                                            move || format!("read-{id}")
                                        })
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            mark_press(&read_press_for_click);
                                            v.read_reply(&read_id, cx)
                                        })),
                                ))
                            })
                            .child(pulse(
                                &hide_press_id,
                                Button::new(hide_press_id.clone())
                                    .small()
                                    .ghost()
                                    .label("Hide")
                                    .debug_selector({
                                        let id = hide_id.clone();
                                        move || format!("hide-{id}")
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        mark_press(&hide_press_for_click);
                                        v.hide_reply(&hide_id, cx)
                                    })),
                            )),
                    );
                card = card.child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(controls)
                        .child(
                            div()
                                .id(format!("reply-{id}"))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("reply-{id}")
                                })
                                .w_full()
                                .min_w_0()
                                .child(notes_ui::render_agent_response(
                                    format!("review-response-{id}"),
                                    reply,
                                )),
                        ),
                );
            }
            if n.status == NoteStatus::Draft {
                let id = n.id.clone();
                let edit_id = id.clone();
                let copy_id = id.clone();
                let preview_id = id.clone();
                let send_id = id.clone();
                let edit_press_id = format!("review-edit-{id}");
                let edit_press_for_click = edit_press_id.clone();
                let copy_press_id = format!("review-copy-{id}");
                let copy_press_for_click = copy_press_id.clone();
                let preview_press_id = format!("review-preview-{id}");
                let preview_press_for_click = preview_press_id.clone();
                let send_press_id = format!("review-send-{id}");
                let send_press_for_click = send_press_id.clone();
                let delete_press_id = format!("review-delete-{id}");
                let delete_press_for_click = delete_press_id.clone();
                let has_session = note_has_session(n);
                let mut actions = div().flex().flex_wrap().gap_1();
                if has_session {
                    actions = actions.child(pulse(
                        &send_press_id,
                        Button::new(send_press_id.clone())
                            .small()
                            .outline()
                            .label(if sending { "Sending…" } else { "Send" })
                            .accessibility_label(format!("Send draft at {label}"))
                            .tooltip("Send this draft to its agent session")
                            .disabled(busy || detached)
                            .debug_selector({
                                let id = id.clone();
                                move || format!("review-send-{id}")
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                mark_press(&send_press_for_click);
                                v.send_one_draft(&send_id, cx);
                            })),
                    ));
                    actions = actions.child(pulse(
                        &preview_press_id,
                        Button::new(preview_press_id.clone())
                            .small()
                            .outline()
                            .label("Preview")
                            .accessibility_label(format!("Preview prompt for draft at {label}"))
                            .tooltip("Preview the prompt before sending")
                            .disabled(busy || detached)
                            .debug_selector({
                                let id = id.clone();
                                move || format!("review-preview-{id}")
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                mark_press(&preview_press_for_click);
                                v.preview_one_draft(&preview_id, cx)
                            })),
                    ));
                }
                actions = actions
                    .child(pulse(
                        &edit_press_id,
                        Button::new(edit_press_id.clone())
                            .small()
                            .outline()
                            .label("Edit")
                            .accessibility_label(format!("Edit draft at {label}"))
                            .disabled(busy)
                            .debug_selector({
                                let id = id.clone();
                                move || format!("review-edit-{id}")
                            })
                            .on_click(cx.listener(move |v, _, w, cx| {
                                mark_press(&edit_press_for_click);
                                if let Some(note) =
                                    v.notes.iter().find(|n| n.id == edit_id).cloned()
                                {
                                    v.open_composer_for_edit(note, w, cx);
                                }
                            })),
                    ))
                    .child(pulse(
                        &copy_press_id,
                        Button::new(copy_press_id.clone())
                            .small()
                            .outline()
                            .label("Copy")
                            .accessibility_label(format!("Copy draft at {label}"))
                            .disabled(busy || detached)
                            .debug_selector({
                                let id = id.clone();
                                move || format!("review-copy-{id}")
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                mark_press(&copy_press_for_click);
                                v.copy_one_draft(&copy_id, cx)
                            })),
                    ));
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
                        actions.child(pulse(
                            &delete_press_id,
                            Button::new(delete_press_id.clone())
                                .small()
                                .ghost()
                                .danger()
                                .disabled(busy)
                                .label("Delete")
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("review-delete-{id}")
                                })
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    mark_press(&delete_press_for_click);
                                    v.delete_note(id.clone(), cx)
                                })),
                        )),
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
                p.w(px(width))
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
                    .when(
                        !wide && self.notes.iter().any(|n| n.status == NoteStatus::Draft),
                        |bar| {
                            bar.child(pulse(
                                "pane-batch",
                                Button::new("pane-batch")
                                    .small()
                                    .outline()
                                    .label("Batch")
                                    .disabled(busy)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        mark_press("pane-batch");
                                        v.open_delivery(cx)
                                    })),
                            ))
                        },
                    )
                    .child(pulse(
                        "review-close",
                        Button::new("review-close")
                            .small()
                            .ghost()
                            .label("Close")
                            .on_click(cx.listener(|v, _, w, cx| {
                                mark_press("review-close");
                                v.toggle_review_pane(w, cx)
                            })),
                    )),
            )
            .when(
                self.loaded
                    .as_ref()
                    .and_then(|l| l.hidden(&self.store))
                    .is_some_and(|ids| !ids.is_empty()),
                |pane| {
                    pane.child(pulse(
                        "restore-hidden",
                        Button::new("restore-hidden")
                            .small()
                            .ghost()
                            .label("Restore hidden replies")
                            .debug_selector(|| "restore-hidden".into())
                            .on_click(cx.listener(|v, _, _, cx| {
                                mark_press("restore-hidden");
                                v.set_answers_hidden(false, cx)
                            })),
                    ))
                },
            )
            .child(list)
            .into_any_element()
    }
}
