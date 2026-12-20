mod composer;
mod stream;

use composer::Composer;

use gpui::{
    App, Bounds, Context, Entity, IntoElement, Render, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, size,
};
use gpui_kit::component::{ActiveTheme, button::Button};
use std::{path::Path, time::Instant};
use stream::Stream;

struct Review {
    composer: Entity<Composer>,
    stream: Entity<Stream>,
}

impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                        this.stream.update(cx, |s, cx| s.toggle(false, cx));
                        cx.notify();
                    },
                )))
                .child(Button::new("layout").label(layout).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.stream.update(cx, |s, cx| s.toggle(true, cx));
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

fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let benchmark = args
        .next_if_eq(std::ffi::OsStr::new("--benchmark"))
        .is_some();
    let rows = match args.next() {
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
                let stream = cx.new(|_| Stream::new(rows));
                if benchmark {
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
                }
                let composer = cx.new(|cx| Composer::new(window, cx));
                cx.new(|_| Review { stream, composer })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}
