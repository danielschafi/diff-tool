//! Opt-in measurements of the real review window. Paint means GPUI's paint
//! pass for a visible code row, not presentation by the display compositor.
use super::{Phase, Review, Row};
use diff_tool_native::{api::LoadTimings, rows, wire::DiffSource};
use gpui::{AnyElement, App, Entity, Window, canvas, div, prelude::*, px};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

const SCHEMA: &str = "diff-tool.gpui.measurement.v1";
const FIRST_FILE: &str = "src/fixture/file-001.ts";
const FIRST_LINE: &str = "// Synthetic TypeScript fixture file 001.";
const JUMPS: usize = 200;
const RELOADS: usize = 10;
const SCROLL: Duration = Duration::from_millis(30_500);
const DEADLINE: Duration = Duration::from_secs(105);

pub(super) struct Config {
    link: String,
    out: PathBuf,
    large: bool,
    runs: usize,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid measurement handoff")
}

// Accept only the runner's literal IPv4 loopback URL and 24-byte hex token.
fn token(link: &str) -> Option<&str> {
    let (port, secret) = link
        .strip_prefix("http://127.0.0.1:")?
        .split_once("/?token=")?;
    let number = port.parse::<u16>().ok()?;
    (number >= 1024
        && number.to_string() == port
        && secret.len() == 48
        && secret.bytes().all(|c| c.is_ascii_hexdigit()))
    .then_some(secret)
}

fn input() -> io::Result<String> {
    let mut line = String::new();
    io::stdin().lock().take(256).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(invalid());
    }
    line.pop();
    Ok(line)
}

impl Config {
    pub(super) fn from_args(args: &mut impl Iterator<Item = OsString>) -> io::Result<Self> {
        // Also covers a stalled stdin handshake, window startup and RSS reads.
        std::thread::Builder::new()
            .name("measure-watchdog".into())
            .spawn(|| {
                std::thread::sleep(DEADLINE + Duration::from_secs(5));
                reject("Measurement timed out");
            })?;
        let mut out = None;
        let mut large = None;
        let mut runs = None;
        while let Some(key) = args.next() {
            let value = args.next().ok_or_else(invalid)?;
            match key.to_str() {
                Some("--measure-out") if out.is_none() => out = Some(value.into()),
                Some("--measure-size") if large.is_none() => {
                    large = match value.to_str() {
                        Some("small") => Some(false),
                        Some("large") => Some(true),
                        _ => return Err(invalid()),
                    }
                }
                Some("--measure-runs") if runs.is_none() => {
                    runs = Some(
                        value
                            .to_str()
                            .and_then(|v| v.parse::<usize>().ok())
                            .filter(|n| (1..=100).contains(n))
                            .ok_or_else(invalid)?,
                    );
                }
                _ => return Err(invalid()),
            }
        }
        let link = input()?;
        token(&link).ok_or_else(invalid)?;
        Ok(Self {
            link,
            out: out.ok_or_else(invalid)?,
            large: large.ok_or_else(invalid)?,
            runs: runs.ok_or_else(invalid)?,
        })
    }
}

fn reject(message: &'static str) -> ! {
    eprintln!("Measurement rejected: {message}");
    std::process::exit(2)
}

#[derive(Clone)]
pub(super) struct Marker {
    target: usize,
    painted: Rc<Cell<Option<Instant>>>,
}

impl Marker {
    fn new(target: usize) -> Self {
        Self {
            target,
            painted: Rc::default(),
        }
    }

    pub(super) fn observe(&self, index: usize, row: AnyElement) -> AnyElement {
        if index != self.target || self.painted.get().is_some() {
            return row;
        }
        let painted = self.painted.clone();
        // Paint the marker after the actual row. Overscanned rows outside the
        // list's content mask and background windows do not count.
        let marker = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if window.is_visible()
                    && window.is_window_active()
                    && bounds.size.width > px(0.)
                    && bounds.size.height > px(0.)
                    && window.content_mask().bounds.contains(&bounds.center())
                    && painted.get().is_none()
                {
                    painted.set(Some(Instant::now()));
                }
            },
        )
        .absolute()
        .inset_0();
        div()
            .relative()
            .w_full()
            .child(row)
            .child(marker)
            .into_any_element()
    }
}

pub(super) struct Observation {
    pub marker: Marker,
    pub timings: Option<LoadTimings>,
}

#[derive(Clone, Copy)]
enum Stage {
    Load {
        index: usize,
        start: Instant,
    },
    Jump {
        index: usize,
        header: usize,
        start: Instant,
    },
    Scroll {
        start: Instant,
        last: Instant,
        top: usize,
    },
}

struct Measure {
    review: Entity<Review>,
    config: Config,
    deadline: Instant,
    events: Vec<Value>,
    intervals: Vec<f64>,
    hz: f64,
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

// The parent measures its own two children on demand. No PID, credentials or
// user-selected file paths are accepted as sampling instructions.
fn rss() -> io::Result<(u64, u64)> {
    writeln!(io::stdout(), "measure-rss")?;
    io::stdout().flush()?;
    parse_rss(&input()?).ok_or_else(invalid)
}

fn parse_rss(line: &str) -> Option<(u64, u64)> {
    let (native, service) = line.split_once(' ')?;
    Some((
        native.parse().ok().filter(|&n| n > 0)?,
        service.parse().ok().filter(|&n| n > 0)?,
    ))
}

fn trace(events: &[Value], secret: &str) -> Option<String> {
    let mut text = String::new();
    for event in events {
        text.push_str(&serde_json::to_string(event).ok()?);
        text.push('\n');
    }
    (!text.contains(secret)
        && !text.contains("http://")
        && !text.contains("token=")
        && !text.contains("#review="))
    .then_some(text)
}

pub(super) fn start(review: Entity<Review>, config: Config, window: &mut Window, cx: &mut App) {
    // Start from the same multi-file layout regardless of saved UI preferences.
    review.update(cx, |view, _| {
        view.single_file = false;
        view.state_file = None;
    });
    let probe = Measure {
        review,
        config,
        deadline: Instant::now() + DEADLINE,
        events: vec![],
        intervals: vec![],
        hz: 0.,
    };
    let stage = probe.connect(0, window, cx);
    window.on_next_frame(move |window, cx| probe.tick(stage, window, cx));
}

impl Measure {
    fn connect(&self, index: usize, window: &mut Window, cx: &mut App) -> Stage {
        let start = Instant::now();
        self.review.update(cx, |review, cx| {
            // File heading, hunk heading, then its first code row.
            review.measurement = Some(Observation {
                marker: Marker::new(2),
                timings: None,
            });
            review.connect_link(self.config.link.clone(), window, cx);
        });
        Stage::Load { index, start }
    }

    fn finish(&self, error: Option<&'static str>) -> ! {
        let Some(text) = token(&self.config.link).and_then(|secret| trace(&self.events, secret))
        else {
            reject("Unsafe measurement trace");
        };
        if std::fs::write(&self.config.out, text).is_err() {
            reject("Could not write trace");
        }
        if let Some(reason) = error {
            reject(reason);
        }
        std::process::exit(0)
    }

    fn tick(mut self, stage: Stage, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        if now >= self.deadline {
            self.finish(Some("Measurement timed out"));
        }
        let Some(interval) = window.refresh_interval(cx).filter(|v| !v.is_zero()) else {
            self.finish(Some("Missing display refresh interval"));
        };
        let hz = 1. / interval.as_secs_f64();
        if self.events.is_empty() {
            self.hz = hz;
            self.events.push(
                json!({"schema":SCHEMA,"type":"session","appMode":"real_review",
                "fixtureSize": if self.config.large {"large"} else {"small"},
                "displayRefreshHz":hz,"displayScale":window.scale_factor()}),
            );
        }
        if !window.is_visible() || !window.is_window_active() || (self.hz - hz).abs() > 2. {
            self.finish(Some("Window not in foreground or refresh rate changed"));
        }
        let stage = match self.advance(stage, now, window, cx) {
            Ok(Some(next)) => next,
            Ok(None) => self.finish(None),
            Err(reason) => self.finish(Some(reason)),
        };
        window.on_next_frame(move |window, cx| self.tick(stage, window, cx));
    }

    fn advance(
        &mut self,
        stage: Stage,
        now: Instant,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Option<Stage>, &'static str> {
        let review = self.review.read(cx);
        if matches!(review.phase, Phase::Failed(_)) {
            return Err("Review load failed");
        }
        let observation = review.measurement.as_ref().ok_or("Missing measurement")?;
        let Some(loaded) = &review.loaded else {
            return Ok(Some(stage));
        };
        let top = loaded.list.logical_scroll_top().item_ix;
        let painted = observation.marker.painted.get();
        match stage {
            Stage::Load { index, start } => {
                let Some(paint) = painted else {
                    return Ok(Some(stage));
                };
                let diff = &loaded.diff;
                let (files, additions) = if self.config.large {
                    (500, 100_000)
                } else {
                    (50, 5000)
                };
                if diff.source != DiffSource::Worktree
                    || diff.files.len() != files
                    || diff.summary.additions != additions
                    || !matches!(
                        loaded.rows.get(2),
                        Some(Row::Line {
                            file: 0,
                            hunk: 0,
                            right: Some(0),
                            ..
                        })
                    )
                {
                    return Err("Wrong fixture or first row");
                }
                let file = &diff.files[0];
                let line = file
                    .hunks
                    .first()
                    .and_then(|h| h.lines.first())
                    .ok_or("Missing first line")?;
                if file.new_path != FIRST_FILE || line.text != FIRST_LINE {
                    return Err("Unexpected first hunk");
                }
                let t = observation.timings.ok_or("Missing HTTP timings")?;
                let (native, service) = rss().map_err(|_| "Missing RSS sample")?;
                let launch = index < self.config.runs;
                self.events.push(json!({"schema":SCHEMA,"type":if launch {"launch"} else {"reload"},
                    if launch {"run"} else {"index"}: if launch {index} else {index-self.config.runs},
                    "firstFile":file.new_path,"firstLine":line.text,"windowVisible":true,"windowActive":true,
                    "firstReadablePaintMs":ms(paint-start),"responseBytes":t.bytes,"serviceMs":ms(t.service),
                    "transferMs":ms(t.transfer),"decodeMs":ms(t.decode),"nativeRssBytes":native,"serviceRssBytes":service}));
                if index + 1 < self.config.runs {
                    return Ok(Some(self.connect(index + 1, window, cx)));
                }
                if !self.config.large || index + 1 == self.config.runs + RELOADS {
                    return Ok(None);
                }
                if launch {
                    return self.jump(0, cx).map(Some);
                }
                Ok(Some(self.connect(index + 1, window, cx)))
            }
            Stage::Jump {
                index,
                header,
                start,
            } => {
                let Some(paint) = painted else {
                    if now.duration_since(start) > Duration::from_secs(3) {
                        return Err("A hunk jump was not painted");
                    }
                    return Ok(Some(stage));
                };
                if top != header {
                    return Err("Wrong hunk after jump");
                }
                self.events.push(
                    json!({"schema":SCHEMA,"type":"jump","index":index,"painted":true,
                    "windowVisible":true,"windowActive":true,"inputToPaintMs":ms(paint-start)}),
                );
                if index + 1 < JUMPS {
                    return self.jump(index + 1, cx).map(Some);
                }
                self.scroll(cx)?;
                Ok(Some(Stage::Scroll {
                    start: now,
                    last: now,
                    top,
                }))
            }
            Stage::Scroll {
                start,
                last,
                top: previous,
            } => {
                if top == previous {
                    return Err("Scroll did not advance");
                }
                self.intervals.push(ms(now - last));
                if now - start < SCROLL {
                    self.scroll(cx)?;
                    return Ok(Some(Stage::Scroll {
                        start,
                        last: now,
                        top,
                    }));
                }
                self.events.push(json!({"schema":SCHEMA,"type":"scroll","windowVisible":true,"windowActive":true,
                    "hiddenFrames":0,"inactiveFrames":0,"displayRefreshHz":self.hz,"durationMs":ms(now-start),
                    "frameIntervalsMs":self.intervals}));
                Ok(Some(self.connect(self.config.runs, window, cx)))
            }
        }
    }

    fn jump(&self, index: usize, cx: &mut App) -> Result<Stage, &'static str> {
        self.review.update(cx, |view, cx| {
            let loaded = view.loaded.as_ref().ok_or("Lost review")?;
            let header =
                rows::next_hunk_row(&loaded.rows, loaded.list.logical_scroll_top().item_ix)
                    .ok_or("No next hunk")?;
            if !matches!(loaded.rows.get(header + 1), Some(Row::Line { .. })) {
                return Err("Missing jump target");
            }
            view.measurement
                .as_mut()
                .ok_or("Missing measurement")?
                .marker = Marker::new(header + 1);
            let start = Instant::now();
            view.next_hunk(cx);
            Ok(Stage::Jump {
                index,
                header,
                start,
            })
        })
    }

    fn scroll(&self, cx: &mut App) -> Result<(), &'static str> {
        self.review.update(cx, |view, cx| {
            view.loaded
                .as_ref()
                .ok_or("Lost review")?
                .list
                .scroll_by(px(96.));
            cx.notify();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_fixture_handoffs() {
        let key = "a".repeat(48);
        assert_eq!(
            token(&format!("http://127.0.0.1:12345/?token={key}")),
            Some(key.as_str())
        );
        for authority in [
            "example.org:8080",
            "localhost:5555",
            "127.0.0.1:80",
            "user@127.0.0.1:9999",
            "127.0.0.1:4444/path",
        ] {
            assert!(token(&format!("http://{authority}/?token={key}")).is_none());
        }
        assert!(token(&format!("http://127.0.0.1:9999/?token={key}#review=x")).is_none());
    }
    #[test]
    fn rejects_missing_or_invalid_memory_samples() {
        assert_eq!(parse_rss("123 456"), Some((123, 456)));
        for line in ["", "123", "0 1", "1 0", "1 2 3", "unavailable"] {
            assert_eq!(parse_rss(line), None);
        }
    }
    #[test]
    fn trace_refuses_to_carry_the_review_link() {
        assert!(trace(&[json!({"data":"secret"})], "secret").is_none());
        assert!(trace(&[json!({"data":"http://127.0.0.1:1234/"})], "secret").is_none());
        assert!(trace(&[json!({"type":"session"})], "secret").is_some());
    }
}
