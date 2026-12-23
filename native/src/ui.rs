//! Shared UI primitives for consistent formatting, color, and press feedback.
use gpui::AnimationExt as _;
use gpui::{AnyElement, Hsla, IntoElement, ParentElement, SharedString, Styled, div, rgb};
use std::cell::RefCell;
use std::fmt::Display;
use std::time::Duration;

/// Canonical separator between compact metadata items.
pub const SEP: &str = " · ";

thread_local! {
    // Last pressed action and its press count. The UI is single-threaded.
    static PRESS: RefCell<(String, u64)> = const { RefCell::new((String::new(), 0)) };
}

/// Record a press on `id` so [`pulse`] plays a short feedback animation.
pub fn mark_press(id: &str) {
    PRESS.with(|press| {
        let mut press = press.borrow_mut();
        press.0 = id.to_owned();
        press.1 += 1;
    });
}

/// Wrap `el` in a 180 ms ease-out dip-and-recover animation right after [`mark_press`].
pub fn pulse(id: &str, el: impl IntoElement + 'static) -> AnyElement {
    let (key, seq) = PRESS.with(|press| press.borrow().clone());
    if seq == 0 || key != id {
        return el.into_any_element();
    }
    div()
        .child(el)
        .with_animation(
            SharedString::from(format!("press-{id}-{seq}")),
            gpui::Animation::new(Duration::from_millis(180)),
            |this, t| {
                let eased = 1.0 - (1.0 - t) * (1.0 - t);
                this.opacity(0.55 + 0.45 * eased)
            },
        )
        .into_any_element()
}

/// Format an addition count with a leading `+`.
pub fn format_additions(count: impl Display) -> String {
    format!("+{count}")
}

/// Format a deletion count with a leading Unicode minus (`−`, U+2212).
pub fn format_deletions(count: impl Display) -> String {
    format!("−{count}")
}

/// Brand teal accent tuned for contrast on dark and light surfaces.
pub fn accent(dark: bool) -> Hsla {
    if dark {
        rgb(0x86d5cb).into()
    } else {
        rgb(0x167971).into()
    }
}
