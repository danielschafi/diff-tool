//! Optional documentation for symbols on the live side of a local diff.
mod lsp;
#[cfg(test)]
mod tests;

use super::{AnchorSide, Connection, DiffSource, Position, Review, paint};
use gpui::{Context, IntoElement, Task, div, prelude::*, px};
use gpui_kit::component::ActiveTheme;
use std::{ops::Range, path::Path, rc::Rc, sync::Arc, time::Duration};

#[derive(Default)]
pub(super) struct Docs {
    config: Option<lsp::Config>,
    current: Option<Focus>,
}

struct Focus {
    position: Position,
    range: Range<usize>,
    keyboard: bool,
    label: String,
    answer: Option<String>,
    _lifetime: Arc<()>,
    _task: Task<()>,
}

impl Docs {
    pub fn new() -> Self {
        Self {
            config: lsp::Config::from_env(),
            current: None,
        }
    }

    #[cfg(test)]
    pub fn fixture() -> Self {
        Self { config: Some(serde_json::from_value(serde_json::json!({
            "root":"/tmp/repo", "extension":"ts", "language":"typescript", "executable":"/missing/test-lsp"
        })).unwrap()), current: None }
    }

    pub fn clear(&mut self) -> bool {
        self.current.take().is_some()
    }

    pub fn panel(&self, cx: &Context<Review>) -> Option<impl IntoElement + use<>> {
        let focus = self.current.as_ref()?;
        if !focus.keyboard && focus.answer.is_none() {
            return None;
        }
        let theme = cx.theme();
        Some(
            div()
                .id("symbol-docs")
                .debug_selector(|| "symbol-docs".into())
                .flex_none()
                .w_full()
                .max_h(px(144.))
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .bg(theme.background)
                .border_t_1()
                .border_color(theme.border)
                .p_2()
                .text_sm()
                .child(div().text_color(theme.primary).child(focus.label.clone()))
                .child(
                    focus
                        .answer
                        .clone()
                        .unwrap_or_else(|| "Looking up documentation…".into()),
                ),
        )
    }
}

fn trusted(connection: &Connection, original: &str, root: &Path) -> bool {
    !connection.has_service_token()
        && Path::new(connection.selected_worktree().unwrap_or(original)) == root
}

fn symbols(text: &str) -> impl DoubleEndedIterator<Item = Range<usize>> + '_ {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with(|c: char| c.is_alphabetic() || c == '_'))
        .map(|word| {
            let start = word.as_ptr() as usize - text.as_ptr() as usize;
            start..start + word.len()
        })
}

enum Input {
    Pointer(usize),
    Keyboard(bool),
}

fn symbol(text: &str, input: Input, previous: Option<usize>) -> Option<Range<usize>> {
    match input {
        Input::Pointer(byte) => symbols(text).find(|range| range.contains(&byte)),
        Input::Keyboard(false) => symbols(text)
            .find(|range| previous.is_none_or(|p| range.start > p))
            .or_else(|| symbols(text).next()),
        Input::Keyboard(true) => symbols(text)
            .rev()
            .find(|range| previous.is_none_or(|p| range.start < p))
            .or_else(|| symbols(text).next_back()),
    }
}

impl Review {
    fn docs_config(&self) -> Option<&lsp::Config> {
        let config = self.docs.config.as_ref()?;
        let loaded = self.loaded.as_ref()?;
        (!self.switching
            && loaded.diff.source == DiffSource::Worktree
            && trusted(
                self.connection.as_ref()?,
                &loaded.bootstrap.repo.path,
                &config.root,
            ))
        .then_some(config)
    }

    pub(super) fn symbol_handler(&self, cx: &Context<Self>) -> Option<paint::SymbolHandler> {
        self.docs_config()?;
        let weak = cx.entity().downgrade();
        let focused = self
            .docs
            .current
            .as_ref()
            .filter(|f| f.keyboard)
            .map(|f| (f.position, f.range.clone()));
        let on_move: paint::SymbolMove = Rc::new(move |position, index, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |view, cx| {
                    if let Some(byte) = index {
                        view.focus_symbol(position, Input::Pointer(byte), cx);
                    } else if view
                        .docs
                        .current
                        .as_ref()
                        .is_some_and(|f| !f.keyboard && f.position == position)
                    {
                        view.docs.clear();
                        cx.notify();
                    }
                });
            }
        });
        Some(paint::SymbolHandler { focused, on_move })
    }

    pub(super) fn keyboard_symbol(&mut self, backwards: bool, cx: &mut Context<Self>) {
        if let Some(loaded) = &self.loaded
            && let Some(position) = self.cursor_base(&loaded.diff, loaded, 1)
        {
            self.focus_symbol(position, Input::Keyboard(backwards), cx);
        }
    }

    fn focus_symbol(&mut self, position: Position, input: Input, cx: &mut Context<Self>) {
        let keyboard = matches!(input, Input::Keyboard(_));
        let previous = self
            .docs
            .current
            .as_ref()
            .filter(|f| f.position == position);
        let Some((config, file, line, number, range)) = (|| {
            let config = self.docs_config()?;
            let file = self.loaded.as_ref()?.diff.files.get(position.file)?;
            if position.side != AnchorSide::New
                || file.submodule_path.is_some()
                || Path::new(&file.new_path).extension()?.to_str()? != config.extension
            {
                return None;
            }
            let line = file.hunks.get(position.hunk)?.lines.get(position.line)?;
            let number = line.new_line?.checked_sub(1)?;
            if line.text.len() > 8192 {
                return None;
            }
            let range = symbol(&line.text, input, previous.map(|f| f.range.start))?;
            Some((config, file, line, number, range))
        })() else {
            if self.docs.clear() {
                cx.notify();
            }
            return;
        };
        if !keyboard && previous.is_some_and(|f| f.range == range && !f.keyboard) {
            return;
        }
        let config = config.clone();
        let target = lsp::Target {
            path: file.new_path.clone().into(),
            line: number as usize,
            text: line.text.clone(),
            character: line.text[..range.start].encode_utf16().count(),
        };
        let label = format!(
            "{}  ·  {}:{}",
            &line.text[range.clone()],
            file.new_path,
            number + 1
        );
        let lifetime = Arc::new(());
        let active = Arc::downgrade(&lifetime);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(if keyboard { 100 } else { 400 }))
                .await;
            let ticket = active.clone();
            let answer = cx
                .background_executor()
                .spawn(async move { lsp::lookup(config, target, active) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if ticket.upgrade().is_some()
                    && let Some(focus) = &mut view.docs.current
                {
                    focus.answer =
                        answer.or_else(|| keyboard.then(|| "Documentation unavailable".into()));
                    cx.notify();
                }
            });
        });
        let visible = keyboard
            || self
                .docs
                .current
                .as_ref()
                .is_some_and(|f| f.answer.is_some() || f.keyboard);
        self.docs.current = Some(Focus {
            position,
            range,
            keyboard,
            label,
            answer: None,
            _lifetime: lifetime,
            _task: task,
        });
        if visible {
            cx.notify();
        }
    }
}
