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
        SearchDiff,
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
        TogglePalette,
        DismissPalette,
        CloseWindow,
        Quit,
    ]
);

/// Key context of the tracked diff list.
pub const DIFF_CONTEXT: &str = "DiffView";

/// The platform file-search keystroke.
#[cfg(target_os = "macos")]
pub const SEARCH_KEYSTROKE: &str = "cmd-f";
#[cfg(not(target_os = "macos"))]
pub const SEARCH_KEYSTROKE: &str = "ctrl-f";

/// The platform command-palette keystroke.
#[cfg(target_os = "macos")]
pub const PALETTE_KEYSTROKE: &str = "cmd-shift-p";
#[cfg(not(target_os = "macos"))]
pub const PALETTE_KEYSTROKE: &str = "ctrl-shift-p";

/// Key context of GPUI Component's command palette.
const COMMAND_CONTEXT: &str = "Command";

/// Register the diff view bindings.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(SEARCH_KEYSTROKE, FocusFileSearch, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-f", SearchDiff, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-f", SearchDiff, None),
        KeyBinding::new(PALETTE_KEYSTROKE, TogglePalette, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-shift-p", TogglePalette, None),
        // Escape returns focus to the diff or clears the selection. An input
        // handles its own escape first; this runs only if it propagates.
        KeyBinding::new("escape", ReturnToDiff, None),
        // An open palette dismisses on one Escape even while its query is set.
        KeyBinding::new("escape", DismissPalette, Some(COMMAND_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-w", CloseWindow, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", Quit, None),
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
