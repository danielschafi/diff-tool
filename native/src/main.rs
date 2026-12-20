mod composer;
mod stream;

use composer::Composer;
use diff_tool_native::{
    api::Connection,
    highlight::{self, Highlights},
    paint,
    rows::{self, Row},
    state::{self, UiState},
    wire::{BootstrapResponse, DiffResponse, DiffSource, RefKind, RefSuggestion, Turn, TurnStatus},
};

use gpui::{
    App, Bounds, Context, Entity, Focusable as _, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Render, Styled, Task, Window, WindowBounds,
    WindowOptions, div, list, prelude::*, px, size,
};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    label::Label,
};
use std::{path::Path, rc::Rc, time::Instant};
use stream::Stream;

// ---------------------------------------------------------------------------
// Real (read-only) review
// ---------------------------------------------------------------------------

struct Loaded {
    bootstrap: BootstrapResponse,
    diff: Rc<DiffResponse>,
    rows: Rc<Vec<Row>>,
    list: ListState,
    file_list: ListState,
    selected_file: usize,
    reviewed: Vec<String>,
    highlights: Rc<Highlights>,
}

fn is_dark(appearance: gpui::WindowAppearance) -> bool {
    matches!(
        appearance,
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}

#[derive(Debug, PartialEq)]
enum Phase {
    Link,
    Loading,
    Loaded,
    Failed(String),
}

struct Review {
    bench: Option<BenchState>,
    link: Entity<InputState>,
    phase: Phase,
    loaded: Option<Loaded>,
    connection: Option<Connection>,
    split: bool,
    generation: u64,
    load_task: Option<Task<()>>,
    switching: bool,
    switch_error: Option<String>,
    ref_input: Entity<InputState>,
    ref_results: Vec<RefSuggestion>,
    ref_searching: bool,
    ref_generation: u64,
    store: UiState,
    state_file: Option<std::path::PathBuf>,
}

struct BenchState {
    composer: Entity<Composer>,
    stream: Entity<Stream>,
}

impl Review {
    fn new(window: &mut Window, cx: &mut Context<Self>, bench: Option<BenchState>) -> Self {
        let link = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("http://127.0.0.1:3000/?token=…")
        });
        cx.subscribe_in(&link, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.connect(window, cx);
            }
        })
        .detach();
        let ref_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Branch, tag or commit…"));
        cx.subscribe_in(
            &ref_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search_refs(window, cx);
                }
            },
        )
        .detach();
        if bench.is_none() {
            link.focus_handle(cx).focus(window, cx);
        }
        let state_file = state::state_path();
        let store = state_file
            .as_ref()
            .map(|p| state::load_from(p))
            .unwrap_or_default();
        let split = bench.is_none() && store.split;
        Self {
            bench,
            link,
            phase: Phase::Link,
            loaded: None,
            connection: None,
            split,
            generation: 0,
            load_task: None,
            switching: false,
            switch_error: None,
            ref_input,
            ref_results: Vec::new(),
            ref_searching: false,
            ref_generation: 0,
            store,
            state_file,
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == Phase::Loading {
            return;
        }
        let text = self.link.read(cx).value().trim().to_string();
        self.generation += 1;
        let generation = self.generation;
        self.phase = Phase::Loading;
        let split = self.split;
        let dark = is_dark(window.appearance());
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let connection = Connection::parse(&text)?;
                    let stored = connection.clone();
                    let (bootstrap, diff) = connection.load()?;
                    let indexed = rows::index(&diff, split);
                    let highlights = highlight::compute(&diff, dark);
                    Ok::<_, String>((stored, bootstrap, diff, indexed, highlights))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return; // Superseded by a newer connect or a disconnect.
                }
                match result {
                    Ok((stored, bootstrap, diff, indexed, highlights)) => {
                        view.connection = Some(stored);
                        let count = indexed.len();
                        let files = diff.files.len();
                        let reviewed = view
                            .store
                            .reviewed
                            .get(&diff.id)
                            .cloned()
                            .unwrap_or_default();
                        view.loaded = Some(Loaded {
                            bootstrap,
                            diff: Rc::new(diff),
                            rows: Rc::new(indexed),
                            list: ListState::new(count, ListAlignment::Top, px(240.)),
                            file_list: ListState::new(files, ListAlignment::Top, px(30.)),
                            selected_file: 0,
                            reviewed,
                            highlights: Rc::new(highlights),
                        });
                        view.phase = Phase::Loaded;
                    }
                    Err(message) => view.phase = Phase::Failed(message),
                }
                cx.notify();
            });
        }));
    }

    fn switch_to(
        &mut self,
        source: DiffSource,
        target: Option<String>,
        base: Option<String>,
        turn_id: Option<String>,
        dark: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.switching {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.switching = true;
        self.switch_error = None;
        let split = self.split;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let diff = connection.load_diff(
                        source,
                        target.as_deref(),
                        base.as_deref(),
                        turn_id.as_deref(),
                    )?;
                    let indexed = rows::index(&diff, split);
                    let highlights = highlight::compute(&diff, dark);
                    Ok::<_, String>((diff, indexed, highlights))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.switching = false;
                match result {
                    Ok((diff, indexed, highlights)) => {
                        if let Some(loaded) = &mut view.loaded {
                            let count = indexed.len();
                            let files = diff.files.len();
                            loaded.reviewed = view
                                .store
                                .reviewed
                                .get(&diff.id)
                                .cloned()
                                .unwrap_or_default();
                            loaded.list = ListState::new(count, ListAlignment::Top, px(240.));
                            loaded.file_list = ListState::new(files, ListAlignment::Top, px(30.));
                            loaded.selected_file = 0;
                            loaded.rows = Rc::new(indexed);
                            loaded.diff = Rc::new(diff);
                            loaded.highlights = Rc::new(highlights);
                        }
                    }
                    Err(message) => view.switch_error = Some(message),
                }
                cx.notify();
            });
        }));
    }

    fn search_refs(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let query = self.ref_input.read(cx).value().trim().to_string();
        self.ref_generation += 1;
        let generation = self.ref_generation;
        self.ref_searching = true;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.refs(&query) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.ref_generation != generation {
                    return;
                }
                view.ref_searching = false;
                match result {
                    Ok(found) => {
                        view.ref_results = found.refs.into_iter().take(8).collect();
                    }
                    Err(message) => {
                        view.ref_results.clear();
                        view.switch_error = Some(message);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.load_task = None;
        self.loaded = None;
        self.connection = None;
        self.switching = false;
        self.switch_error = None;
        self.ref_results.clear();
        self.phase = Phase::Link;
        let link = self.link.clone();
        link.update(cx, |state, cx| state.set_value("", window, cx));
        link.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn toggle_layout(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        let anchor = loaded.list.logical_scroll_top();
        let old_row = loaded.rows.get(anchor.item_ix).copied();
        self.split = !self.split;
        let new_rows = Rc::new(rows::index(&loaded.diff, self.split));
        loaded.list.reset(new_rows.len());
        if let Some(old) = old_row
            && let Some(ix) = rows::matching_row(&new_rows, old)
        {
            loaded.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: anchor.offset_in_item,
            });
        }
        loaded.rows = new_rows;
        self.store.split = self.split;
        self.save_store();
        cx.notify();
    }

    fn save_store(&self) {
        if let Some(path) = &self.state_file {
            let _ = state::save_to(path, &self.store);
        }
    }

    fn toggle_reviewed(&mut self, file_id: &str, cx: &mut Context<Self>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        if let Some(pos) = loaded.reviewed.iter().position(|id| id == file_id) {
            loaded.reviewed.remove(pos);
        } else {
            loaded.reviewed.push(file_id.to_string());
        }
        let reviewed = loaded.reviewed.clone();
        let diff_id = loaded.diff.id.clone();
        self.store.reviewed.insert(diff_id, reviewed);
        self.save_store();
        cx.notify();
    }

    fn goto_file(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        loaded.selected_file = file;
        if let Some(ix) = loaded
            .rows
            .iter()
            .position(|row| *row == Row::File { file })
        {
            loaded.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn render_link(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let failed = match &self.phase {
            Phase::Failed(message) => Some(message.clone()),
            _ => None,
        };
        let loading = self.phase == Phase::Loading;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .w(px(520.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(Label::new("Diff Tool").text_xl())
                    .child(
                        Label::new("Paste a review link from the local Diff Tool service to open a read-only review. The link stays on this machine.")
                            .text_color(theme.muted_foreground),
                    )
                    .child(Input::new(&self.link).aria_label("Review link"))
                    .child(
                        Button::new("connect")
                            .primary()
                            .label(if loading { "Connecting…" } else { "Open review" })
                            .disabled(loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.connect(window, cx);
                            })),
                    )
                    .children(failed.map(|message| {
                        div().text_color(theme.danger).child(message)
                    })),
            )
    }

    fn render_loaded(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = self.loaded.as_ref().expect("loaded phase");
        let theme = cx.theme().clone();
        let diff = loaded.diff.clone();
        let indexed = loaded.rows.clone();
        let split = self.split;
        let entity = cx.entity().clone();

        let repo = &loaded.bootstrap.repo;
        let summary = &diff.summary;
        let reviewed_count = loaded
            .reviewed
            .iter()
            .filter(|id| diff.files.iter().any(|f| &f.id == *id))
            .count();
        let reviewed_set: Rc<std::collections::HashSet<String>> =
            Rc::new(loaded.reviewed.iter().cloned().collect());
        let rail = div()
            .w(px(224.))
            .flex_none()
            .flex()
            .flex_col()
            .min_h_0()
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Files {} · {} reviewed",
                        diff.files.len(),
                        reviewed_count
                    )),
            )
            .child(div().flex_1().min_h_0().overflow_hidden().child(list(
                loaded.file_list.clone(),
                {
                    let diff = diff.clone();
                    let reviewed_set = reviewed_set.clone();
                    move |ix, _, _cx| {
                        let file = &diff.files[ix];
                        let letter = match file.status {
                            diff_tool_native::wire::FileStatus::Added => "A",
                            diff_tool_native::wire::FileStatus::Deleted => "D",
                            diff_tool_native::wire::FileStatus::Renamed => "R",
                            diff_tool_native::wire::FileStatus::Binary => "B",
                            diff_tool_native::wire::FileStatus::Modified => "M",
                        };
                        let path = if file.new_path.is_empty() {
                            file.old_path.as_str()
                        } else {
                            file.new_path.as_str()
                        };
                        let target = entity.clone();
                        let toggle_target = entity.clone();
                        let is_reviewed = reviewed_set.contains(&file.id);
                        let file_id = file.id.clone();
                        div()
                            .id(("file", ix))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(px(30.))
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                target.update(cx, |view, cx| {
                                    view.goto_file(ix, cx);
                                    let _ = window;
                                });
                            })
                            .child(div().w(px(14.)).text_center().child(letter))
                            .child(div().flex_1().min_w_0().truncate().child(path.to_string()))
                            .child(
                                Button::new(format!("rev-{ix}"))
                                    .small()
                                    .label(if is_reviewed {
                                        "✓".to_string()
                                    } else {
                                        format!("+{} −{}", file.additions, file.deletions)
                                    })
                                    .on_click(move |_, _, cx| {
                                        toggle_target.update(cx, |view, cx| {
                                            view.toggle_reviewed(&file_id, cx)
                                        });
                                    }),
                            )
                            .into_any_element()
                    }
                },
            )));

        let mut source_bar = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("src-worktree")
                            .label("Worktree")
                            .disabled(self.switching)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let dark = is_dark(window.appearance());
                                this.switch_to(DiffSource::Worktree, None, None, None, dark, cx);
                            })),
                    )
                    .child(div().w(px(260.)).child(
                        Input::new(&self.ref_input).aria_label("Search branches and commits"),
                    ))
                    .children(
                        [
                            self.switching.then_some("Loading…"),
                            (!self.switching && self.ref_searching).then_some("Searching…"),
                        ]
                        .into_iter()
                        .flatten()
                        .map(|text| {
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(text)
                        }),
                    ),
            );
        if !self.ref_results.is_empty() {
            let mut chips = div().flex().flex_wrap().gap_1();
            for (ix, suggestion) in self.ref_results.iter().enumerate() {
                let suggestion = suggestion.clone();
                let kind = match suggestion.kind {
                    RefKind::Branch => "branch",
                    RefKind::Tag => "tag",
                    RefKind::Commit => "commit",
                };
                chips = chips.child(
                    Button::new(format!("ref-chip-{ix}"))
                        .label(format!("{} · {kind}", suggestion.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ref_results.clear();
                            let source = if suggestion.kind == RefKind::Commit {
                                DiffSource::Commit
                            } else {
                                DiffSource::Branch
                            };
                            let dark = is_dark(window.appearance());
                            this.switch_to(
                                source,
                                Some(suggestion.name.clone()),
                                None,
                                None,
                                dark,
                                cx,
                            );
                        })),
                );
            }
            source_bar = source_bar.child(chips);
        }
        if !loaded.bootstrap.turns.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap_1();
            row = row.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Turns:"),
            );
            for turn in &loaded.bootstrap.turns {
                let label = turn_label(turn);
                if turn.status == TurnStatus::Ready {
                    let turn_id = turn.id.clone();
                    row = row.child(
                        Button::new(format!("turn-{turn_id}"))
                            .label(label)
                            .disabled(self.switching)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let dark = is_dark(window.appearance());
                                this.switch_to(
                                    DiffSource::Turn,
                                    None,
                                    None,
                                    Some(turn_id.clone()),
                                    dark,
                                    cx,
                                );
                            })),
                    );
                } else {
                    row = row.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!("{label} (capturing)")),
                    );
                }
            }
            source_bar = source_bar.child(row);
        }
        if let Some(message) = &self.switch_error {
            source_bar = source_bar.child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(message.clone()),
            );
        }

        let main = if diff.files.is_empty() {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child("No changes in this comparison.")
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(list(loaded.list.clone(), {
                    let main_diff = diff.clone();
                    let highlights = loaded.highlights.clone();
                    move |ix, _, cx| {
                        paint::row(&main_diff, indexed[ix], split, Some(&highlights), cx)
                    }
                }))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_4()
                    .py_2()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{}  ·  {}  ·  {} ({} → {})",
                        repo.name, repo.branch, diff.label, diff.base, diff.target
                    )))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} files  +{} −{}",
                                summary.files, summary.additions, summary.deletions
                            )),
                    )
                    .child(
                        Button::new("layout")
                            .label(if split { "Unified" } else { "Split view" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_layout(cx);
                            })),
                    )
                    .child(
                        Button::new("disconnect")
                            .label("Change link")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.disconnect(window, cx);
                            })),
                    ),
            )
            .child(source_bar)
            .child(div().flex().flex_1().min_h_0().child(rail).child(main))
    }
}

fn turn_label(turn: &Turn) -> String {
    if let Some(label) = &turn.label {
        return label.clone();
    }
    let started = &turn.started_at;
    if started.len() >= 16 {
        started[5..16].replace('T', " ")
    } else {
        started.clone()
    }
}

impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(bench) = &self.bench {
            return bench.render(cx).into_any_element();
        }
        if self.phase == Phase::Loaded && self.loaded.is_some() {
            self.render_loaded(cx).into_any_element()
        } else {
            self.render_link(cx).into_any_element()
        }
    }
}

impl BenchState {
    fn render(&self, cx: &mut Context<Review>) -> impl IntoElement {
        let stream = self.stream.read(cx);
        let layout = if stream.split {
            "Unified view"
        } else {
            "Split view"
        };
        let answers = if stream.answers {
            "Hide answers"
        } else {
            "Show answers"
        };
        let toolbar =
            div()
                .flex()
                .items_center()
                .px_4()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child("Local preview  /  100,000 additions"),
                )
                .child(Button::new("answers").label(answers).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(bench) = &this.bench {
                            let stream = bench.stream.clone();
                            stream.update(cx, |s, cx| s.toggle(false, cx));
                        }
                        cx.notify();
                    },
                )))
                .child(Button::new("layout").label(layout).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(bench) = &this.bench {
                            let stream = bench.stream.clone();
                            stream.update(cx, |s, cx| s.toggle(true, cx));
                        }
                        cx.notify();
                    },
                )));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.stream.clone()),
            )
            .child(div().p_3().child(self.composer.clone()))
    }
}

// ---------------------------------------------------------------------------
// Scrolling benchmark probe (--benchmark <fixture-path>)
// ---------------------------------------------------------------------------

struct Probe {
    started: Instant,
    last: Instant,
    samples: Vec<f64>,
    expected: Option<gpui::ListOffset>,
    inactive: usize,
}

impl Probe {
    fn tick(mut self, stream: Entity<Stream>, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        let interval = (now - self.last).as_secs_f64() * 1000.;
        if interval > 100. {
            eprintln!(
                "Stall before frame {}: {interval:.2} ms",
                self.samples.len() + 1
            );
        }
        self.samples.push(interval);
        if !window.is_window_active() || !window.is_visible() {
            self.inactive += 1;
        }
        if let Some(top) = self.expected.take() {
            assert_eq!(
                stream.read(cx).position(),
                top,
                "scroll anchor changed after layout"
            );
        }
        self.last = now;
        if self.started.elapsed().as_secs() >= 30 {
            let n = self.samples.len();
            if self.inactive > 0 || n <= 480 {
                eprintln!(
                    "Invalid benchmark: {n} callbacks, {} inactive. Keep the window in front for the full run.",
                    self.inactive
                );
                std::process::exit(2);
            }
            self.samples.sort_by(f64::total_cmp);
            println!(
                "{n} frame callbacks: p95 {:.2} ms, max {:.2} ms",
                self.samples[(n * 95).div_ceil(100) - 1],
                self.samples[n - 1]
            );
            println!(
                "Inactive or hidden callbacks: {}. Reported display interval: {:?}",
                self.inactive,
                window.refresh_interval(cx)
            );
            cx.quit();
            return;
        }
        let frame = self.samples.len();
        stream.update(cx, |s, cx| {
            if frame.is_multiple_of(240) {
                self.expected = Some(s.position());
                s.toggle(frame.is_multiple_of(480), cx);
            } else {
                s.jump((frame * 4) % 99_900);
                cx.notify();
            }
        });
        window.on_next_frame(move |window, cx| self.tick(stream, window, cx));
    }
}

// ---------------------------------------------------------------------------

fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let benchmark = args
        .next_if_eq(std::ffi::OsStr::new("--benchmark"))
        .is_some();
    let fixture_rows = match args.next() {
        Some(path) => stream::fixture(Path::new(&path))?,
        None => Vec::new(),
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.), px(440.))),
                ..Default::default()
            };
            if benchmark {
                // Keep the probe at display cadence when the terminal takes focus.
                // Normal windows retain GPUI's background power saving.
                options.inactive_frame_interval = None;
            }
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("Diff Tool");
                let bench = if benchmark {
                    let stream = cx.new(|_| Stream::new(fixture_rows));
                    let target = stream.clone();
                    window.on_next_frame(move |window, _| {
                        let started = Instant::now();
                        let probe = Probe {
                            started,
                            last: started,
                            samples: vec![],
                            expected: None,
                            inactive: 0,
                        };
                        window.on_next_frame(move |window, cx| probe.tick(target, window, cx));
                    });
                    let composer = cx.new(|cx| Composer::new(window, cx));
                    Some(BenchState { stream, composer })
                } else {
                    None
                };
                cx.new(|cx| Review::new(window, cx, bench))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::Root;
    use std::io::{Read, Write};

    fn fake_service() -> String {
        fn diff(source: &str) -> String {
            format!(
                r#"{{"id":"d1","revision":"r1","source":"{source}","label":"L","base":"HEAD","target":"worktree","files":[{{"id":"f1","oldPath":"a.ts","newPath":"a.ts","status":"modified","additions":1,"deletions":1,"hunks":[{{"header":"@@ -1 +1 @@","oldStart":1,"newStart":1,"lines":[{{"type":"delete","text":"old","oldLine":1,"newLine":null}},{{"type":"add","text":"new","oldLine":null,"newLine":1}}]}}]}}],"summary":{{"files":1,"additions":1,"deletions":1}}}}"#
            )
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..20 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let body = if request.contains("/api/bootstrap") {
                    r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[{"id":"turn-1","sessionId":"local","status":"ready","startedAt":"2025-01-01T10:00:00.000Z","readyAt":"2025-01-01T10:01:00.000Z","beforeTree":"b","afterTree":"a","label":"Fix parser"}],"sessions":[],"herdrAvailable":false}"#.to_string()
                } else if request.contains("/api/refs") {
                    r#"{"refs":[{"name":"feature/x","kind":"branch","detail":"local branch"}]}"#
                        .to_string()
                } else if request.contains("source=turn") {
                    diff("turn")
                } else if request.contains("source=commit") {
                    diff("commit")
                } else {
                    diff("worktree")
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        format!("http://127.0.0.1:{port}/")
    }

    #[gpui::test]
    fn loads_review_from_local_service(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = fake_service();
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        // Isolate persisted UI state from the developer machine.
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-load-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&state_path);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.state_file = Some(state_path.clone());
                view.store = UiState::default();
                view.split = false;
            })
        });
        let link = cx.update(|_, cx| view.read(cx).link.clone());
        cx.update(|window, cx| {
            link.update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
            link.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.phase, Phase::Loaded, "phase: {:?}", view.phase);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.files.len(), 1);
            assert_eq!(loaded.rows.len(), 4); // file, hunk, delete, add
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(view.split);
            assert_eq!(view.loaded.as_ref().unwrap().rows.len(), 3); // paired delete+add
        });
    }

    #[gpui::test]
    fn bad_link_shows_error_without_leaving_link_phase(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let link = cx.update(|_, cx| view.read(cx).link.clone());
        cx.update(|window, cx| {
            link.update(cx, |state, cx| state.set_value("not a url", window, cx));
            link.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(
                matches!(view.phase, Phase::Failed(_)),
                "phase: {:?}",
                view.phase
            );
        });
    }

    #[gpui::test]
    fn searches_refs_and_switches_turn_then_worktree(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = fake_service();
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let link = cx.update(|_, cx| view.read(cx).link.clone());
        cx.update(|window, cx| {
            link.update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
            link.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).phase, Phase::Loaded));

        let ref_input = cx.update(|_, cx| view.read(cx).ref_input.clone());
        cx.update(|window, cx| {
            ref_input.update(cx, |state, cx| state.set_value("feat", window, cx));
            view.update(cx, |view, cx| view.search_refs(window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.ref_results.len(), 1);
            assert_eq!(view.ref_results[0].name, "feature/x");
            assert_eq!(view.ref_results[0].kind, RefKind::Branch);
            assert!(!view.ref_searching);
        });

        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(
                    DiffSource::Turn,
                    None,
                    None,
                    Some("turn-1".into()),
                    dark,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            assert_eq!(view.loaded.as_ref().unwrap().diff.source, DiffSource::Turn);
        });

        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Worktree, None, None, None, dark, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().diff.source,
                DiffSource::Worktree
            );
        });
    }

    #[gpui::test]
    fn toggling_reviewed_persists_per_diff(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = fake_service();
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-reviewed-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&state_path);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.state_file = Some(state_path.clone());
                view.store = UiState::default();
                view.split = false;
            })
        });
        let link = cx.update(|_, cx| view.read(cx).link.clone());
        cx.update(|window, cx| {
            link.update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
            link.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().reviewed,
                vec!["f1".to_string()]
            );
        });
        let saved = state::load_from(&state_path);
        assert_eq!(saved.reviewed["d1"], vec!["f1".to_string()]);
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        let saved = state::load_from(&state_path);
        assert!(saved.reviewed["d1"].is_empty());
        let _ = std::fs::remove_file(&state_path);
    }
}
