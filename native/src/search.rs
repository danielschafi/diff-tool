use super::*;
use diff_tool_native::ui::{mark_press, pulse};

#[derive(Default)]
pub(super) struct Search {
    pub open: bool,
    query: String,
    task: Option<gpui::Task<()>>,
    source: std::sync::Weak<DiffResponse>,
    hits: Vec<Position>,
    current: Option<usize>,
    blocked: bool,
}

impl Search {
    pub(super) fn update_query(&mut self, query: &str) {
        // The input also emits Change after Enter without changing the text.
        if query != self.query {
            *self = Self {
                open: self.open,
                query: query.to_owned(),
                ..Self::default()
            };
        }
    }
}

fn matching_lines(diff: &DiffResponse, query: &str) -> Vec<Position> {
    let mut hits = Vec::new();
    if query.is_empty() {
        return hits;
    }
    let needle = query.to_lowercase();
    for (file, entry) in diff.files.iter().enumerate() {
        for (hunk, block) in entry.hunks.iter().enumerate() {
            for (line, text) in block.lines.iter().enumerate() {
                if text.text.to_lowercase().contains(&needle)
                    && let Some(pos) = selection::line_position(diff, file, hunk, line)
                {
                    hits.push(pos);
                }
            }
        }
    }
    hits
}

impl Review {
    pub(super) fn update_search_query(&mut self, cx: &App) {
        let query = self.search_input.read(cx).value();
        if query.as_ref() != self.search.query
            && let Some(hit) = self
                .search
                .current
                .and_then(|index| self.search.hits.get(index))
            && self.selection == Some(Selection::single(*hit))
        {
            self.selection = None;
        }
        self.search.update_query(&query);
    }

    pub(super) fn open_search(
        &mut self,
        _: &keys::SearchDiff,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane.open = false;
        self.search.open = true;
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.diff_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn step_search(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.update_search_query(cx);
        let Some(loaded) = &self.loaded else {
            return;
        };
        if self.search.task.is_some() {
            return;
        }
        if !self.search.source.ptr_eq(&Arc::downgrade(&loaded.diff)) {
            let query = self.search.query.clone();
            if query.is_empty() {
                return;
            }
            let diff = loaded.diff.clone();
            self.search.task = Some(cx.spawn(async move |view, cx| {
                let source = Arc::downgrade(&diff);
                let hits = cx
                    .background_executor()
                    .spawn(async move { matching_lines(&diff, &query) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    view.search.task = None;
                    cx.notify();
                    if !view
                        .loaded
                        .as_ref()
                        .is_some_and(|l| source.ptr_eq(&Arc::downgrade(&l.diff)))
                    {
                        return;
                    }
                    view.search.source = source;
                    view.search.hits = hits;
                    view.search.current = None;
                    if view.search.open {
                        view.step_search(previous, cx);
                    }
                });
            }));
            cx.notify();
            return;
        }
        let count = self.search.hits.len();
        if count == 0 {
            return;
        }
        let start = self
            .search
            .current
            .unwrap_or(if previous { 0 } else { count - 1 });
        let next = (1..=count)
            .map(|step| {
                if previous {
                    (start + count - step) % count
                } else {
                    (start + step) % count
                }
            })
            .find(|&i| !self.single_file || !self.composer_on_other_file(self.search.hits[i].file));
        self.search.blocked = next.is_none();
        let Some(index) = next else {
            cx.notify();
            return;
        };
        let pos = self.search.hits[index];
        self.search.current = Some(index);
        self.jump_to_line(pos, cx);
        self.selection = Some(Selection::single(pos));
        cx.notify();
    }

    pub(super) fn search_bar(
        &self,
        diff: &Arc<DiffResponse>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let disabled = self.search.query.is_empty()
            || self.search.task.is_some()
            || (self.search.source.ptr_eq(&Arc::downgrade(diff)) && self.search.hits.is_empty());
        let label = if self.search.task.is_some() {
            "Searching…".to_string()
        } else if !self.search.source.ptr_eq(&Arc::downgrade(diff)) {
            "Enter to search".to_string()
        } else if self.search.hits.is_empty() {
            "No matches".to_string()
        } else if self.search.blocked && self.single_file && self.composer.is_some() {
            "Finish the comment to switch files".to_string()
        } else {
            format!(
                "{} of {}",
                self.search.current.map_or(0, |i| i + 1),
                self.search.hits.len()
            )
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.search_input).aria_label("Search in files")),
            )
            .child(
                div()
                    .id("search-status")
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .child(label),
            )
            .child(pulse(
                "search-prev",
                Button::new("search-prev")
                    .disabled(disabled)
                    .small()
                    .outline()
                    .label("Previous")
                    .on_click(cx.listener(|view, _, _, cx| {
                        mark_press("search-prev");
                        view.step_search(true, cx);
                    })),
            ))
            .child(pulse(
                "search-next",
                Button::new("search-next")
                    .disabled(disabled)
                    .small()
                    .outline()
                    .label("Next")
                    .on_click(cx.listener(|view, _, _, cx| {
                        mark_press("search-next");
                        view.step_search(false, cx);
                    })),
            ))
            .child(pulse(
                "search-close",
                Button::new("search-close")
                    .small()
                    .ghost()
                    .label("Close")
                    .on_click(cx.listener(|view, _, window, cx| {
                        mark_press("search-close");
                        view.close_search(window, cx);
                    })),
            ))
            .into_any_element()
    }
}
