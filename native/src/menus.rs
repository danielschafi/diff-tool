use super::*;
pub(super) use diff_tool_native::ui::{mark_press, pulse};
use gpui_kit::component::{Selectable as _, Theme, ThemeMode};

pub(super) fn set_theme(mode: ThemeMode, window: &mut Window, cx: &mut App) {
    Theme::change(mode, Some(window), cx);
    if mode.is_dark() {
        Theme::update(cx, |theme| {
            let colors = &mut theme.colors;
            colors.background = gpui::rgb(0x22262e).into();
            colors.foreground = gpui::rgb(0xe1e6ee).into();
            colors.muted = gpui::rgb(0x323844).into();
            colors.muted_foreground = gpui::rgb(0xaeb8c7).into();
            colors.popover = gpui::rgb(0x2a303a).into();
            colors.secondary = gpui::rgb(0x363e4b).into();
            colors.accent = gpui::rgb(0x414c5e).into();
            colors.border = gpui::rgb(0x414957).into();
            colors.input = colors.border;
        });
    }
}

pub(super) fn glyph(path: &'static str) -> gpui::Svg {
    gpui::svg().path(path).size(px(15.)).flex_none()
}

pub(super) fn toolbar_button(
    id: &'static str,
    icon: &'static str,
    label: &str,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .h(px(28.))
        .accessibility_label(label.to_owned())
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_sm()
                .child(glyph(icon).text_color(cx.theme().muted_foreground))
                .child(label.to_owned())
                .child(
                    glyph("icons/chevron-down.svg")
                        .size(px(12.))
                        .text_color(cx.theme().muted_foreground),
                ),
        )
}

pub(super) fn palette_button(cx: &App) -> Button {
    Button::new("command-palette")
        .ghost()
        .small()
        .h(px(28.))
        .debug_selector(|| "command-palette".into())
        .accessibility_label("Open command palette")
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_sm()
                .child(glyph("icons/command.svg").text_color(cx.theme().muted_foreground))
                .child("Commands"),
        )
}

pub(super) fn view(entity: &Entity<Review>, cx: &App) -> gpui::AnyElement {
    let review = entity.read(cx);
    let mut content = panel("view-picker-content").child(heading("Diff layout", cx));
    for (id, label, active) in [
        ("view-unified", "Unified", !review.split),
        ("view-split", "Split", review.split),
        ("view-wrap", "Wrap long lines", review.store.wrap),
        (
            "view-context",
            "Show 20 context lines",
            review
                .connection
                .as_ref()
                .is_some_and(|conn| conn.expanded_context),
        ),
        ("view-continuous", "Continuous", !review.single_file),
        ("view-single", "Single file", review.single_file),
        ("theme-toggle", "Dark mode", cx.theme().mode.is_dark()),
        ("disconnect", "Change review link", false),
    ] {
        if id == "view-continuous" || id == "theme-toggle" {
            content = content.child(
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(heading(
                        if id == "theme-toggle" {
                            "Appearance"
                        } else {
                            "Files"
                        },
                        cx,
                    )),
            );
        }
        let entity = entity.clone();
        content = content.child(pulse(
            id,
            choice(id.into(), label.into(), active).on_click(move |_, window, cx| {
                mark_press(id);
                entity.update(cx, |view, cx| {
                    match id {
                        "view-unified" | "view-split" if !active => view.toggle_layout(cx),
                        "view-continuous" | "view-single" if !active => view.toggle_file_mode(cx),
                        "view-context" => view.toggle_context(cx),
                        "view-wrap" => {
                            view.store.wrap = !view.store.wrap;
                            view.scroll_x = 0.;
                            if let Some(loaded) = &view.loaded {
                                loaded.list.remeasure();
                            }
                            view.save_store(cx);
                        }
                        "theme-toggle" => set_theme(
                            if active {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            },
                            window,
                            cx,
                        ),
                        "disconnect" => view.disconnect(window, cx),
                        _ => {}
                    }
                    cx.notify();
                })
            }),
        ));
    }
    content.into_any_element()
}

pub(super) fn panel(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .w(px(388.))
        .max_h(px(340.))
        .overflow_y_scroll()
        .overflow_x_hidden()
        .text_sm()
}

pub(super) fn heading(text: &'static str, cx: &App) -> gpui::Div {
    div()
        .mb_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

pub(super) fn choice(id: String, label: String, active: bool) -> Button {
    Button::new(id.clone())
        .debug_selector(move || id.clone())
        .ghost()
        .small()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .justify_start()
        .accessibility_label(label.clone())
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_none()
                        .w(px(16.))
                        .child(if active { "✓" } else { "" }),
                )
                .child(div().flex_1().min_w_0().truncate().child(label)),
        )
}

pub(super) fn sessions(
    review: &Review,
    loaded: &Loaded,
    entity: &Entity<Review>,
    cx: &App,
) -> Option<gpui::AnyElement> {
    let sessions = review.connection.as_ref()?.sessions(&loaded.bootstrap);
    let drafts = review
        .notes
        .iter()
        .filter(|note| note.status == NoteStatus::Draft)
        .count();
    let copy_entity = entity.clone();
    let mut content = panel("delivery-picker-content")
        .child(pulse(
            "copy-drafts-menu",
            choice(
                "copy-drafts-menu".into(),
                if review.copy_drafts_task.is_some() {
                    "Copying…".into()
                } else {
                    format!("Copy all drafts ({drafts})")
                },
                false,
            )
            .disabled(drafts == 0 || review.switching || review.copy_drafts_task.is_some())
            .on_click(move |_, _, cx| {
                mark_press("copy-drafts-menu");
                copy_entity.update(cx, |view, cx| view.copy_drafts(cx));
            }),
        ))
        .child(heading("Destination for new drafts", cx));
    let mut destinations = vec![(
        SelectedSession::Manual,
        "Clipboard".to_owned(),
        "Save new drafts for manual copy".to_owned(),
    )];
    for session in &sessions {
        destinations.push((
            SelectedSession::Session(session.id.clone()),
            session.name.clone().unwrap_or_else(|| session.id.clone()),
            session.id.clone(),
        ));
    }
    if sessions.len() > 1 {
        destinations.push((
            SelectedSession::Unselected,
            "Clear recipient".into(),
            "Choose a recipient before saving a note".into(),
        ));
    }
    for (ix, (target, label, detail)) in destinations.into_iter().enumerate() {
        let active = review.selected_session == target;
        let entity = entity.clone();
        let press_id = format!("recipient-{ix}");
        let press_for_click = press_id.clone();
        content = content.child(pulse(
            &press_id,
            choice(press_id.clone(), label.clone(), active)
                .tooltip(format!("{label} · {detail}"))
                .disabled(review.switching)
                .on_click(move |_, _, cx| {
                    mark_press(&press_for_click);
                    if !active {
                        entity.update(cx, |view, cx| {
                            view.select_session(target.clone(), cx.theme().mode.is_dark(), cx)
                        });
                    }
                }),
        ));
    }
    Some(content.into_any_element())
}

fn captured_turns(
    review: &Review,
    loaded: &Loaded,
    entity: &Entity<Review>,
    cx: &App,
) -> gpui::AnyElement {
    let mut turns = div()
        .mt_3()
        .pt_2()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(heading("Captured turns", cx))
        .when_some(review.turns_error.clone(), |p, e| {
            p.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(e),
            )
        });
    let mut ready = false;
    for turn in review.timeline_turns(loaded) {
        let id = turn.id.clone();
        let entity = entity.clone();
        let captured = turn.status == TurnStatus::Ready;
        ready |= captured;
        let mut label = timeline_turn_label(turn);
        if !captured {
            label.push_str(" (capturing)");
        }
        let press_id = format!("turn-{id}");
        let press_for_click = press_id.clone();
        turns = turns.child(pulse(
            &press_id,
            choice(
                press_id.clone(),
                label,
                loaded.comparison_turn.as_ref() == Some(&turn.id),
            )
            .disabled(!captured || review.switching)
            .on_click(move |_, _, cx| {
                mark_press(&press_for_click);
                entity.update(cx, |view, cx| {
                    view.compare_open = false;
                    view.switch_to(
                        DiffSource::Turn,
                        None,
                        None,
                        Some(id.clone()),
                        cx.theme().mode.is_dark(),
                        cx,
                    )
                })
            }),
        ));
    }
    if !ready && let Some(message) = timeline_fallback_message(loaded.diff.source) {
        turns = turns.child(div().text_color(cx.theme().muted_foreground).child(message));
    }
    turns.into_any_element()
}

fn ref_detail(item: &RefSuggestion) -> (&'static str, &str) {
    let detail = item.detail.as_deref().unwrap_or_default();
    match item.kind {
        RefKind::Branch => {
            let (kind, subject) = detail.split_once(" · ").unwrap_or((detail, ""));
            match kind {
                "Local branch" => ("Local", subject),
                "Remote branch" => ("Remote", subject),
                _ => ("Branch", detail),
            }
        }
        RefKind::Tag => ("Tag", if detail == "Tag" { "" } else { detail }),
        RefKind::Commit => ("Commit", detail),
    }
}

pub(super) fn comparison(entity: &Entity<Review>, window: &Window, cx: &App) -> gpui::AnyElement {
    let review = entity.read(cx);
    let Some(loaded) = &review.loaded else {
        return div().into_any_element();
    };
    let source = review.compare_source.unwrap_or(match loaded.diff.source {
        DiffSource::Turn => DiffSource::Worktree,
        source => source,
    });
    let mut content = panel("comparison-picker-content")
        .max_h(px(
            (f32::from(window.viewport_size().height) - 100.).clamp(120., 580.)
        ));
    if let Some(role) = review.picking_ref {
        let back = entity.clone();
        let title = match role {
            CompareRole::Base => "Compare against",
            CompareRole::Target => "Show changes in",
        };
        content = content
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_2()
                    .child(pulse(
                        "back-to-compare",
                        Button::new("back-to-compare")
                            .small()
                            .ghost()
                            .label("← Back")
                            .on_click(move |_, _, cx| {
                                mark_press("back-to-compare");
                                back.update(cx, |view, cx| {
                                    view.picking_ref = None;
                                    cx.notify();
                                })
                            }),
                    ))
                    .child(title),
            )
            .child(Input::new(&review.ref_input).aria_label(title));
        let current = match role {
            CompareRole::Target => &review.target_input,
            CompareRole::Base => &review.base_input,
        }
        .read(cx)
        .value();
        let select = |press_id: String, value: String| {
            let entity = entity.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                mark_press(&press_id);
                entity.update(cx, |view, cx| {
                    view.set_comparison_ref(role, value.clone(), window, cx)
                });
            }
        };
        let field = if role == CompareRole::Target {
            "target"
        } else {
            "base"
        };
        if review.ref_input.read(cx).value().trim().is_empty() {
            for (ix, preset) in comparison_presets(source, role, &review.ref_results)
                .into_iter()
                .enumerate()
            {
                let press_id = format!("compare-{field}-choice-{ix}");
                content = content.child(pulse(
                    &press_id,
                    choice(
                        press_id.clone(),
                        preset.display_label(),
                        current.as_ref() == preset.value,
                    )
                    .on_click(select(press_id.clone(), preset.value)),
                ));
            }
        }
        if review.ref_searching {
            content = content.child(heading("Searching…", cx));
        } else if review.ref_results.is_empty() && !review.ref_input.read(cx).value().is_empty() {
            content = content.child(heading(
                "No matches. You can enter a Git ref directly in the comparison form.",
                cx,
            ));
        }
        let mut results = div()
            .id("ref-list")
            .max_h(px(184.))
            .overflow_y_scroll()
            .mt_1();
        for (ix, item) in review.ref_results.iter().enumerate() {
            let (kind, subject) = ref_detail(item);
            let selected = current.as_ref() == item.name;
            let theme = cx.theme();
            let press_id = format!("ref-chip-{ix}");
            results = results.child(pulse(
                &press_id,
                div()
                    .id(("ref-chip", ix))
                    .role(gpui::Role::Button)
                    .aria_label(item.name.clone())
                    .debug_selector(move || format!("ref-chip-{ix}"))
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .py_1p5()
                    .cursor_pointer()
                    .rounded(theme.radius)
                    .when(selected, |row| row.bg(theme.accent))
                    .hover(|s| s.bg(theme.accent))
                    .active(|s| s.opacity(0.6))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(kind),
                            ),
                    )
                    .when(!subject.is_empty(), |row| {
                        row.child(
                            div()
                                .mt_0p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(subject.to_owned()),
                        )
                    })
                    .on_click(select(press_id.clone(), item.name.clone())),
            ));
        }
        return content.child(results).into_any_element();
    }
    let toggle = entity.clone();
    content = content.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .mb_3()
            .child(if review.show_worktrees {
                "Worktrees"
            } else {
                "Compare changes"
            })
            .child(pulse(
                "switch-picker",
                Button::new("switch-picker")
                    .small()
                    .ghost()
                    .debug_selector(|| "switch-picker".into())
                    .label(if review.show_worktrees {
                        "← Compare"
                    } else {
                        "Switch worktree…"
                    })
                    .on_click(move |_, _, cx| {
                        mark_press("switch-picker");
                        toggle.update(cx, |view, cx| {
                            view.show_worktrees = !view.show_worktrees;
                            cx.notify();
                        })
                    }),
            )),
    );
    if review.show_worktrees {
        return worktree_choices(entity, loaded, content, cx);
    }
    content = content.child(
        div()
            .mb_2()
            .text_color(cx.theme().muted_foreground)
            .truncate()
            .child(format!("Showing: {}", loaded.diff.label)),
    );
    let mut modes = div().flex().gap_1().mb_3();
    for (mode, name) in [
        (DiffSource::Worktree, "Worktree"),
        (DiffSource::Branch, "Branch"),
        (DiffSource::Commit, "Commit"),
    ] {
        let entity = entity.clone();
        let press_id = format!("compare-{name}");
        let press_for_click = press_id.clone();
        modes = modes.child(
            div().flex_1().min_w_0().child(pulse(
                &press_id,
                Button::new(name)
                    .small()
                    .outline()
                    .w_full()
                    .selected(mode == source)
                    .label(name)
                    .debug_selector(move || format!("compare-{name}"))
                    .on_click(move |_, window, cx| {
                        mark_press(&press_for_click);
                        if mode == source {
                            return;
                        }
                        entity.update(cx, |view, cx| {
                            let drafts = &mut view.comparison_drafts;
                            drafts.push((
                                source,
                                view.target_input.read(cx).value(),
                                view.base_input.read(cx).value(),
                            ));
                            let (target, base) = drafts
                                .iter()
                                .position(|d| d.0 == mode)
                                .map(|ix| {
                                    let (_, target, base) = drafts.swap_remove(ix);
                                    (target, base)
                                })
                                .unwrap_or_default();
                            view.target_input
                                .update(cx, |input, cx| input.set_value(target, window, cx));
                            view.base_input
                                .update(cx, |input, cx| input.set_value(base, window, cx));
                            view.compare_source = Some(mode);
                            cx.notify();
                        })
                    }),
            )),
        );
    }
    content = content.child(modes);
    let field = |role, title, input: &Entity<InputState>, id: &'static str| {
        let entity = entity.clone();
        div().mb_3().child(heading(title, cx)).child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).aria_label(title)),
                )
                .child(pulse(
                    id,
                    Button::new(id)
                        .debug_selector(move || id.to_string())
                        .small()
                        .outline()
                        .label("Choose…")
                        .on_click(move |_, window, cx| {
                            mark_press(id);
                            entity.update(cx, |view, cx| {
                                view.picking_ref = Some(role);
                                view.ref_input
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                view.search_refs(window, cx);
                                view.ref_input.read(cx).focus_handle(cx).focus(window, cx);
                                cx.notify();
                            })
                        }),
                )),
        )
    };
    if source != DiffSource::Worktree {
        content = content.child(field(
            CompareRole::Target,
            if source == DiffSource::Commit {
                "Show changes in commit"
            } else {
                "Show changes on branch"
            },
            &review.target_input,
            "choose-target",
        ));
    }
    let base = match source {
        DiffSource::Commit => "Compare against · default: parent commit",
        DiffSource::Branch => "Compare against · default: merge base",
        _ => "Compare local changes against · default: HEAD",
    };
    let apply = entity.clone();
    content
        .child(field(
            CompareRole::Base,
            base,
            &review.base_input,
            "choose-base",
        ))
        .child(pulse(
            "apply-comparison",
            Button::new("apply-comparison")
                .debug_selector(|| "apply-comparison".into())
                .small()
                .primary()
                .w_full()
                .label("Apply comparison")
                .disabled(review.switching)
                .on_click(move |_, window, cx| {
                    mark_press("apply-comparison");
                    apply.update(cx, |view, cx| {
                        view.compare_open = false;
                        view.apply_comparison(source, window, cx);
                        cx.notify();
                    })
                }),
        ))
        .when(!review.on_linked_worktree(loaded), |c| {
            c.child(captured_turns(review, loaded, entity, cx))
        })
        .into_any_element()
}
