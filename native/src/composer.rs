use gpui::prelude::*;
use gpui::{Context, Entity, Focusable as _, IntoElement, Render, Window};
use gpui_kit::component::button::{Button, ButtonGroup};
use gpui_kit::component::input::{OutdentInline, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Selectable as _, Sizable as _, h_flex, v_flex};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Change,
    Ask,
}

impl Mode {
    fn placeholder(self) -> &'static str {
        [
            "Describe the change to request...",
            "Ask a question about this code...",
        ][self as usize]
    }

    fn aria_label(self) -> &'static str {
        ["Request change details", "Clarification question"][self as usize]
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

    fn on_mode_click(&mut self, clicks: &Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = clicks.first() else {
            return;
        };
        let mode = if *ix == 0 { Mode::Change } else { Mode::Ask };
        self.set_mode(mode, window, cx);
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
                            .on_click(cx.listener(Self::on_mode_click)),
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
