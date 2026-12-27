use super::*;
use diff_tool_native::api::SendFailure;
use diff_tool_native::ui::{mark_press, pulse};
use diff_tool_native::wire::{
    DeliveryDestination, DeliveryPreviewResponse as Preview, SendBatchRequest, SendNoteRequest,
};
use gpui_kit::component::Selectable as _;

#[derive(Default)]
pub(super) struct Tray {
    drafts: Vec<Note>,
    ids: Vec<String>,
    pub(super) preview: Option<Preview>,
    busy: bool,
    pub(super) message: String,
    pub(super) finished: bool,
}

fn can_send(p: &Preview) -> bool {
    p.can_send
        && matches!(
            p.destination,
            DeliveryDestination::Pi | DeliveryDestination::Herdr
        )
        && p.session_id
            .as_deref()
            .is_some_and(|id| match p.destination {
                DeliveryDestination::Pi => id.starts_with("pi:"),
                DeliveryDestination::Herdr => !id.is_empty() && !id.starts_with("pi:"),
                DeliveryDestination::Copy => false,
            })
        && p.notes.iter().all(|n| {
            n.status == NoteStatus::Draft
                && n.session_id == p.session_id
                && p.versions.contains_key(&n.id)
        })
}

fn preview(connection: &Connection, ids: &[String]) -> Result<Preview, String> {
    let p = connection.preview_delivery(ids)?;
    if p.notes.len() != ids.len() || !ids.iter().all(|id| p.notes.iter().any(|n| n.id == *id)) {
        return Err("Preview did not match the selected drafts".into());
    }
    Ok(p)
}

enum Outcome {
    Preview(Result<Preview, String>, bool),
    Sent {
        saved: Vec<Note>,
        error: Option<String>,
    },
    SendFailed {
        saved: Vec<Note>,
        message: String,
    },
    StatusUnknown {
        message: String,
    },
}

fn deliver(connection: &Connection, ids: &[String], p: &Preview, review: &str) -> Outcome {
    let result = if let [id] = ids {
        connection
            .try_send_note(id, &SendNoteRequest::from_preview(p, id))
            .map(|r| (vec![r.note], r.error))
    } else {
        connection
            .try_send_batch(&SendBatchRequest::from_preview(ids.to_vec(), p))
            .map(|r| (r.notes, r.error))
    };
    match result {
        Ok((notes, error)) => Outcome::Sent {
            saved: notes,
            error,
        },
        Err(error) => {
            let reason = match error {
                SendFailure::Stale(_) => return Outcome::Preview(preview(connection, ids), true),
                SendFailure::Denied => "Send denied (HTTP 403)".into(),
                SendFailure::Unconfirmed(e) => format!("Send not confirmed ({e})"),
            };
            // A denial does not tell us the current saved status. Read it once,
            // just as for a dropped response, without retrying the send.
            match connection.notes(review) {
                Ok(saved) => Outcome::SendFailed {
                    saved,
                    message: reason,
                },
                Err(fetch_err) => Outcome::StatusUnknown {
                    message: format!(
                        "{reason}. Saved status could not be loaded ({fetch_err}). Recheck saved status without resending."
                    ),
                },
            }
        }
    }
}

fn reconcile(notes: &mut [Note], ids: &[String], saved: &[Note]) -> String {
    ids.iter()
        .map(|id| {
            let Some(n) = saved.iter().find(|n| n.id == *id) else {
                return format!("{id}: unknown");
            };
            if let Some(slot) = notes.iter_mut().find(|old| old.id == *id) {
                slot.clone_from(n);
            }
            format!("{id}: {}", notes_ui::status_badge_label(n))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn copy_prompt(p: &Preview, cx: &mut App) -> String {
    cx.write_to_clipboard(ClipboardItem::new_string(p.payload.clone()));
    if cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .as_ref()
        != Some(&p.payload)
    {
        return "Could not verify clipboard. Check before pasting.".into();
    }
    match p.notes.len() {
        1 => "Copied 1 draft to the clipboard.".into(),
        count => format!("Copied {count} drafts to the clipboard."),
    }
}

fn send_status_label(note: &Note) -> &'static str {
    match note.status {
        NoteStatus::Draft => "Not sent",
        NoteStatus::Queued => "Queued for delivery",
        NoteStatus::Sent => "Sent",
        NoteStatus::Answered => "Answered",
        NoteStatus::Error => "Send failed",
    }
}

impl Review {
    pub(super) fn copy_one_draft(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.delivery.is_some()
            || self.switching
            || self.copy_drafts_task.is_some()
            || self.note_action_busy.is_some()
        {
            return;
        }
        if self
            .notes
            .iter()
            .any(|n| n.id == id && n.status == NoteStatus::Draft)
        {
            self.copy_selected_drafts(vec![id.to_owned()], false, cx);
        }
    }

    pub(super) fn preview_one_draft(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.delivery.is_some() || self.switching || self.note_action_busy.is_some() {
            return;
        }
        let Some(note) = self
            .notes
            .iter()
            .find(|n| n.id == id && n.status == NoteStatus::Draft)
            .cloned()
        else {
            return;
        };
        self.pause_polling();
        self.delivery = Some(Tray {
            ids: vec![note.id.clone()],
            drafts: vec![note],
            ..Tray::default()
        });
        self.request_delivery(false, cx);
    }

    fn resume_send_polling(&mut self, cx: &mut Context<Self>) {
        if self.delivery.is_none() {
            self.sync_poll_scope(true, cx);
        }
    }

    fn set_send_error(&mut self, message: Option<String>) {
        self.notes_error = message;
        self.notes_error_from_load = false;
    }

    fn show_direct_send_status_tray(&mut self, note_id: &str, message: String) {
        self.notes_notice = None;
        self.set_send_error(None);
        self.delivery = Some(Tray {
            ids: vec![note_id.to_owned()],
            message,
            finished: true,
            ..Tray::default()
        });
    }

    fn apply_direct_send_outcome(
        &mut self,
        note_id: &str,
        outcome: Result<Outcome, String>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(Outcome::Sent { saved, error }) => {
                if saved.iter().any(|n| n.id == note_id) {
                    reconcile(&mut self.notes, &[note_id.to_owned()], &saved);
                    let note = self.notes.iter().find(|n| n.id == note_id);
                    let status = note.map(send_status_label).unwrap_or("Status unknown");
                    let message = error.unwrap_or_default();
                    let message = message.trim();
                    let combined = if message.is_empty() {
                        status.to_string()
                    } else {
                        format!("{message} · {status}")
                    };
                    let focus_diff = note.is_some_and(|n| n.status != NoteStatus::Draft);
                    if message.is_empty() && !matches!(status, "Not sent" | "Send failed") {
                        self.notes_notice = Some(combined);
                        self.set_send_error(None);
                    } else {
                        self.set_send_error(Some(combined));
                        self.notes_notice = None;
                    }
                    self.pending_focus_diff = focus_diff;
                    self.resume_send_polling(cx);
                    self.sync_list_for_notes();
                } else {
                    self.show_direct_send_status_tray(
                        note_id,
                        "Send finished, but the saved status was not returned.".into(),
                    );
                }
            }
            Ok(Outcome::SendFailed { saved, message }) => {
                if saved.iter().any(|n| n.id == note_id) {
                    reconcile(&mut self.notes, &[note_id.to_owned()], &saved);
                    let note = self.notes.iter().find(|n| n.id == note_id);
                    let status = note.map(send_status_label).unwrap_or("Status unknown");
                    let combined = format!("{message} · {status}");
                    let focus_diff = note.is_some_and(|n| n.status != NoteStatus::Draft);
                    if matches!(status, "Not sent" | "Send failed") {
                        self.set_send_error(Some(combined));
                        self.notes_notice = None;
                    } else {
                        self.notes_notice = Some(combined);
                        self.set_send_error(None);
                    }
                    self.pending_focus_diff = focus_diff;
                    self.resume_send_polling(cx);
                    self.sync_list_for_notes();
                } else {
                    self.show_direct_send_status_tray(note_id, message);
                }
            }
            Ok(Outcome::StatusUnknown { message }) => {
                self.show_direct_send_status_tray(note_id, message);
            }
            Ok(Outcome::Preview(Ok(fresh), _)) => {
                let updated = fresh.notes.iter().find(|n| n.id == note_id).cloned();
                for fresh_note in &fresh.notes {
                    if let Some(slot) = self.notes.iter_mut().find(|n| n.id == fresh_note.id) {
                        slot.clone_from(fresh_note);
                    }
                }
                if can_send(&fresh) {
                    self.notes_notice =
                        Some("Draft changed. Check it and press Send again.".into());
                    self.set_send_error(None);
                } else if let Some(error) = fresh.error.as_deref() {
                    self.set_send_error(Some(format!("Draft changed · {error}")));
                    self.notes_notice = None;
                } else {
                    let status = updated
                        .as_ref()
                        .map(send_status_label)
                        .unwrap_or("Status unknown");
                    self.notes_notice = Some(format!("Draft changed · {status}"));
                    self.set_send_error(None);
                }
                self.pending_focus_diff = updated.is_some_and(|n| n.status != NoteStatus::Draft);
                self.resume_send_polling(cx);
                self.sync_list_for_notes();
            }
            Ok(Outcome::Preview(Err(error), _)) => {
                self.set_send_error(Some(format!("Not sent: preview refresh failed ({error})")));
                self.notes_notice = None;
                self.resume_send_polling(cx);
            }
            Err(error) => {
                self.set_send_error(Some(format!("Could not send draft: {error}")));
                self.notes_notice = None;
                self.resume_send_polling(cx);
            }
        }
    }

    /// Send one draft straight to its session without opening the Batch view.
    /// Returns false when another action blocks or the draft cannot be sent.
    pub(super) fn send_one_draft(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if self.delivery.is_some()
            || self.switching
            || self.copy_drafts_task.is_some()
            || self.note_action_busy.is_some()
        {
            return false;
        }
        let Some(connection) = self.connection.clone() else {
            return false;
        };
        let Some(loaded) = self.loaded.as_ref() else {
            return false;
        };
        let Some(note) = self
            .notes
            .iter()
            .find(|n| n.id == id && n.status == NoteStatus::Draft)
            .cloned()
        else {
            return false;
        };
        if !note_has_session(&note) || resolve_in_diff(&note.anchor, &loaded.diff).is_none() {
            return false;
        }
        let review = loaded.diff.id.clone();
        let generation = self.generation;
        let notes_generation = self.notes_generation;
        let note_id = note.id;
        self.pause_polling();
        self.note_action_busy = Some((note_id.clone(), NoteActionKind::Sending));
        self.notes_notice = Some("Sending…".into());
        self.notes_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let send_id = note_id.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let ids = std::slice::from_ref(&send_id);
                    let p = preview(&connection, ids)?;
                    if !can_send(&p) {
                        return Err(p
                            .error
                            .unwrap_or_else(|| "This draft cannot be sent.".into()));
                    }
                    Ok(deliver(&connection, ids, &p, &review))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation || view.notes_generation != notes_generation {
                    if matches!(
                        &view.note_action_busy,
                        Some((busy_id, NoteActionKind::Sending)) if busy_id == &note_id
                    ) {
                        view.note_action_busy = None;
                        if view.notes_notice.as_deref() == Some("Sending…") {
                            view.notes_notice = None;
                        }
                    }
                    if view.generation == generation {
                        view.sync_poll_scope(false, cx);
                    }
                    cx.notify();
                    return;
                }
                if matches!(
                    &view.note_action_busy,
                    Some((busy_id, NoteActionKind::Sending)) if busy_id == &note_id
                ) {
                    view.note_action_busy = None;
                }
                view.apply_direct_send_outcome(&note_id, outcome, cx);
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub(super) fn copy_drafts(&mut self, cx: &mut Context<Self>) {
        if self.copy_drafts_task.is_some() || self.switching || self.note_action_busy.is_some() {
            return;
        }
        let batch = self.delivery.is_some();
        let ids = if let Some(tray) = &mut self.delivery {
            if tray.busy || tray.finished || tray.ids.is_empty() {
                return;
            }
            tray.busy = true;
            tray.message = "Copying…".into();
            tray.ids.clone()
        } else {
            self.notes
                .iter()
                .filter(|n| {
                    n.status == NoteStatus::Draft
                        && self
                            .loaded
                            .as_ref()
                            .is_some_and(|l| resolve_in_diff(&n.anchor, &l.diff).is_some())
                })
                .map(|n| n.id.clone())
                .collect()
        };
        if ids.is_empty() {
            self.notes_notice = Some("No matched drafts. Open Batch to check earlier code.".into());
            cx.notify();
            return;
        }
        self.copy_selected_drafts(ids, batch, cx);
    }

    fn copy_selected_drafts(&mut self, ids: Vec<String>, batch: bool, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            if let Some(tray) = &mut self.delivery {
                tray.busy = false;
            }
            return;
        };
        let generation = self.generation;
        self.copy_drafts_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { preview(&connection, &ids) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copy_drafts_task = None;
                if let Some(tray) = &mut view.delivery
                    && batch
                {
                    tray.busy = false;
                }
                cx.notify();
                if view.generation != generation {
                    return;
                }
                let message = match result {
                    Ok(p) if p.notes.iter().all(|n| n.status == NoteStatus::Draft) => {
                        copy_prompt(&p, cx)
                    }
                    Ok(_) => "Draft status changed. Check the batch before copying.".into(),
                    Err(error) => format!("Could not copy drafts: {error}"),
                };
                if let Some(tray) = &mut view.delivery
                    && batch
                {
                    tray.message = message;
                } else {
                    view.notes_notice = Some(message);
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn open_delivery(&mut self, cx: &mut Context<Self>) {
        if self.note_action_busy.is_some() {
            return;
        }
        let drafts: Vec<_> = self
            .notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft)
            .cloned()
            .collect();
        self.pause_polling();
        self.delivery = Some(Tray {
            ids: drafts
                .iter()
                .filter(|n| {
                    self.loaded
                        .as_ref()
                        .is_some_and(|l| resolve_in_diff(&n.anchor, &l.diff).is_some())
                })
                .map(|n| n.id.clone())
                .collect(),
            drafts,
            ..Tray::default()
        });
        cx.notify();
    }

    pub(super) fn request_delivery(&mut self, send: bool, cx: &mut Context<Self>) {
        let (Some(tray), Some(connection), Some(loaded)) =
            (&mut self.delivery, self.connection.clone(), &self.loaded)
        else {
            return;
        };
        if tray.busy
            || tray.finished
            || tray.ids.is_empty()
            || (send && !tray.preview.as_ref().is_some_and(can_send))
        {
            return;
        }
        let snapshot = tray.preview.take();
        let review = loaded.diff.id.clone();
        let ids = tray.ids.clone();
        tray.busy = true;
        tray.message = if send {
            "Sending…"
        } else {
            "Loading preview…"
        }
        .into();
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    match snapshot {
                        Some(p) if send => deliver(&connection, &ids, &p, &review),
                        _ => Outcome::Preview(preview(&connection, &ids), false),
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                let Some(tray) = &mut view.delivery else {
                    return;
                };
                tray.busy = false;
                match outcome {
                    Outcome::Preview(Ok(p), stale) => {
                        tray.message = if stale {
                            "Draft changed. Check the updated preview before sending.".into()
                        } else {
                            String::new()
                        };
                        tray.preview = Some(p);
                    }
                    Outcome::Preview(Err(e), _) => {
                        tray.message = format!("Preview unavailable: {e}")
                    }
                    Outcome::Sent { saved, error } => {
                        let statuses = reconcile(&mut view.notes, &tray.ids, &saved);
                        let error = error.unwrap_or_default();
                        let error = error.trim();
                        tray.message = if error.is_empty() {
                            statuses
                        } else {
                            format!("{error}\n{statuses}")
                        };
                        tray.finished = true;
                        view.notes_notice = None;
                        view.notes_error = None;
                        view.sync_list_for_notes();
                    }
                    Outcome::SendFailed { saved, message } => {
                        let statuses = reconcile(&mut view.notes, &tray.ids, &saved);
                        tray.message = format!("{message}\n{statuses}");
                        tray.finished = true;
                        view.notes_notice = None;
                        view.notes_error = None;
                        view.sync_list_for_notes();
                    }
                    Outcome::StatusUnknown { message } => {
                        let statuses = reconcile(&mut view.notes, &tray.ids, &[]);
                        tray.message = format!("{message}\n{statuses}");
                        tray.finished = true;
                        view.notes_notice = None;
                        view.notes_error = None;
                        view.sync_list_for_notes();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read saved note statuses for the selected IDs without dispatching
    /// again. Used after an uncertain send (including when the status read that
    /// followed the send also failed) so the user can confirm what landed.
    fn request_recheck(&mut self, cx: &mut Context<Self>) {
        let (Some(tray), Some(connection), Some(loaded)) =
            (&mut self.delivery, self.connection.clone(), &self.loaded)
        else {
            return;
        };
        if tray.busy || !tray.finished || tray.ids.is_empty() {
            return;
        }
        let review = loaded.diff.id.clone();
        tray.busy = true;
        tray.message = "Checking saved status…".into();
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { connection.notes(&review) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                let Some(tray) = &mut view.delivery else {
                    return;
                };
                tray.busy = false;
                match outcome {
                    Ok(saved) => {
                        let statuses = reconcile(&mut view.notes, &tray.ids, &saved);
                        tray.message = format!("Saved status:\n{statuses}");
                        view.sync_list_for_notes();
                    }
                    Err(e) => {
                        tray.message = format!(
                            "Could not load saved status ({e}). No notes were re-sent. Recheck again when the service is back."
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Tray {
    pub(super) fn render(&self, diff: &DiffResponse, cx: &mut Context<Review>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut content = div()
            .id("delivery-content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_sm();
        if !self.message.is_empty() {
            let color = if self.message.starts_with("Copied ") {
                theme.success
            } else {
                theme.warning
            };
            content = content.child(div().text_color(color).child(self.message.clone()));
        }
        let mut actions = div().flex().gap_2().flex_none();
        let title = if let Some(p) = &self.preview {
            let direct = can_send(p);
            let target = p.session_id.as_deref().unwrap_or("Manual copy");
            content = content.child(format!("Recipient: {target}"));
            if p.notes
                .iter()
                .any(|n| n.session_id != p.notes[0].session_id)
            {
                content = content.child("These drafts have different recipients. Copy them together or select one recipient to send.");
            } else if let Some(error) = &p.error
                && (p.session_id.is_some() || p.notes.iter().any(|n| n.status != NoteStatus::Draft))
            {
                content = content.child(div().text_color(theme.warning).child(error.clone()));
            }
            content = content.child(div().mt_3().child(p.payload.clone()));
            actions = actions
                .child(pulse(
                    "delivery-back",
                    Button::new("delivery-back")
                        .small()
                        .ghost()
                        .label("← Back")
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-back");
                            if let Some(tray) = &mut view.delivery {
                                tray.preview = None;
                                tray.message.clear();
                                cx.notify();
                            }
                        })),
                ))
                .child(pulse(
                    "delivery-copy",
                    Button::new("delivery-copy")
                        .small()
                        .outline()
                        .debug_selector(|| "delivery-copy".into())
                        .label("Copy")
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-copy");
                            let Some(tray) = &mut view.delivery else {
                                return;
                            };
                            let Some(p) = &tray.preview else {
                                return;
                            };
                            tray.message = copy_prompt(p, cx);
                            cx.notify();
                        })),
                ));
            if direct {
                actions = actions.child(pulse(
                    "delivery-send",
                    Button::new("delivery-send")
                        .small()
                        .debug_selector(|| "delivery-send".into())
                        .primary()
                        .disabled(self.busy)
                        .label(format!("Send ({})", self.ids.len()))
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-send");
                            view.request_delivery(true, cx)
                        })),
                ));
                "Delivery preview"
            } else {
                "Copy to your agent"
            }
        } else if self.finished {
            actions = actions.child(pulse(
                "delivery-recheck",
                Button::new("delivery-recheck")
                    .small()
                    .outline()
                    .debug_selector(|| "delivery-recheck".into())
                    .label("Recheck saved status")
                    .disabled(self.busy || self.ids.is_empty())
                    .on_click(cx.listener(|view, _, _, cx| {
                        mark_press("delivery-recheck");
                        view.request_recheck(cx)
                    })),
            ));
            "Delivery status"
        } else {
            for (index, note) in self.drafts.iter().enumerate() {
                let id = note.id.clone();
                let selected = self.ids.contains(&id);
                let detached = resolve_in_diff(&note.anchor, diff).is_none();
                let location = note
                    .anchor
                    .new_line
                    .or(note.anchor.old_line)
                    .map(|line| format!("{}:{line}", note.anchor.path))
                    .unwrap_or_else(|| note.anchor.path.clone());
                let include_press_id = format!("include-{index}");
                let include_press_for_click = include_press_id.clone();
                content = content.child(
                    div()
                        .flex()
                        .gap_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(pulse(
                            &include_press_id,
                            Button::new(("include", index))
                                .debug_selector(move || format!("include-{index}"))
                                .small()
                                .outline()
                                .selected(selected)
                                .label(if selected { "✓ Included" } else { "Include" })
                                .disabled(self.busy)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    mark_press(&include_press_for_click);
                                    let Some(tray) = &mut view.delivery else {
                                        return;
                                    };
                                    if tray.busy || tray.preview.is_some() {
                                        return;
                                    }
                                    tray.message.clear();
                                    if tray.ids.contains(&id) {
                                        tray.ids.retain(|item| item != &id);
                                    } else {
                                        tray.ids.push(id.clone());
                                    }
                                    cx.notify();
                                })),
                        ))
                        .child(div().flex_1().min_w_0().child(format!(
                            "{location} · {}{}\n{}",
                            note.session_id.as_deref().unwrap_or("Clipboard"),
                            if detached {
                                " · Warning: location no longer matches"
                            } else {
                                ""
                            },
                            note.body
                        ))),
                );
            }
            actions = actions
                .child(pulse(
                    "delivery-copy-selected",
                    Button::new("delivery-copy-selected")
                        .small()
                        .debug_selector(|| "delivery-copy-selected".into())
                        .primary()
                        .label(format!("Copy selected ({})", self.ids.len()))
                        .disabled(self.busy || self.ids.is_empty())
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-copy-selected");
                            view.copy_drafts(cx)
                        })),
                ))
                .child(pulse(
                    "delivery-preview",
                    Button::new("delivery-preview")
                        .small()
                        .outline()
                        .debug_selector(|| "delivery-preview".into())
                        .label(
                            if self.drafts.iter().any(|n| {
                                self.ids.contains(&n.id)
                                    && n.session_id.as_deref().is_some_and(|id| !id.is_empty())
                            }) {
                                "Preview before sending"
                            } else {
                                "Preview"
                            },
                        )
                        .disabled(self.busy || self.ids.is_empty())
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-preview");
                            view.request_delivery(false, cx)
                        })),
                ));
            "Batch"
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_6()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_lg().child(title))
            .child(content)
            .child(
                actions.child(pulse(
                    "delivery-close",
                    Button::new("delivery-close")
                        .small()
                        .ghost()
                        .debug_selector(|| "delivery-close".into())
                        .label("Close")
                        .disabled(self.busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            mark_press("delivery-close");
                            if view.delivery.as_ref().is_some_and(|t| t.busy) {
                                return;
                            }
                            view.delivery = None;
                            view.pending_focus_diff = true;
                            view.sync_poll_scope(false, cx);
                            cx.notify();
                        })),
                )),
            )
    }
}
