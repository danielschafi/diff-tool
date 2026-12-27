use diff_tool_native::ui::{mark_press, pulse};
use diff_tool_native::wire::NoteMode;
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable as _, IntoElement, KeyBinding,
    Render, Subscription, Window, actions, div,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, InputEvent, OutdentInline, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::label::Label;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex,
};

actions!(composer, [ToggleMode]);

pub const COMPOSER_CONTEXT: &str = "Composer";

#[cfg(target_os = "macos")]
pub const TOGGLE_MODE_KEYSTROKE: &str = "cmd-shift-m";
#[cfg(not(target_os = "macos"))]
pub const TOGGLE_MODE_KEYSTROKE: &str = "ctrl-shift-m";

#[cfg(target_os = "macos")]
const TOGGLE_MODE_LABEL: &str = "⌘⇧M";
#[cfg(not(target_os = "macos"))]
const TOGGLE_MODE_LABEL: &str = "Ctrl+Shift+M";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        TOGGLE_MODE_KEYSTROKE,
        ToggleMode,
        Some(COMPOSER_CONTEXT),
    )]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Change,
    Ask,
}

impl From<Mode> for NoteMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Change => Self::Change,
            Mode::Ask => Self::Ask,
        }
    }
}

impl From<NoteMode> for Mode {
    fn from(mode: NoteMode) -> Self {
        match mode {
            NoteMode::Change => Self::Change,
            NoteMode::Ask => Self::Ask,
        }
    }
}

impl Mode {
    fn placeholder(self) -> &'static str {
        match self {
            Self::Change => "Describe the change to request…",
            Self::Ask => "Ask a question about this code…",
        }
    }

    fn aria_label(self) -> &'static str {
        match self {
            Self::Change => "Request change details",
            Self::Ask => "Clarification question",
        }
    }

    fn toggled(self) -> Self {
        if self == Self::Change {
            Self::Ask
        } else {
            Self::Change
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerEvent {
    BodyChanged(String),
    ModeChanged(NoteMode),
    SaveDraft,
    Send,
    Cancel,
    ConfirmDiscard,
    KeepEditing,
    Delete,
    ReloadNotes,
}

/// Compact inline composer under the selected diff line.
pub struct Composer {
    focus_handle: FocusHandle,
    text: Entity<TextareaState>,
    _text_sub: Subscription,
    mode: Mode,
    anchor_label: Option<String>,
    editing_note_id: Option<String>,
    saving: bool,
    sending: bool,
    error: Option<String>,
    target_error: bool,
    ambiguous: bool,
    target_hint: Option<String>,
    send_available: bool,
    confirm_discard: bool,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mode = Mode::Change;
        let focus_handle = cx.focus_handle();
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(mode.placeholder())
        });
        let text_sub = cx.subscribe(&text, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                this.error = None;
                cx.emit(ComposerEvent::BodyChanged(value));
                cx.notify();
            }
        });
        Self {
            focus_handle,
            text,
            _text_sub: text_sub,
            mode,
            anchor_label: None,
            editing_note_id: None,
            saving: false,
            sending: false,
            error: None,
            target_error: false,
            ambiguous: false,
            target_hint: None,
            send_available: false,
            confirm_discard: false,
        }
    }

    #[allow(dead_code)]
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.text.focus_handle(cx).focus(window, cx);
    }

    pub fn text(&self, cx: &App) -> String {
        self.text.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text
            .update(cx, |state, cx| state.set_value(value, window, cx));
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn note_mode(&self) -> NoteMode {
        self.mode.into()
    }

    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let placeholder = mode.placeholder();
        self.text.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.emit(ComposerEvent::ModeChanged(mode.into()));
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn anchor_label(&self) -> Option<&str> {
        self.anchor_label.as_deref()
    }

    pub fn set_anchor_label(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        self.anchor_label = label;
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn editing_note_id(&self) -> Option<&str> {
        self.editing_note_id.as_deref()
    }

    pub fn set_editing_note_id(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.editing_note_id = id;
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn saving(&self) -> bool {
        self.saving
    }

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        if !saving {
            self.sending = false;
        }
        cx.notify();
    }

    pub fn set_sending(&mut self, sending: bool, cx: &mut Context<Self>) {
        if self.sending != sending {
            self.sending = sending;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error;
        self.target_error = false;
        cx.notify();
    }

    pub fn set_target_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.error = Some(message.to_string());
        self.target_error = true;
        cx.notify();
    }

    pub fn has_target_error(&self) -> bool {
        self.target_error
    }

    #[allow(dead_code)]
    pub fn ambiguous(&self) -> bool {
        self.ambiguous
    }

    pub fn set_ambiguous(&mut self, ambiguous: bool, cx: &mut Context<Self>) {
        self.ambiguous = ambiguous;
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn target_hint(&self) -> Option<&str> {
        self.target_hint.as_deref()
    }

    pub fn set_target_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        self.target_hint = hint;
        cx.notify();
    }

    pub fn set_send_available(&mut self, available: bool, cx: &mut Context<Self>) {
        if self.send_available != available {
            self.send_available = available;
            cx.notify();
        }
    }

    pub fn confirm_discard(&self) -> bool {
        self.confirm_discard
    }

    pub fn set_confirm_discard(&mut self, confirm: bool, cx: &mut Context<Self>) {
        self.confirm_discard = confirm;
        cx.notify();
    }

    fn on_mode_click(&mut self, clicks: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(ix) = clicks.first() else {
            return;
        };
        let mode = if *ix == 0 { Mode::Change } else { Mode::Ask };
        self.set_mode(mode, window, cx);
        self.text.focus_handle(cx).focus(window, cx);
    }

    // Toggle mode via the dedicated composer shortcut instead of Shift+Tab.
    fn on_toggle_mode(&mut self, _: &ToggleMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            cx.stop_propagation();
            return;
        }
        self.set_mode(self.mode.toggled(), window, cx);
        cx.stop_propagation();
    }

    // Preserve Shift+Tab for backward focus traversal instead of outdenting.
    fn on_reverse_tab(&mut self, _: &OutdentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            cx.stop_propagation();
            return;
        }
        if self.text.focus_handle(cx).is_focused(window) {
            window.focus_prev(cx);
            cx.stop_propagation();
        }
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            cx.stop_propagation();
            return;
        }
        if self.confirm_discard {
            self.confirm_discard = false;
            self.focus_input(window, cx);
            cx.emit(ComposerEvent::KeepEditing);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        cx.emit(ComposerEvent::Cancel);
        cx.stop_propagation();
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mode = self.mode;
        let aria_label = mode.aria_label();
        let saving = self.saving;
        let sending = self.sending;
        let ambiguous = self.ambiguous;
        let editing = self.editing_note_id.is_some();
        let send_available = self.send_available;
        let has_text = !self.text.read(cx).value().trim().is_empty();
        let save_label = if saving && !(send_available && sending) {
            "Saving…"
        } else if editing {
            "Save changes"
        } else {
            "Save draft"
        };
        let send_label = if saving && sending {
            "Sending…"
        } else if editing {
            "Save & Send"
        } else {
            "Send"
        };

        v_flex()
            .id("composer")
            .debug_selector(|| "composer".into())
            .track_focus(&self.focus_handle)
            .key_context(COMPOSER_CONTEXT)
            .w_full()
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow_sm()
            .capture_action(cx.listener(Self::on_reverse_tab))
            .on_action(cx.listener(Self::on_toggle_mode))
            .on_action(cx.listener(Self::on_escape))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap_1()
                                    .child(pulse(
                                        "composer-request-change",
                                        Button::new("composer-request-change")
                                            .small()
                                            .outline()
                                            .label("Request change")
                                            .selected(mode == Mode::Change)
                                            .disabled(saving)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                mark_press("composer-request-change");
                                                this.on_mode_click(&[0], window, cx);
                                            })),
                                    ))
                                    .child(pulse(
                                        "composer-ask-clarification",
                                        Button::new("composer-ask-clarification")
                                            .small()
                                            .outline()
                                            .label("Ask a question")
                                            .selected(mode == Mode::Ask)
                                            .disabled(saving)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                mark_press("composer-ask-clarification");
                                                this.on_mode_click(&[1], window, cx);
                                            })),
                                    )),
                            )
                            .children(self.anchor_label.as_ref().map(|label| {
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(label.clone())
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Kbd::label(TOGGLE_MODE_LABEL))
                            .child(Label::new("switches mode")),
                    ),
            )
            .child(
                Textarea::new(&self.text)
                    .aria_label(aria_label)
                    .disabled(saving)
                    .w_full(),
            )
            .children((ambiguous || self.error.is_some()).then(|| {
                let message = self.error.clone().unwrap_or_else(|| {
                    "Could not confirm whether this draft was saved. Reload notes before retrying."
                        .to_string()
                });
                let accent = if ambiguous {
                    theme.warning
                } else {
                    theme.danger
                };
                h_flex()
                    .id("composer-error")
                    .debug_selector(|| "composer-error".into())
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(accent)
                    .bg(accent.opacity(0.1))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(message),
                    )
                    .children(ambiguous.then(|| {
                        pulse(
                            "composer-reload-notes",
                            Button::new("composer-reload-notes")
                                .small()
                                .outline()
                                .label("Reload notes")
                                .disabled(saving)
                                .debug_selector(|| "composer-reload-notes".into())
                                .on_click(cx.listener(|_, _, _, cx| {
                                    mark_press("composer-reload-notes");
                                    cx.emit(ComposerEvent::ReloadNotes);
                                })),
                        )
                    }))
            }))
            .children(self.confirm_discard.then(|| {
                h_flex()
                    .flex_wrap()
                    .id("composer-discard-confirm")
                    .debug_selector(|| "composer-discard-confirm".into())
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.5))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child("Discard unsaved text?"),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(pulse(
                                "composer-keep-editing",
                                Button::new("composer-keep-editing")
                                    .small()
                                    .outline()
                                    .label("Keep editing")
                                    .disabled(saving)
                                    .debug_selector(|| "composer-keep-editing".into())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        mark_press("composer-keep-editing");
                                        this.confirm_discard = false;
                                        this.focus_input(window, cx);
                                        cx.emit(ComposerEvent::KeepEditing);
                                        cx.notify();
                                    })),
                            ))
                            .child(pulse(
                                "composer-discard",
                                Button::new("composer-discard")
                                    .small()
                                    .danger()
                                    .label("Discard")
                                    .disabled(saving)
                                    .debug_selector(|| "composer-discard".into())
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        mark_press("composer-discard");
                                        cx.emit(ComposerEvent::ConfirmDiscard);
                                    })),
                            )),
                    )
            }))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(self.target_hint.clone().unwrap_or_default()),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(editing.then(|| {
                                pulse(
                                    "composer-delete",
                                    Button::new("composer-delete")
                                        .small()
                                        .ghost()
                                        .danger()
                                        .label("Delete")
                                        .disabled(saving)
                                        .debug_selector(|| "composer-delete".into())
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            mark_press("composer-delete");
                                            cx.emit(ComposerEvent::Delete);
                                        })),
                                )
                            }))
                            .child(pulse(
                                "composer-cancel",
                                Button::new("composer-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel")
                                    .disabled(saving)
                                    .debug_selector(|| "composer-cancel".into())
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        mark_press("composer-cancel");
                                        cx.emit(ComposerEvent::Cancel);
                                    })),
                            ))
                            .child(pulse("composer-save", {
                                let button = Button::new("composer-save")
                                    .small()
                                    .label(save_label)
                                    .disabled(saving || ambiguous || !has_text)
                                    .debug_selector(|| "composer-save".into())
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        mark_press("composer-save");
                                        cx.emit(ComposerEvent::SaveDraft);
                                    }));
                                if send_available {
                                    button.outline()
                                } else {
                                    button.primary()
                                }
                            }))
                            .children(send_available.then(|| {
                                pulse(
                                    "composer-send",
                                    Button::new("composer-send")
                                        .small()
                                        .primary()
                                        .label(send_label)
                                        .disabled(saving || ambiguous || !has_text)
                                        .debug_selector(|| "composer-send".into())
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            mark_press("composer-send");
                                            cx.emit(ComposerEvent::Send);
                                        })),
                                )
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardItem, EntityInputHandler, TestAppContext};
    use gpui_kit::component::Root;
    use gpui_kit::component::input::{Paste, SelectAll, Undo};

    #[gpui::test]
    fn switching_modes_keeps_multiline_input(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let composer = cx.new(|cx| Composer::new(window, cx));
            view = Some(composer.clone());
            Root::new(composer, window, cx)
        });
        let composer = view.unwrap();
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            let state = composer.read(cx);
            assert_eq!(state.mode, Mode::Change);
            state.text.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_input("Résumé 👋");
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            composer.read(cx).text.clone().update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "しつもん", Some(4..4), window, cx);
                state.replace_text_in_range(None, "質問", window, cx);
            });
        });
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("one\ntwo".into())));
        cx.dispatch_action(SelectAll);
        cx.dispatch_action(Paste);
        cx.update(|_, cx| assert_eq!(composer.read(cx).text.read(cx).value().as_ref(), "one\ntwo"));
        cx.dispatch_action(Undo);
        for expected in [Mode::Ask, Mode::Change] {
            cx.simulate_keystrokes(TOGGLE_MODE_KEYSTROKE);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let state = composer.read(cx);
                assert_eq!(state.mode, expected);
                assert!(state.text.focus_handle(cx).is_focused(window));
                assert_eq!(state.text.read(cx).value().as_ref(), "Résumé 👋\n質問");
                let tree = window.debug_a11y_tree_json().expect("accessible window");
                assert!(tree.contains(expected.aria_label()));
            });
        }
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            let state = composer.read(cx);
            assert_eq!(state.mode, Mode::Change);
            assert!(!state.text.focus_handle(cx).is_focused(window));
        });
        cx.update(|window, cx| {
            window.focus_next(cx);
            composer.update(cx, |state, cx| state.on_mode_click(&[1], window, cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_input("!");
        cx.update(|_, cx| {
            let state = composer.read(cx);
            assert_eq!(state.mode, Mode::Ask);
            assert!(state.text.read(cx).value().contains('!'));
        });
    }
}
