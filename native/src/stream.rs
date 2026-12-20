use gpui::{
    Context, IntoElement, ListAlignment, ListOffset, ListState, Render, Window, div, list,
    prelude::*, px,
};
use gpui_kit::component::ActiveTheme;
use std::{io, path::Path, rc::Rc};

const LINES: usize = 200;
const ROWS: usize = 500 * LINES;

// For the scrolling benchmark only. Read the A1 fixture before opening the window.
pub fn fixture(root: &Path) -> io::Result<Vec<String>> {
    let mut rows = Vec::with_capacity(ROWS);
    for file in 1..=500 {
        let path = root.join(format!("src/fixture/file-{file:03}.ts"));
        let text = std::fs::read_to_string(&path)?;
        if text.lines().count() != LINES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Expected {LINES} lines in {}", path.display()),
            ));
        }
        rows.extend(text.lines().map(str::to_owned));
    }
    Ok(rows)
}

pub struct Stream {
    pub answers: bool,
    pub split: bool,
    list: ListState,
    rows: Rc<Vec<String>>,
}

impl Stream {
    pub fn new(rows: Vec<String>) -> Self {
        Self {
            answers: false,
            split: false,
            list: ListState::new(ROWS, ListAlignment::Top, px(240.)),
            rows: Rc::new(rows),
        }
    }

    pub fn position(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    pub fn jump(&self, ix: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: ix.min(ROWS - 1),
            offset_in_item: px(0.),
        });
    }

    pub fn toggle(&mut self, layout: bool, cx: &mut Context<Self>) {
        let top = self.position();
        if layout {
            self.split = !self.split;
        } else {
            self.answers = !self.answers;
        }
        self.list.remeasure();
        self.list.scroll_to(top);
        cx.notify();
    }
}

impl Render for Stream {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (split, answers) = (self.split, self.answers);
        let rows = self.rows.clone();
        list(self.list.clone(), move |ix, _, cx| {
            let theme = cx.theme();
            let number = ix % LINES + 1;
            let text = rows.get(ix).cloned().unwrap_or_else(|| format!("  const result = scale(input, {});", ix + 1));
            let code = div().flex_1().min_w_0().flex().gap_3().px_3().line_height(px(21.))
                .font_family(theme.mono_font_family.clone()).text_size(px(13.))
                .bg(theme.success.opacity(0.07))
                .child(div().text_color(theme.muted_foreground).child(format!("{number:>3}")))
                .child(div().text_color(theme.success).child("+"))
                .child(div().flex_1().min_w_0().child(text));
            div().w_full().when(number == 1, |row| row.child(
                div().px_3().py_2().bg(theme.muted).text_sm()
                    .child(format!("src/fixture/file-{:03}.ts    +200", ix / LINES + 1))))
                .child(div().flex().when(split, |row| row.child(
                    div().flex_1().min_w_0().bg(theme.muted).border_r_1().border_color(theme.border)))
                    .child(code))
                .when(answers && ix.is_multiple_of(50), |row| row.child(
                    div().mx_6().my_2().p_3().rounded_md().border_1().border_color(theme.border)
                        .text_sm().child("Why number each fixture file?")
                        .child(div().mt_1().text_color(theme.muted_foreground)
                            .child("Each file has a stable name and 200 lines. That lets us check the same location after a layout change."))))
                .into_any_element()
        }).size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, size};

    #[gpui::test]
    fn keeps_partial_line_through_answer_layout_and_resize(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (stream, cx) = cx.add_window_view(|_, _| Stream::new(Vec::new()));
        let anchor = ListOffset {
            item_ix: 51_007,
            offset_in_item: px(7.),
        };
        cx.update(|window, cx| {
            stream.read(cx).list.scroll_to(anchor);
            window.draw(cx).clear(cx);
            assert_eq!(stream.read(cx).position(), anchor);
        });
        for layout in [false, true, false, true] {
            cx.update(|window, cx| {
                stream.update(cx, |s, cx| s.toggle(layout, cx));
                window.draw(cx).clear(cx);
                assert_eq!(stream.read(cx).position(), anchor);
            });
            cx.simulate_resize(size(px(if layout { 760. } else { 1050. }), px(640.)));
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(stream.read(cx).position(), anchor);
            });
        }
    }
}
