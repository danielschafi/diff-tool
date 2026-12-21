//! Keyboard actions and bindings for the read-only diff view.
//!
//! Every binding that moves, selects or copies lives in [`DIFF_CONTEXT`] so
//! text fields keep their own editing keys. Only file search and escape are
//! global: they must work from any focus, and they only run when the focused
//! control lets the keystroke propagate.

use gpui::{App, KeyBinding, actions};

actions!(
    diff_view,
    [
        CopySelection,
        FocusFileSearch,
        ReturnToDiff,
        MoveSelectionDown,
        MoveSelectionUp,
        ExtendSelectionDown,
        ExtendSelectionUp,
        NextFile,
        PreviousFile,
        NextHunk,
        PreviousHunk,
        OpenComposer,
        NextSymbol,
        PreviousSymbol,
    ]
);

/// Key context of the tracked diff list.
pub const DIFF_CONTEXT: &str = "DiffView";

/// The platform file-search keystroke.
#[cfg(target_os = "macos")]
pub const SEARCH_KEYSTROKE: &str = "cmd-f";
#[cfg(not(target_os = "macos"))]
pub const SEARCH_KEYSTROKE: &str = "ctrl-f";

/// Register the diff view bindings.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(SEARCH_KEYSTROKE, FocusFileSearch, None),
        // Escape returns focus to the diff or clears the selection. An input
        // handles its own escape first; this runs only if it propagates.
        KeyBinding::new("escape", ReturnToDiff, None),
    ]);
    cx.bind_keys([
        KeyBinding::new("down", MoveSelectionDown, Some(DIFF_CONTEXT)),
        KeyBinding::new("up", MoveSelectionUp, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-down", ExtendSelectionDown, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-up", ExtendSelectionUp, Some(DIFF_CONTEXT)),
        KeyBinding::new("alt-down", NextHunk, Some(DIFF_CONTEXT)),
        KeyBinding::new("alt-up", PreviousHunk, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-alt-down", NextFile, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-alt-up", PreviousFile, Some(DIFF_CONTEXT)),
        KeyBinding::new("c", OpenComposer, Some(DIFF_CONTEXT)),
        KeyBinding::new("f1", NextSymbol, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-f1", PreviousSymbol, Some(DIFF_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", CopySelection, Some(DIFF_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", CopySelection, Some(DIFF_CONTEXT)),
    ]);
}
