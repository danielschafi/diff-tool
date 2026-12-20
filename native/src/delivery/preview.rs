use super::*;
use diff_tool_native::wire::{
    DeliveryDestination, DeliveryPreviewResponse as Preview, SendBatchRequest, SendNoteRequest,
};

#[derive(Default)]
pub(super) struct Tray {
    drafts: Vec<Note>,
    ids: Vec<String>,
    preview: Option<Preview>,
    busy: bool,
    message: String,
    finished: bool,
}

fn can_send(p: &Preview) -> bool {
    // Herdr remains copy-only until the supervised terminal trial (#41).
    p.can_send
        && p.destination == DeliveryDestination::Pi
        && p.session_id
            .as_deref()
            .is_some_and(|id| id.starts_with("pi:"))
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
    Sent(Vec<Note>, String),
}

fn deliver(connection: &Connection, ids: &[String], p: &Preview, review: &str) -> Outcome {
    let result = if let [id] = ids {
        connection
            .send_note_with_preview(id, &SendNoteRequest::from_preview(p, id))
            .map(|r| (vec![r.note], r.error))
    } else {
        connection
            .send_batch_with_preview(&SendBatchRequest::from_preview(ids.to_vec(), p))
            .map(|r| (r.notes, r.error))
    };
    match result {
        Ok((notes, error)) => Outcome::Sent(notes, error.unwrap_or_default()),
        Err(e) if e.starts_with("Preview is stale") || e.starts_with("Stale preview:") => {
            Outcome::Preview(preview(connection, ids), true)
        }
        Err(e) => {
            let saved = connection.notes(review).unwrap_or_default();
            Outcome::Sent(
                saved,
                format!(
                    "Send not confirmed ({e}). Check saved status before resending. No retry was made."
                ),
            )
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

impl Review {
    pub(super) fn open_delivery(&mut self, cx: &mut Context<Self>) {
        let drafts: Vec<_> = self
            .notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft)
            .cloned()
            .collect();
        self.pause_polling();
        self.delivery = Some(Tray {
            ids: drafts.iter().map(|n| n.id.clone()).collect(),
            drafts,
            ..Tray::default()
        });
        cx.notify();
    }

    fn request_delivery(&mut self, send: bool, cx: &mut Context<Self>) {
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
                    Outcome::Sent(saved, message) => {
                        let statuses = reconcile(&mut view.notes, &tray.ids, &saved);
                        tray.message = format!("{message}\n{statuses}");
                        tray.finished = true;
                        view.sync_list_for_notes();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Tray {
    pub(super) fn render(&self, cx: &mut Context<Review>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut content = div()
            .id("delivery-content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_sm();
        if !self.message.is_empty() {
            content = content.child(div().text_color(theme.warning).child(self.message.clone()));
        }
        let mut actions = div().flex().gap_2().flex_none();
        let title = if let Some(p) = &self.preview {
            let direct = can_send(p);
            let target = p.session_id.as_deref().unwrap_or("Manual copy");
            content = content.child(format!("Recipient: {target}\n{}", self.ids.join(", ")));
            if let Some(error) = &p.error {
                content = content.child(div().text_color(theme.warning).child(error.clone()));
            }
            content = content.child(div().mt_3().child(p.payload.clone()));
            actions = actions
                .child(
                    Button::new("delivery-back")
                        .label("Back")
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(tray) = &mut view.delivery {
                                tray.preview = None;
                                tray.message.clear();
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("delivery-copy")
                        .debug_selector(|| "delivery-copy".into())
                        .label("Copy")
                        .on_click(cx.listener(|view, _, _, cx| {
                            let Some(tray) = &mut view.delivery else {
                                return;
                            };
                            let Some(p) = &tray.preview else {
                                return;
                            };
                            cx.write_to_clipboard(ClipboardItem::new_string(p.payload.clone()));
                            tray.message = if cx
                                .read_from_clipboard()
                                .and_then(|item| item.text())
                                .as_ref()
                                == Some(&p.payload)
                            {
                                "Copied. Drafts unchanged."
                            } else {
                                "Could not verify clipboard. Check before pasting."
                            }
                            .into();
                            cx.notify();
                        })),
                );
            if direct {
                actions = actions.child(crate::menus::pulse(
                    "delivery-send",
                    Button::new("delivery-send")
                        .debug_selector(|| "delivery-send".into())
                        .primary()
                        .label(format!("Send ({})", self.ids.len()))
                        .on_click(cx.listener(|view, _, _, cx| {
                            crate::menus::mark_press("delivery-send");
                            view.request_delivery(true, cx)
                        })),
                ));
                "Delivery preview"
            } else {
                "Copy to your agent"
            }
        } else if self.finished {
            "Delivery status"
        } else {
            for (index, note) in self.drafts.iter().enumerate() {
                let id = note.id.clone();
                let selected = self.ids.contains(&id);
                content = content.child(
                    div()
                        .flex()
                        .gap_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            Button::new(("include", index))
                                .debug_selector(move || format!("include-{index}"))
                                .small()
                                .label(if selected { "✓ Included" } else { "Include" })
                                .disabled(self.busy)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let Some(tray) = &mut view.delivery else {
                                        return;
                                    };
                                    if tray.busy || tray.preview.is_some() {
                                        return;
                                    }
                                    if tray.ids.contains(&id) {
                                        tray.ids.retain(|item| item != &id);
                                    } else {
                                        tray.ids.push(id.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1().min_w_0().child(format!(
                            "{} · {} · {}\n{}",
                            note.anchor.path,
                            note.id,
                            note.session_id.as_deref().unwrap_or("Manual copy"),
                            note.body
                        ))),
                );
            }
            actions = actions.child(crate::menus::pulse(
                "delivery-preview",
                Button::new("delivery-preview")
                    .debug_selector(|| "delivery-preview".into())
                    .primary()
                    .label(format!("Preview ({})", self.ids.len()))
                    .disabled(self.busy || self.ids.is_empty())
                    .on_click(cx.listener(|view, _, _, cx| {
                        crate::menus::mark_press("delivery-preview");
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
                actions.child(
                    Button::new("delivery-close")
                        .debug_selector(|| "delivery-close".into())
                        .label("Close")
                        .disabled(self.busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if view.delivery.as_ref().is_some_and(|t| t.busy) {
                                return;
                            }
                            view.delivery = None;
                            view.pending_focus_diff = true;
                            view.sync_poll_scope(false, cx);
                            cx.notify();
                        })),
                ),
            )
    }
}
