use gpui::{
    Context, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState, ParentElement,
    Render, Rgba, Styled, Window, WindowAppearance, div, list, prelude::*, px, rgb,
};

const ROWS: usize = 100_000;

/// Virtualized diff-stream pane: 100k numbered TS additions with a tall
/// "full answer" sample every 50 rows, toggled by the parent view.
pub struct Stream {
    show_answers: bool,
    split: bool,
    list: ListState,
}

impl Stream {
    pub fn new() -> Self {
        let list = ListState::new(ROWS, ListAlignment::Top, px(500.));
        Self {
            show_answers: false,
            split: false,
            list,
        }
    }

    /// Show/hide full-answer samples. The top logical line and pixel offset
    /// are captured and restored after re-measuring the changed item heights.
    pub fn toggle_answers(&mut self, cx: &mut Context<Self>) {
        let top: ListOffset = self.list.logical_scroll_top();
        self.show_answers = !self.show_answers;
        self.list.remeasure();
        self.list.scroll_to(top);
        cx.notify();
    }

    /// Toggle between a single pane and two panes sharing the flex space.
    pub fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = !self.split;
        cx.notify();
    }

    fn row(ix: usize, show_answers: bool) -> gpui::AnyElement {
        let line = format!(
            "{:06}  export function computeStep{:05}(input: number): number {{",
            ix + 1,
            ix
        );
        if show_answers && ix % 50 == 0 {
            let answer = format!(
                "      Full answer for row {}: the scaled input is multiplied by {} \
                 and shifted by {}. Overflow is clamped to the stream window so \
                 the virtualized list keeps a bounded set of live items.",
                ix + 1,
                ix % 7 + 1,
                ix % 13
            );
            div()
                .w_full()
                .px_2()
                .font_family("Menlo")
                .text_size(px(12.))
                .child(line)
                .child(div().pl_6().text_color(rgb(0x0a7d32)).child(answer))
                .into_any_element()
        } else {
            div()
                .w_full()
                .px_2()
                .font_family("Menlo")
                .text_size(px(12.))
                .child(line)
                .into_any_element()
        }
    }

    fn panes(&self, theme: (Rgba, Rgba), show_answers: bool) -> impl IntoElement {
        let (fg, bg) = theme;
        let pane = |state: Option<ListState>| {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .bg(bg)
                .text_color(fg)
                .when_some(state, |this, state| {
                    this.child(list(state, move |ix, _, _| Self::row(ix, show_answers)))
                })
        };
        if self.split {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .flex_row()
                .child(pane(None))
                .child(div().w_px().h_full().bg(fg))
                .child(pane(None))
        } else {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(pane(Some(self.list.clone())))
        }
    }
}

fn theme(window: &Window) -> (Rgba, Rgba) {
    match window.appearance() {
        WindowAppearance::Light | WindowAppearance::VibrantLight => (rgb(0x1f2328), rgb(0xffffff)),
        _ => (rgb(0xe6edf3), rgb(0x0d1117)),
    }
}

impl Render for Stream {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(window);
        let show_answers = self.show_answers;
        div()
            .id("stream")
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex_col()
            .overflow_hidden()
            .bg(theme.1)
            .text_color(theme.0)
            .child(self.panes(theme, show_answers))
    }
}

/// Pure helpers kept separate so the sizing logic is testable without GPUI.
pub mod stream_logic {
    use gpui::{ListOffset, Pixels};

    /// Logical index of the topmost line for a scroll offset.
    pub fn top_logical_line(offset: ListOffset) -> usize {
        offset.item_ix + (offset.offset_in_item > Pixels::ZERO) as usize
    }

    /// Rows that carry a full-answer sample in the current toggle state.
    pub fn is_answer_row(ix: usize, show_answers: bool) -> bool {
        show_answers && ix % 50 == 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use gpui::px;

        #[test]
        fn top_line_accounts_for_pixel_offset() {
            let mut offset = ListOffset {
                item_ix: 42,
                offset_in_item: px(0.),
            };
            assert_eq!(top_logical_line(offset), 42);
            offset.offset_in_item = px(9.);
            assert_eq!(top_logical_line(offset), 43);
        }

        #[test]
        fn answer_rows_every_fiftieth_row_when_toggled_on() {
            assert!(!is_answer_row(0, false));
            assert!(is_answer_row(0, true));
            assert!(!is_answer_row(49, true));
            assert!(is_answer_row(50, true));
        }
    }
}
