use gpui::prelude::*;
use gpui::{Context, Entity, Focusable as _, IntoElement, Render, Window};
use gpui_kit::component::button::{Button, ButtonGroup};
use gpui_kit::component::input::{OutdentInline, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Selectable as _, Sizable as _, h_flex, v_flex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Change,
    Ask,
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

/// Compact inline composer under the selected diff line. Local only: nothing is sent or saved.
pub struct Composer {
    text: Entity<TextareaState>,
    mode: Mode,
}

impl Composer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mode = Mode::Change;
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(mode.placeholder())
        });
        Self { text, mode }
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let placeholder = mode.placeholder();
        self.text.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    fn on_mode_click(&mut self, clicks: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = clicks.first() else {
            return;
        };
        let mode = if *ix == 0 { Mode::Change } else { Mode::Ask };
        self.set_mode(mode, window, cx);
        self.text.focus_handle(cx).focus(window, cx);
    }

    // Reclaim Shift+Tab from multiline outdent while our textarea is focused.
    fn on_shift_tab(&mut self, _: &OutdentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.text.focus_handle(cx).is_focused(window) {
            self.set_mode(self.mode.toggled(), window, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mode = self.mode;
        let aria_label = mode.aria_label();
        v_flex()
            .id("composer")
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
            .capture_action(cx.listener(Self::on_shift_tab))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        ButtonGroup::new("composer-mode")
                            .outline()
                            .compact()
                            .small()
                            .flex_shrink_0()
                            .child(
                                Button::new("composer-request-change")
                                    .label("Request change")
                                    .selected(mode == Mode::Change),
                            )
                            .child(
                                Button::new("composer-ask-clarification")
                                    .label("Ask clarification")
                                    .selected(mode == Mode::Ask),
                            )
                            .on_click(cx.listener(|this, clicks: &Vec<usize>, window, cx| {
                                this.on_mode_click(clicks, window, cx)
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Kbd::label("Shift+Tab"))
                            .child(Label::new("switches mode")),
                    ),
            )
            .child(Textarea::new(&self.text).aria_label(aria_label).w_full())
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
            cx.simulate_keystrokes("shift-tab");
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
