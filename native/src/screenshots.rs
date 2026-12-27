//! Opt-in headless Metal screenshot harness for visually verifying the native GPUI UI.
//!
//! Run with:
//! ```sh
//! DIFF_TOOL_SCREENSHOT_DIR=/path/to/out cargo test --locked --bin diff-tool-native \
//!   screenshots::capture_baseline -- --ignored --nocapture
//! ```
//! Optionally set `DIFF_TOOL_SCREENSHOT_URL` to connect to a running Node `diff-tool` server
//! instead of the built-in fake service.

use super::*;
use gpui::{AnyWindowHandle, HeadlessAppContext};
use gpui_kit::component::Root;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

fn save_ppm_as_png(width: u32, height: u32, rgba: &[u8], out_png: &Path) -> std::io::Result<()> {
    let ppm_path = out_png.with_extension("ppm");
    let mut file = std::fs::File::create(&ppm_path)?;
    writeln!(file, "P6\n{width} {height}\n255")?;
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    file.write_all(&rgb)?;
    drop(file);

    let status = Command::new("sips")
        .args([
            "-s",
            "format",
            "png",
            ppm_path.to_str().unwrap_or_default(),
            "--out",
            out_png.to_str().unwrap_or_default(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    let _ = std::fs::remove_file(&ppm_path);
    if !status.success() {
        return Err(std::io::Error::other(format!("sips failed: {status}")));
    }
    Ok(())
}

fn capture_window(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    out_dir: &Path,
    name: &str,
) {
    // Pump layout and paint twice so virtualized lists settle before capture.
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .expect("draw window");
    }
    let image = cx.capture_screenshot(window).expect("capture screenshot");
    let out_png = out_dir.join(name);
    save_ppm_as_png(image.width(), image.height(), image.as_raw(), &out_png)
        .expect("save screenshot png");
    println!(
        "saved {} ({}x{})",
        out_png.display(),
        image.width(),
        image.height()
    );
}

fn screenshot_dir() -> PathBuf {
    std::env::var_os("DIFF_TOOL_SCREENSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("diff-tool-screenshots"))
}

fn make_headless_cx() -> HeadlessAppContext {
    let text_system = Arc::new(gpui_platform_apple::AppleTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    cx
}

#[test]
#[ignore = "renders real Metal screenshots; run explicitly with DIFF_TOOL_SCREENSHOT_DIR"]
fn capture_baseline() {
    let out_dir = screenshot_dir();
    std::fs::create_dir_all(&out_dir).expect("create screenshot dir");

    let state_path =
        std::env::temp_dir().join(format!("diff-tool-shot-state-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&state_path);
    // SAFETY: single-threaded test invocation with --ignored.
    unsafe {
        std::env::set_var("DIFF_TOOL_NATIVE_STATE_DIR", state_path.parent().unwrap());
    }

    let url = std::env::var("DIFF_TOOL_SCREENSHOT_URL").unwrap_or_else(|_| tests::fake_service());
    let mut cx = make_headless_cx();
    let mut review_entity = None;
    let window = cx
        .open_window(size(px(1280.), px(800.)), |window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            review_entity = Some(review.clone());
            cx.new(|cx| Root::new(review, window, cx))
        })
        .expect("open headless window");
    let any_window: AnyWindowHandle = window.into();
    let review = review_entity.expect("review entity");
    capture_window(&mut cx, any_window, &out_dir, "welcome.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.link.update(cx, |input, cx| {
                input.set_value(url.clone(), window, cx);
            });
            view.connect(window, cx);
        });
    })
    .expect("connect review");

    // Wait for background HTTP load + syntax highlighting + row indexing.
    cx.allow_parking();
    for _ in 0..80 {
        cx.run_until_parked();
        let loaded = cx.update(|cx| review.read(cx).phase == Phase::Loaded);
        if loaded {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.forbid_parking();
    assert!(
        cx.update(|cx| review.read(cx).phase == Phase::Loaded),
        "review did not reach Loaded phase"
    );

    capture_window(&mut cx, any_window, &out_dir, "baseline-18-unified.png");
    cx.update(|cx| {
        review.update(cx, |view, cx| {
            view.setup_open = true;
            cx.notify();
        })
    });
    capture_window(&mut cx, any_window, &out_dir, "setup.png");
    cx.update(|cx| {
        review.update(cx, |view, cx| {
            view.setup_open = false;
            cx.notify();
        })
    });

    cx.update_window(any_window, |_, _, cx| {
        review.update(cx, |view, cx| view.toggle_layout(cx));
    })
    .expect("toggle split");
    capture_window(&mut cx, any_window, &out_dir, "baseline-18-split.png");

    // Switch to dark theme and capture split + unified.
    cx.update_window(any_window, |_, window, cx| {
        menus::set_theme(gpui_kit::component::ThemeMode::Dark, window, cx);
    })
    .expect("switch dark theme");
    cx.update_window(any_window, |_, window, cx| {
        window.simulate_mouse_move(gpui::point(px(920.), px(112.)), cx)
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "baseline-18-dark.png");
    cx.update(|cx| {
        review.update(cx, |view, cx| {
            view.compare_source = Some(DiffSource::Branch);
            view.compare_open = true;
            cx.notify();
        })
    });
    capture_window(&mut cx, any_window, &out_dir, "comparison-dark.png");
    cx.update(|cx| review.update(cx, |view, cx| {
        view.picking_ref = Some(CompareRole::Target);
        view.ref_results = vec![
            RefSuggestion {name: "gpui/a1-browser-baseline".into(), kind: RefKind::Branch, detail: Some("Local branch · Stage comparisons before applying, unify native menus and add soft wrap and charcoal dark mode".into())},
            RefSuggestion {name: "origin/gpui/a1-browser-baseline".into(), kind: RefKind::Branch, detail: Some("Remote branch · Refine the file rail".into())},
            RefSuggestion {name: "subagent-Rust-Delivery-Preview-API-Worker-worker-ecae4134".into(), kind: RefKind::Branch, detail: Some("Local branch · Add a preview".into())},
        ];
        cx.notify();
    }));
    capture_window(&mut cx, any_window, &out_dir, "branches-dark.png");

    let _ = std::fs::remove_file(&state_path);
}

#[test]
#[ignore = "renders Stage C Metal screenshots; run explicitly with DIFF_TOOL_SCREENSHOT_DIR"]
fn capture_stage_c() {
    capture_review(false);
}

#[test]
#[ignore = "renders the minimum window size with Split and a dirty draft"]
fn capture_narrow_review() {
    capture_review(true);
}

fn capture_review(narrow: bool) {
    let out_dir = screenshot_dir();
    std::fs::create_dir_all(&out_dir).expect("create screenshot dir");

    let state_dir =
        std::env::temp_dir().join(format!("diff-tool-stage-c-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state_dir);
    std::fs::create_dir_all(&state_dir).expect("create stage-c state dir");
    // SAFETY: single-threaded test invocation with --ignored.
    unsafe {
        std::env::set_var("DIFF_TOOL_NATIVE_STATE_DIR", &state_dir);
    }

    let url = format!("{}?session=pi:main", tests::stage_c_service());
    let mut cx = make_headless_cx();
    let mut review_entity = None;
    let window = cx
        .open_window(
            if narrow {
                size(px(640.), px(440.))
            } else {
                size(px(1360.), px(980.))
            },
            |window, cx| {
                let review = cx.new(|cx| Review::new(window, cx, None));
                review_entity = Some(review.clone());
                cx.new(|cx| Root::new(review, window, cx))
            },
        )
        .expect("open headless window");
    let any_window: AnyWindowHandle = window.into();
    let review = review_entity.expect("review entity");

    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.link.update(cx, |input, cx| {
                input.set_value(url.clone(), window, cx);
            });
            view.connect(window, cx);
        });
    })
    .expect("connect review");

    cx.allow_parking();
    for _ in 0..80 {
        cx.run_until_parked();
        let ready = cx.update(|cx| {
            let r = review.read(cx);
            r.phase == Phase::Loaded && r.notes_task.is_none() && r.layout_task.is_none()
        });
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.forbid_parking();
    assert!(
        cx.update(|cx| {
            let r = review.read(cx);
            r.phase == Phase::Loaded && !r.split && !r.notes.is_empty()
        }),
        "review did not load diff and notes in Unified view"
    );

    if narrow {
        cx.update(|cx| review.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.allow_parking();
        for _ in 0..80 {
            cx.run_until_parked();
            if cx.update(|cx| review.read(cx).layout_task.is_none()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        cx.forbid_parking();
        cx.update_window(any_window, |_, window, cx| {
            review.update(cx, |v, cx| v.toggle_review_pane(window, cx))
        })
        .unwrap();
        capture_window(&mut cx, any_window, &out_dir, "review-narrow.png");
        cx.update_window(any_window, |_, window, cx| {
            review.update(cx, |v, cx| {
                v.toggle_review_pane(window, cx);
                let pos = Position {
                    file: 0,
                    hunk: 0,
                    line: 1,
                    side: AnchorSide::New,
                };
                v.on_comment_click(pos, false, window, cx);
                v.composer.as_ref().unwrap().entity.update(cx, |c, cx| {
                    c.set_text("Why do we refresh twice?", window, cx);
                    c.set_confirm_discard(true, cx);
                });
                v.remeasure_composer_row();
            })
        })
        .unwrap();
        capture_window(&mut cx, any_window, &out_dir, "review-narrow-discard.png");
        let _ = std::fs::remove_dir_all(&state_dir);
        return;
    }

    // 1) Stage C inline composer open on a selected multi-line range in Unified view.
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            let start = Position {
                file: 1,
                hunk: 0,
                line: 1,
                side: AnchorSide::New,
            };
            let end = Position {
                file: 1,
                hunk: 0,
                line: 2,
                side: AnchorSide::New,
            };
            view.select_at(start, false, cx);
            view.on_comment_click(end, true, window, cx);
            if let Some(session) = &view.composer {
                session.entity.update(cx, |composer, cx| {
                    composer.set_text(
                        "Extract backoff cap into PollCadence::new and validate zero intervals.",
                        window,
                        cx,
                    );
                });
            }
        });
    })
    .expect("open stage c composer");
    capture_window(&mut cx, any_window, &out_dir, "stage-c-composer.png");

    // 2) Saved draft card + answered question card ("Agent answer", relocated) + earlier code card.
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.confirm_discard_composer(window, cx);
        });
    })
    .expect("close composer");
    capture_window(&mut cx, any_window, &out_dir, "stage-c-drafts-answers.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| view.toggle_review_pane(window, cx));
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "review-light.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| view.toggle_review_pane(window, cx));
    })
    .unwrap();

    // 3) Split view with note cards aligned in their side columns.
    cx.update_window(any_window, |_, _, cx| {
        review.update(cx, |view, cx| view.toggle_layout(cx));
    })
    .expect("toggle split view");
    cx.allow_parking();
    for _ in 0..80 {
        cx.run_until_parked();
        let ready = cx.update(|cx| {
            let r = review.read(cx);
            r.split && r.layout_task.is_none() && r.loaded.as_ref().is_some_and(|l| l.rows_split)
        });
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.forbid_parking();
    capture_window(&mut cx, any_window, &out_dir, "stage-c-split.png");
    cx.update_window(any_window, |_, window, cx| {
        menus::set_theme(gpui_kit::component::ThemeMode::Dark, window, cx);
        review.update(cx, |view, cx| view.step_answer(false, cx));
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "answers-dark.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| view.toggle_review_pane(window, cx));
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "review-dark.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| view.toggle_review_pane(window, cx));
    })
    .unwrap();
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.loaded.as_ref().unwrap().list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.simulate_mouse_move(gpui::point(px(950.), px(120.)), cx);
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "comment-hover.png");
    cx.update(|cx| {
        review.update(cx, |view, cx| {
            view.loaded.as_ref().unwrap().list.scroll_by(px(21.));
            cx.notify();
        })
    });
    capture_window(&mut cx, any_window, &out_dir, "comment-scroll.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.answer_id = None;
            view.open_search(&keys::SearchDiff, window, cx);
        })
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "search-dark.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.close_search(window, cx);
            view.open_palette(window, cx);
        })
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "commands-dark.png");
    cx.update_window(any_window, |_, window, cx| {
        review.update(cx, |view, cx| {
            view.close_palette(window, cx);
            view.open_delivery(cx);
        })
    })
    .unwrap();
    capture_window(&mut cx, any_window, &out_dir, "batch-dark.png");

    let _ = std::fs::remove_dir_all(&state_dir);
}
