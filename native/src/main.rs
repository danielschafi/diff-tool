mod composer;
mod stream;

use composer::Composer;
use diff_tool_native::{
    api::Connection,
    paint,
    rows::{self, Row},
    wire::{BootstrapResponse, DiffResponse},
};

use gpui::{
    App, Bounds, Context, Entity, Focusable as _, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Render, Styled, Task, Window, WindowBounds,
    WindowOptions, div, list, prelude::*, px, size,
};
use gpui_kit::component::{
    ActiveTheme, Disableable as _,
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
    split: bool,
    generation: u64,
    load_task: Option<Task<()>>,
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
        if bench.is_none() {
            link.focus_handle(cx).focus(window, cx);
        }
        Self {
            bench,
            link,
            phase: Phase::Link,
            loaded: None,
            split: false,
            generation: 0,
            load_task: None,
        }
    }

    fn connect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == Phase::Loading {
            return;
        }
        let text = self.link.read(cx).value().trim().to_string();
        self.generation += 1;
        let generation = self.generation;
        self.phase = Phase::Loading;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let connection = Connection::parse(&text)?;
                    let (bootstrap, diff) = connection.load()?;
                    let indexed = rows::index(&diff, false);
                    Ok::<_, String>((bootstrap, diff, indexed))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return; // Superseded by a newer connect or a disconnect.
                }
                match result {
                    Ok((bootstrap, diff, indexed)) => {
                        let count = indexed.len();
                        let files = diff.files.len();
                        view.loaded = Some(Loaded {
                            bootstrap,
                            diff: Rc::new(diff),
                            rows: Rc::new(indexed),
                            list: ListState::new(count, ListAlignment::Top, px(240.)),
                            file_list: ListState::new(files, ListAlignment::Top, px(30.)),
                            selected_file: 0,
                        });
                        view.split = false;
                        view.phase = Phase::Loaded;
                    }
                    Err(message) => view.phase = Phase::Failed(message),
                }
                cx.notify();
            });
        }));
    }

    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.load_task = None;
        self.loaded = None;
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
                    .child(format!("Files  {}", diff.files.len())),
            )
            .child(div().flex_1().min_h_0().overflow_hidden().child(list(
                loaded.file_list.clone(),
                {
                    let diff = diff.clone();
                    move |ix, _, cx| {
                        let theme = cx.theme();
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
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("+{} −{}", file.additions, file.deletions)),
                            )
                            .into_any_element()
                    }
                },
            )));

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
                    move |ix, _, cx| paint::row(&main_diff, indexed[ix], split, cx)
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
            .child(div().flex().flex_1().min_h_0().child(rail).child(main))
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
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let body = if request.contains("/api/bootstrap") {
                    r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[],"sessions":[],"herdrAvailable":false}"#
                } else {
                    r#"{"id":"d1","revision":"r1","source":"worktree","label":"Worktree","base":"HEAD","target":"worktree","files":[{"id":"f1","oldPath":"a.ts","newPath":"a.ts","status":"modified","additions":1,"deletions":1,"hunks":[{"header":"@@ -1 +1 @@","oldStart":1,"newStart":1,"lines":[{"type":"delete","text":"old","oldLine":1,"newLine":null},{"type":"add","text":"new","oldLine":null,"newLine":1}]}]}],"summary":{"files":1,"additions":1,"deletions":1}}"#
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
}
