//! Searchable command palette for the review window.
//!
//! The palette builds on GPUI Component's command list for filtering,
//! keyboard navigation, and selection. It stays available before a review
//! connects so server setup remains reachable without a loaded review.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, Render, Styled, Window, div, prelude::*, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath,
    command::{Command as CommandView, CommandItem, CommandState},
    h_flex,
    kbd::Kbd,
};
use std::rc::Rc;

/// Runs the selected palette command.
pub type RunCallback = Rc<dyn Fn(CommandId, &mut Window, &mut App)>;
/// Dismisses the palette without running a command.
pub type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// A command offered by the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandId {
    ServerSetup,
    FocusFileSearch,
    SearchDiff,
    ClearAnswers,
    RestoreAnswers,
    OpenComposer,
    CopySelection,
    ChangeComparison,
    NextFile,
    PreviousFile,
    NextHunk,
    PreviousHunk,
    NextSymbol,
    PreviousSymbol,
    ToggleLayout,
    ToggleFileMode,
    ToggleWrap,
    ToggleContext,
    ToggleTheme,
    Disconnect,
}

/// A snapshot of the review state that decides command labels and availability.
#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub has_review: bool,
    pub can_clear: bool,
    pub can_restore: bool,
    pub split: bool,
    pub single_file: bool,
    pub wrap: bool,
    pub expanded_context: bool,
    pub dark: bool,
    pub can_copy: bool,
    pub composer_open: bool,
    pub setup_open: bool,
}

/// The palette entity stores the reusable command list state.
pub struct Palette {
    state: Entity<CommandState>,
}

impl Palette {
    /// Create a closed palette with an empty query.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| CommandState::new(window, cx));
        Self { state }
    }

    /// Clear the previous query and focus the search field.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_query("", window, cx);
            state.focus(window, cx);
        });
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn setup_keywords() -> Vec<&'static str> {
    let mut keywords = vec![
        "server", "setup", "install", "update", "ssh", "remote", "host", "service",
    ];
    if cfg!(windows) {
        keywords.extend(["wsl", "distro", "distribution", "subsystem"]);
    }
    keywords
}

fn shortcut(command: CommandId) -> Option<&'static str> {
    match command {
        CommandId::FocusFileSearch => Some(if cfg!(target_os = "macos") {
            "⌘F"
        } else {
            "Ctrl+F"
        }),
        CommandId::SearchDiff => Some(if cfg!(target_os = "macos") {
            "⌘⇧F"
        } else {
            "Ctrl+Shift+F"
        }),
        CommandId::OpenComposer => Some("C"),
        CommandId::CopySelection => Some(if cfg!(target_os = "macos") {
            "⌘C"
        } else {
            "Ctrl+C"
        }),
        CommandId::NextFile => Some(if cfg!(target_os = "macos") {
            "⇧⌥↓"
        } else {
            "Shift+Alt+↓"
        }),
        CommandId::PreviousFile => Some(if cfg!(target_os = "macos") {
            "⇧⌥↑"
        } else {
            "Shift+Alt+↑"
        }),
        CommandId::NextHunk => Some(if cfg!(target_os = "macos") {
            "⌥↓"
        } else {
            "Alt+↓"
        }),
        CommandId::PreviousHunk => Some(if cfg!(target_os = "macos") {
            "⌥↑"
        } else {
            "Alt+↑"
        }),
        CommandId::NextSymbol => Some("F1"),
        CommandId::PreviousSymbol => Some(if cfg!(target_os = "macos") {
            "⇧F1"
        } else {
            "Shift+F1"
        }),
        CommandId::ServerSetup
        | CommandId::ClearAnswers
        | CommandId::RestoreAnswers
        | CommandId::ChangeComparison
        | CommandId::ToggleLayout
        | CommandId::ToggleFileMode
        | CommandId::ToggleWrap
        | CommandId::ToggleContext
        | CommandId::ToggleTheme
        | CommandId::Disconnect => None,
    }
}

fn command_at(commands: &[CommandId], index: IndexPath) -> Option<CommandId> {
    (index.section == 0)
        .then(|| commands.get(index.row).copied())
        .flatten()
}

fn labelled_item(command: CommandId, label: &'static str) -> CommandItem {
    let mut item = CommandItem::new().label(label);
    if let Some(keys) = shortcut(command) {
        item = item.child(move |_, _| {
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(Kbd::label(keys))
        });
    }
    item
}

fn command_items(snapshot: Snapshot) -> Vec<(CommandId, CommandItem)> {
    let has_review = snapshot.has_review;
    vec![
        (
            CommandId::ServerSetup,
            CommandItem::new()
                .label("Server setup")
                .keywords(setup_keywords())
                .checked(snapshot.setup_open),
        ),
        (
            CommandId::FocusFileSearch,
            labelled_item(CommandId::FocusFileSearch, "Find file")
                .keywords(["search", "filter", "files", "file"])
                .disabled(!has_review),
        ),
        (
            CommandId::ClearAnswers,
            CommandItem::new()
                .label("Hide answered threads")
                .keywords(["hide", "answered", "answers", "questions", "requests"])
                .disabled(!snapshot.can_clear),
        ),
        (
            CommandId::RestoreAnswers,
            CommandItem::new()
                .label("Restore hidden threads")
                .keywords(["show", "answers", "questions", "requests"])
                .disabled(!snapshot.can_restore),
        ),
        (
            CommandId::OpenComposer,
            labelled_item(CommandId::OpenComposer, "Add comment")
                .keywords(["comment", "note", "feedback", "compose", "draft"])
                .disabled(!has_review || snapshot.composer_open),
        ),
        (
            CommandId::CopySelection,
            labelled_item(CommandId::CopySelection, "Copy selection")
                .keywords(["clipboard", "copy", "code", "lines"])
                .disabled(!snapshot.can_copy),
        ),
        (
            CommandId::ChangeComparison,
            CommandItem::new()
                .label("Change comparison…")
                .keywords([
                    "compare", "branch", "commit", "base", "target", "worktree", "ref",
                ])
                .disabled(!has_review),
        ),
        (
            CommandId::NextFile,
            labelled_item(CommandId::NextFile, "Next file")
                .keywords(["file", "navigation", "down"])
                .disabled(!has_review),
        ),
        (
            CommandId::PreviousFile,
            labelled_item(CommandId::PreviousFile, "Previous file")
                .keywords(["file", "navigation", "up"])
                .disabled(!has_review),
        ),
        (
            CommandId::SearchDiff,
            labelled_item(CommandId::SearchDiff, "Search in files")
                .keywords(["find", "diff", "text", "contents"])
                .disabled(!has_review),
        ),
        (
            CommandId::NextHunk,
            labelled_item(CommandId::NextHunk, "Next hunk")
                .keywords(["change", "block", "navigation"])
                .disabled(!has_review),
        ),
        (
            CommandId::PreviousHunk,
            labelled_item(CommandId::PreviousHunk, "Previous hunk")
                .keywords(["change", "block", "navigation"])
                .disabled(!has_review),
        ),
        (
            CommandId::NextSymbol,
            labelled_item(CommandId::NextSymbol, "Next symbol")
                .keywords(["hover", "documentation", "definition", "f1"])
                .disabled(!has_review),
        ),
        (
            CommandId::PreviousSymbol,
            labelled_item(CommandId::PreviousSymbol, "Previous symbol")
                .keywords(["hover", "documentation", "definition", "f1"])
                .disabled(!has_review),
        ),
        (
            CommandId::ToggleLayout,
            CommandItem::new()
                .label("Split view")
                .keywords(["layout", "unified", "columns", "side by side"])
                .checked(snapshot.split)
                .disabled(!has_review),
        ),
        (
            CommandId::ToggleFileMode,
            CommandItem::new()
                .label("Single file view")
                .keywords(["file mode", "continuous", "all files", "page"])
                .checked(snapshot.single_file)
                .disabled(!has_review),
        ),
        (
            CommandId::ToggleWrap,
            CommandItem::new()
                .label("Wrap long lines")
                .keywords(["wrap", "line", "width", "horizontal"])
                .checked(snapshot.wrap)
                .disabled(!has_review),
        ),
        (
            CommandId::ToggleContext,
            CommandItem::new()
                .label("Show 20 context lines")
                .keywords(["context", "lines", "expand", "hunk", "surrounding"])
                .checked(snapshot.expanded_context)
                .disabled(!has_review),
        ),
        (
            CommandId::ToggleTheme,
            CommandItem::new()
                .label("Dark mode")
                .keywords(["theme", "appearance", "light", "color"])
                .checked(snapshot.dark),
        ),
        (
            CommandId::Disconnect,
            CommandItem::new()
                .label("Change review link")
                .keywords([
                    "disconnect",
                    "review",
                    "link",
                    "close review",
                    "open another",
                ])
                .disabled(!has_review),
        ),
    ]
}

/// Render the palette overlay above the current review content.
pub fn render(
    palette: &Entity<Palette>,
    snapshot: Snapshot,
    close: CloseCallback,
    run: RunCallback,
    cx: &App,
) -> AnyElement {
    let state = palette.read(cx).state.clone();
    let mut view = CommandView::new(&state)
        .searchable(true)
        .filterable(true)
        .placeholder("Search commands…")
        .aria_label("Search commands")
        .max_h(px(360.));

    let items = command_items(snapshot);
    let commands: Vec<CommandId> = items.iter().map(|(command, _)| *command).collect();
    for (command, item) in items {
        if matches!(
            command,
            CommandId::FocusFileSearch
                | CommandId::NextFile
                | CommandId::ToggleLayout
                | CommandId::Disconnect
        ) {
            view = view.separator();
        }
        view = view.item(item);
    }

    let run_on_confirm = run;
    view = view.on_confirm(move |index, window, cx| {
        if let Some(command) = command_at(&commands, index) {
            run_on_confirm(command, window, cx);
        }
    });
    let close_on_cancel = close.clone();
    view = view.on_cancel(move |window, cx| close_on_cancel(window, cx));

    let close_on_backdrop = close;
    let theme = cx.theme();
    div()
        .id("command-palette-overlay")
        .debug_selector(|| "command-palette-overlay".into())
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .justify_center()
        .items_start()
        .px_4()
        .pt(px(72.))
        .bg(theme.background.opacity(0.45))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            close_on_backdrop(window, cx);
        })
        .child(
            div()
                .id("command-palette")
                .debug_selector(|| "command-palette".into())
                .w_full()
                .max_w(px(560.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .overflow_hidden()
                        .child(view),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_setup_searches_by_ssh_and_windows_wsl() {
        let keywords = setup_keywords();
        assert!(keywords.contains(&"ssh"));
        assert_eq!(keywords.contains(&"wsl"), cfg!(windows));
        let commands: Vec<_> = command_items(Snapshot::default())
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        assert_eq!(commands.first(), Some(&CommandId::ServerSetup));
    }

    #[test]
    fn every_command_has_a_stable_position() {
        let commands: Vec<_> = command_items(Snapshot::default())
            .into_iter()
            .map(|(command, _)| command)
            .collect();
        for (row, command) in commands.iter().enumerate() {
            assert_eq!(command_at(&commands, IndexPath::new(row)), Some(*command));
        }
        assert_eq!(
            command_at(&commands, IndexPath::new(commands.len())),
            None,
            "unknown rows run nothing"
        );
        assert_eq!(
            command_at(&commands, IndexPath::new(0).section(1)),
            None,
            "other sections run nothing"
        );
    }

    #[test]
    fn bound_commands_display_platform_shortcuts() {
        assert_eq!(shortcut(CommandId::OpenComposer), Some("C"));
        assert_eq!(
            shortcut(CommandId::FocusFileSearch),
            Some(if cfg!(target_os = "macos") {
                "⌘F"
            } else {
                "Ctrl+F"
            })
        );
        assert_eq!(
            shortcut(CommandId::SearchDiff),
            Some(if cfg!(target_os = "macos") {
                "⌘⇧F"
            } else {
                "Ctrl+Shift+F"
            })
        );
    }
}
