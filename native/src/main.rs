#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod composer;
#[path = "delivery/preview.rs"]
mod delivery;
mod hover;
mod keys;
mod menus;
mod palette;
mod probe;
mod review_pane;
#[cfg(all(test, target_os = "macos"))]
mod screenshots;
mod search;
mod setup;
mod stream;

use composer::{Composer, ComposerEvent, Mode as ComposerMode};
use diff_tool_native::{
    api::{Connection, SelectedSession},
    highlight::{self, Highlights},
    hunk_context::{self, HunkKey},
    notes_ui::{self, NoteCardProps, NoteLayout},
    paint,
    review::draft::{DraftError, DraftModel, SaveOutcome, SaveState},
    review::markers::resolve_in_diff,
    review::poll::{
        Completion, ConnectionId, PollCadence, PollScheduler, PollScope, ReadOutcome, ReadRequest,
        ReadResource,
    },
    rows::{self, Row},
    selection::{self, Position, Selection},
    state::{self, UiState},
    ui,
    wire::{
        AnchorSide, BootstrapResponse, CreateNoteRequest, DiffResponse, DiffSource, Note, NoteMode,
        NoteStatus, RefKind, RefSuggestion, Turn, TurnStatus, UpdateNoteRequest, Worktree,
    },
};

use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Render, Styled, Subscription, Task,
    Window, WindowBounds, WindowOptions, div, list, prelude::*, px, size,
};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Sizable as _, ThemeStyled as _,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    label::Label,
    popover::Popover,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    future::{Future, poll_fn},
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::Poll,
    time::{Duration, Instant},
};
use stream::Stream;

// ---------------------------------------------------------------------------
// Real (read-only) review
// ---------------------------------------------------------------------------

use keys::DIFF_CONTEXT;

// Match a typical unwrapped code row; GPUI replaces each hint as it lays out that row.
fn code_list(count: usize) -> ListState {
    ListState::new(count, ListAlignment::Top, px(240.))
        .with_uniform_item_height(paint::line_height())
}

fn keep_scrollbar_height_hints(list: &ListState) -> impl IntoElement + use<> {
    let list = list.clone();
    let previous_width = list.viewport_bounds().size.width;
    // GPUI clears all hints in list prepaint on the first layout and on width changes.
    // Restore them after the list lays out, before the scrollbar reads its range.
    gpui::canvas(
        move |_, _, _| {
            if list.viewport_bounds().size.width != previous_width {
                list.with_uniform_item_height(paint::line_height());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size(px(0.))
}

const NOTES_POLL_INTERVAL: Duration = Duration::from_secs(4);
const NOTES_POLL_MAX_BACKOFF: Duration = Duration::from_secs(30);
const DIFF_POLL_INTERVAL: Duration = Duration::from_secs(5);
const DIFF_POLL_MAX_BACKOFF: Duration = Duration::from_secs(30);

struct PreIndexedRows {
    split: bool,
    single_file: bool,
    selected_file: usize,
    rows: Vec<Row>,
}

enum ScrollAfterIndex {
    PreserveAnchor {
        anchor: ListOffset,
        old_row: Option<Row>,
        side: Option<rows::AnchorSide>,
        origin: Option<rows::AnchorSide>,
    },
    /// Keep the top row on the same source line after selective context
    /// changes shifted line indexes inside one or more hunks.
    Remap {
        anchor: ListOffset,
        old_diff: Arc<DiffResponse>,
        old_row: Option<Row>,
        origin: Option<rows::AnchorSide>,
    },
    Top,
    FileTop(usize),
    Hunk(usize, usize),
    Answer(Position),
    None,
}

struct Loaded {
    bootstrap: BootstrapResponse,
    /// Diff currently painted: the global-context base diff with any
    /// selectively expanded hunks spliced in.
    diff: Arc<DiffResponse>,
    /// Canonical diff returned for the active global context.
    base_diff: Arc<DiffResponse>,
    /// Cached 20-context response for the same review snapshot, used by
    /// selective hunk expansion and by restoring expansions after a global
    /// context round trip.
    context20: Option<Arc<DiffResponse>>,
    /// Hunks displayed with 20 context lines instead of the global 3.
    expanded_hunks: BTreeSet<HunkKey>,
    rows: Rc<Vec<Row>>,
    rows_split: bool,
    list: ListState,
    file_list: ListState,
    /// Visible file-list positions mapped to indexes in `diff.files`.
    file_map: Rc<Vec<usize>>,
    selected_file: usize,
    reviewed: Vec<String>,
    highlights: Rc<Highlights>,
    /// How the split replacement pair at the top of the viewport maps back
    /// to the unified view: the pair row and the side that keeps the anchor.
    /// One split pair stands for two unified rows, so the side must be
    /// remembered across the toggle. The pin stays until another pair is
    /// anchored, so returning to the same pair keeps its side; any other pair
    /// falls back to the old-text row.
    anchor_side: Option<(Row, rows::AnchorSide)>,
    worktree_base: Option<String>,
    comparison_turn: Option<String>,
}

impl Loaded {
    fn answer_scope(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        self.bootstrap.repo.path.hash(&mut hash);
        format!("{:016x}", hash.finish())
    }

    fn hidden<'a>(&self, store: &'a UiState) -> Option<&'a std::collections::HashSet<String>> {
        store.hidden_answers.get(&self.answer_scope())
    }
    fn capture_scroll_anchor(&self) -> ScrollAfterIndex {
        let anchor = self.list.logical_scroll_top();
        let old_row = self.rows.get(anchor.item_ix).copied();
        let side = pair_anchor_side(old_row.as_ref(), self.anchor_side);
        let origin = old_row.and_then(|row| anchor_side_of(&row)).or(side);
        ScrollAfterIndex::PreserveAnchor {
            anchor,
            old_row,
            side,
            origin,
        }
    }
}

fn is_dark(appearance: gpui::WindowAppearance) -> bool {
    matches!(
        appearance,
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoteActionKind {
    Sending,
    Deleting,
    Cancelling,
    UndoingDelete,
}

fn note_has_session(note: &Note) -> bool {
    note.session_id
        .as_deref()
        .is_some_and(|session| !session.is_empty())
}

/// A row that shows only one diff side pins that side of the pair it becomes.
fn anchor_side_of(row: &Row) -> Option<rows::AnchorSide> {
    match row {
        Row::Line {
            left: Some(_),
            right: None,
            ..
        } => Some(rows::AnchorSide::Left),
        Row::Line {
            left: None,
            right: Some(_),
            ..
        } => Some(rows::AnchorSide::Right),
        _ => None,
    }
}

/// Side that keeps the viewport anchor when a split pair separates back into
/// unified rows. Only the remembered pair itself keeps its side; any other
/// pair keeps the old-text (top) row.
fn pair_anchor_side(
    row: Option<&Row>,
    pinned: Option<(Row, rows::AnchorSide)>,
) -> Option<rows::AnchorSide> {
    let row = row?;
    if !row.replacement_pair() {
        return None;
    }
    pinned
        .filter(|(pinned_row, _)| pinned_row == row)
        .map(|(_, side)| side)
}

#[derive(Debug, PartialEq)]
enum Phase {
    Link,
    Loading,
    Loaded,
    Failed(String),
}

#[derive(Clone)]
enum ComposerAnchorTarget {
    Position(Position),
    DetachedNote(String),
}

struct EditingDraft {
    id: String,
    original_body: String,
    original_mode: NoteMode,
}

struct ComposerSession {
    entity: Entity<Composer>,
    _subscription: Subscription,
    target: ComposerAnchorTarget,
    editing: Option<EditingDraft>,
}

enum PendingDraftAction {
    SwitchTo {
        source: DiffSource,
        target: Option<String>,
        base: Option<String>,
        turn_id: Option<String>,
        dark: bool,
    },
    SwitchWorktree {
        worktree: Option<String>,
        dark: bool,
    },
    OpenNew {
        selection: Selection,
        target_pos: Position,
    },
    EditNote(Box<Note>),
}

struct Review {
    bench: Option<BenchState>,
    measurement: Option<probe::Observation>,
    link: Entity<InputState>,
    setup: Entity<setup::Setup>,
    setup_open: bool,
    palette: Entity<palette::Palette>,
    palette_open: bool,
    hunk_target: Option<(usize, usize)>,
    phase: Phase,
    loaded: Option<Loaded>,
    connection: Option<Connection>,
    split: bool,
    single_file: bool,
    rail_collapsed: Option<bool>,
    resizing_rail: bool,
    scroll_x: f32,
    recolor_task: Option<Task<()>>,
    generation: u64,
    load_task: Option<Task<()>>,
    layout_generation: u64,
    layout_task: Option<Task<()>>,
    switching: bool,
    switch_error: Option<String>,
    context_generation: u64,
    hunk_context_task: Option<Task<()>>,
    context_highlight_task: Option<Task<()>>,
    hunk_context_pending: Option<(usize, usize)>,
    worktrees: Option<Vec<Worktree>>,
    worktrees_loading: bool,
    show_worktrees: bool,
    compare_open: bool,
    compare_source: Option<DiffSource>,
    comparison_drafts: Vec<(DiffSource, gpui::SharedString, gpui::SharedString)>,
    picking_ref: Option<CompareRole>,
    worktree_error: Option<String>,
    worktree_generation: u64,
    worktree_task: Option<Task<()>>,
    turns_task: Option<Task<()>>,
    turns_error: Option<String>,
    diff_focus: gpui::FocusHandle,
    selection: Option<Selection>,
    keyboard_cursor: Option<Position>,
    docs: hover::Docs,
    pending_focus_diff: bool,
    ref_input: Entity<InputState>,
    ref_results: Vec<RefSuggestion>,
    ref_searching: bool,
    ref_generation: u64,
    ref_task: Option<Task<()>>,
    ref_query: Option<String>,
    ref_error: Option<String>,
    target_input: Entity<InputState>,
    base_input: Entity<InputState>,
    search: search::Search,
    search_input: Entity<InputState>,
    file_filter: Entity<InputState>,
    file_query: String,
    selected_session: SelectedSession,
    pending_session: Option<SelectedSession>,
    notes: Vec<Note>,
    pane: review_pane::Pane,
    answer_id: Option<String>,
    notes_generation: u64,
    notes_task: Option<Task<()>>,
    notes_error: Option<String>,
    notes_error_from_load: bool,
    delivery: Option<delivery::Tray>,
    notes_notice: Option<String>,
    copy_drafts_task: Option<Task<()>>,
    note_action_busy: Option<(String, NoteActionKind)>,
    pending_composer_send: bool,
    draft_model: DraftModel,
    composer: Option<ComposerSession>,
    pending_action: Option<PendingDraftAction>,
    pending_focus_composer: bool,
    connection_id: u64,
    last_dark: bool,
    poll_clock_offset: Rc<Cell<Duration>>,
    poll_scheduler: PollScheduler<Box<dyn Fn() -> Instant>>,
    poll_timer_task: Option<Task<()>>,
    poll_notes_task: Option<Task<()>>,
    poll_diff_task: Option<Task<()>>,
    poll_notes_error: Option<String>,
    poll_diff_error: Option<String>,
    store: UiState,
    state_file: Option<PathBuf>,
    state_warning: Option<&'static str>,
    state_saves: StateSaves,
}

#[derive(Default)]
struct SaveQueue {
    running: bool,
    pending: Option<(PathBuf, UiState)>,
}

impl SaveQueue {
    fn drain(queue: &Mutex<Self>, mut write: impl FnMut(&Path, &UiState) -> bool) -> bool {
        let mut failed = false;
        loop {
            let (path, store) = {
                let mut queue = queue.lock().expect("save queue lock poisoned");
                let Some(pending) = queue.pending.take() else {
                    queue.running = false;
                    return failed;
                };
                pending
            };
            failed = write(&path, &store);
        }
    }
}

// Only the UI polls this task during normal use. Quit takes the task handle
// and waits for the background writer without depending on a window or view.
type SaveTask = Rc<RefCell<Option<Task<bool>>>>;

struct StateSaves {
    queue: Arc<Mutex<SaveQueue>>,
    latest: Rc<RefCell<Option<SaveTask>>>,
}

impl StateSaves {
    fn new(cx: &App) -> Self {
        let latest: Rc<RefCell<Option<SaveTask>>> = Rc::default();
        let quit_task = Rc::clone(&latest);
        cx.on_app_quit(move |_| {
            let task = quit_task
                .borrow_mut()
                .take()
                .and_then(|task| task.borrow_mut().take());
            async move {
                if let Some(task) = task {
                    task.await;
                }
            }
        })
        .detach();
        Self {
            queue: Arc::default(),
            latest,
        }
    }

    fn save(&self, path: PathBuf, store: UiState, cx: &Context<Review>) {
        let mut queue = self.queue.lock().expect("save queue lock poisoned");
        queue.pending = Some((path, store));
        if queue.running {
            return;
        }
        queue.running = true;
        drop(queue);

        let queue = Arc::clone(&self.queue);
        let writer = cx.background_executor().spawn(async move {
            SaveQueue::drain(&queue, |path, store| state::save_to(path, store).is_err())
        });
        let task = Rc::new(RefCell::new(Some(writer)));
        *self.latest.borrow_mut() = Some(Rc::clone(&task));
        let latest = Rc::clone(&self.latest);
        cx.spawn(async move |this, cx| {
            let result = poll_fn(|cx| {
                let mut handle = task.borrow_mut();
                let Some(writer) = handle.as_mut() else {
                    return Poll::Ready(None); // The quit hook took over.
                };
                let result = std::task::ready!(Pin::new(writer).poll(cx));
                handle.take();
                Poll::Ready(Some(result))
            }).await;
            let Some(failed) = result else { return };
            if latest.borrow().as_ref().is_some_and(|current| Rc::ptr_eq(current, &task)) {
                let _ = this.update(cx, |view, cx| {
                    view.state_warning = failed.then_some(
                        "Could not save settings or reviewed marks. Changes are only in this window.",
                    );
                    cx.notify();
                });
            }
        }).detach();
    }
}

// The server's live-worktree id follows the requested base name. Keep old keys
// on disk but never apply them to an unproven snapshot. Pinned sources retain
// their service keys. Live keys cover the tree (fingerprinted so settings
// never record filesystem paths), the resolved base, the snapshot and the
// revision, so marks follow the same content and never another tree. The
// prefix cannot collide with the service's hex ids.
fn reviewed_key(diff: &DiffResponse, tree: &str) -> String {
    if diff.source != DiffSource::Worktree {
        return diff.id.clone();
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    tree.hash(&mut hasher);
    format!(
        "worktree-v1:{:016x}:{}",
        hasher.finish(),
        serde_json::json!([diff.base, diff.target, diff.revision])
    )
}

// Compare the actual patches on a live refresh. File IDs alone identify paths,
// and binary files without text do not give us enough evidence to carry a mark.
fn unchanged_reviewed_files(
    old: &DiffResponse,
    new: &DiffResponse,
    reviewed: &[String],
) -> Vec<String> {
    if old.id != new.id || old.base != new.base || reviewed.is_empty() {
        return Vec::new();
    }
    let old_files: std::collections::HashMap<_, _> =
        old.files.iter().map(|file| (&file.id, file)).collect();
    let marks: std::collections::HashSet<_> = reviewed.iter().collect();
    new.files
        .iter()
        .filter(|file| {
            marks.contains(&file.id)
                && !file.hunks.is_empty()
                && old_files.get(&file.id) == Some(file)
        })
        .map(|file| file.id.clone())
        .collect()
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
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.search_refs(window, cx),
                InputEvent::Change
                    if this.ref_query.as_deref()
                        != Some(this.ref_input.read(cx).value().trim()) =>
                {
                    this.reset_refs();
                    if this.picking_ref.is_some() {
                        let generation = this.ref_generation;
                        this.ref_task = Some(cx.spawn_in(window, async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(150))
                                .await;
                            let _ = this.update_in(cx, |view, window, cx| {
                                if view.ref_generation == generation {
                                    view.search_refs(window, cx);
                                }
                            });
                        }));
                    }
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        let target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Current revision (HEAD)"));
        let base_input = cx.new(|cx| InputState::new(window, cx).placeholder("Use default"));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in files…"));
        cx.subscribe_in(
            &search_input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.update_search_query(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.step_search(false, cx),
                _ => {}
            },
        )
        .detach();
        let file_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find a file…"));
        cx.subscribe_in(
            &file_filter,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_file_filter(cx);
                }
            },
        )
        .detach();
        if bench.is_none() {
            link.focus_handle(cx).focus(window, cx);
        }
        keys::init(cx);
        composer::init(cx);
        let (state_file, store, state_warning) = match state::state_path() {
            Some(path) => match state::try_load_from(&path) {
                Ok(store) => (Some(path), store, None),
                Err(_) => (
                    None,
                    UiState::default(),
                    Some(
                        "Could not read settings. Changes will stay in this window to protect the original file.",
                    ),
                ),
            },
            None => (
                None,
                UiState::default(),
                Some("Settings folder unavailable. Changes will stay in this window."),
            ),
        };
        let split = bench.is_none() && store.split;
        let single_file = bench.is_none() && store.single_file;
        let diff_focus = cx.focus_handle();
        menus::set_theme(window.appearance().into(), window, cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            menus::set_theme(window.appearance().into(), window, cx);
            cx.notify();
        })
        .detach();
        let last_dark = is_dark(window.appearance());
        let poll_clock_offset = Rc::new(Cell::new(Duration::ZERO));
        let clock_offset = Rc::clone(&poll_clock_offset);
        let poll_clock: Box<dyn Fn() -> Instant> =
            Box::new(move || Instant::now() + clock_offset.get());
        let poll_scheduler = PollScheduler::new(
            poll_clock,
            PollCadence::new(NOTES_POLL_INTERVAL, NOTES_POLL_MAX_BACKOFF)
                .expect("valid notes poll cadence"),
            PollCadence::new(DIFF_POLL_INTERVAL, DIFF_POLL_MAX_BACKOFF)
                .expect("valid diff poll cadence"),
        );
        Self {
            bench,
            measurement: None,
            link,
            setup: cx.new(|cx| setup::Setup::new(window, cx)),
            setup_open: false,
            palette: cx.new(|cx| palette::Palette::new(window, cx)),
            palette_open: false,
            hunk_target: None,
            phase: Phase::Link,
            loaded: None,
            connection: None,
            split,
            single_file,
            rail_collapsed: None,
            resizing_rail: false,
            scroll_x: 0.,
            recolor_task: None,
            generation: 0,
            load_task: None,
            layout_generation: 0,
            layout_task: None,
            switching: false,
            switch_error: None,
            context_generation: 0,
            hunk_context_task: None,
            context_highlight_task: None,
            hunk_context_pending: None,
            worktrees: None,
            worktrees_loading: false,
            show_worktrees: false,
            compare_open: false,
            compare_source: None,
            comparison_drafts: Vec::new(),
            picking_ref: None,
            worktree_error: None,
            worktree_generation: 0,
            worktree_task: None,
            turns_task: None,
            turns_error: None,
            diff_focus,
            selection: None,
            keyboard_cursor: None,
            docs: hover::Docs::new(),
            pending_focus_diff: false,
            ref_input,
            ref_results: Vec::new(),
            ref_searching: false,
            ref_generation: 0,
            ref_task: None,
            ref_query: None,
            ref_error: None,
            target_input,
            base_input,
            search_input,
            search: Default::default(),
            file_filter,
            file_query: String::new(),
            selected_session: SelectedSession::Unselected,
            pending_session: None,
            notes: Vec::new(),
            pane: review_pane::Pane::default(),
            answer_id: None,
            notes_generation: 0,
            notes_task: None,
            notes_error: None,
            notes_error_from_load: false,
            delivery: None,
            notes_notice: None,
            copy_drafts_task: None,
            note_action_busy: None,
            pending_composer_send: false,
            draft_model: DraftModel::default(),
            composer: None,
            pending_action: None,
            pending_focus_composer: false,
            connection_id: 0,
            last_dark,
            poll_clock_offset,
            poll_scheduler,
            poll_timer_task: None,
            poll_notes_task: None,
            poll_diff_task: None,
            poll_notes_error: None,
            poll_diff_error: None,
            store,
            state_file,
            state_warning,
            state_saves: StateSaves::new(cx),
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == Phase::Loading {
            return;
        }
        let text = self.link.read(cx).value().trim().to_string();
        self.connect_link(text, window, cx);
    }

    fn connect_link(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_id += 1;
        self.generation += 1;
        let generation = self.generation;
        self.layout_generation += 1;
        self.layout_task = None;
        self.loaded = None;
        self.connection = None;
        self.selection = None;
        self.keyboard_cursor = None;
        self.switching = false;
        self.switch_error = None;
        self.pause_polling();
        self.reset_worktrees();
        self.reset_refs();
        self.reset_notes_and_draft();
        self.selected_session = SelectedSession::Unselected;
        self.pending_session = None;
        self.phase = Phase::Loading;
        let dark = is_dark(window.appearance());
        self.last_dark = dark;
        let split = self.split;
        let single_file = self.single_file;
        let mut timings = self.measurement.as_ref().map(|_| Default::default());
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let connection = Connection::parse(&text)?;
                    let stored = connection.clone();
                    let (bootstrap, diff) = connection.load_with_timings(timings.as_mut())?;
                    let highlights = highlight::compute(&diff, dark);
                    let indexed = rows::index_view(&diff, split, single_file.then_some(0));
                    Ok::<_, String>((
                        stored,
                        timings,
                        bootstrap,
                        diff,
                        highlights,
                        PreIndexedRows {
                            split,
                            single_file,
                            selected_file: 0,
                            rows: indexed,
                        },
                    ))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return; // Superseded by a newer connect or a disconnect.
                }
                view.layout_generation += 1;
                view.layout_task = None;
                match result {
                    Ok((stored, timings, bootstrap, diff, highlights, preindexed)) => {
                        if let Some(probe) = &mut view.measurement {
                            probe.timings = timings;
                        }
                        view.selected_session = stored.default_session(&bootstrap);
                        let tree = stored.selected_worktree().unwrap_or(&bootstrap.repo.path);
                        let key = reviewed_key(&diff, tree);
                        let review_id = diff.id.clone();
                        let (worktree_base, comparison_turn) =
                            stored.initial_comparison(&bootstrap);
                        view.connection = Some(stored);
                        let selected_file = 0;
                        let matches_layout = preindexed.split == view.split
                            && preindexed.single_file == view.single_file
                            && preindexed.selected_file == selected_file;
                        let (indexed, rows_split) = if matches_layout {
                            (preindexed.rows, preindexed.split)
                        } else {
                            (Vec::new(), view.split)
                        };
                        let count = indexed.len();
                        let file_map = Rc::new(filtered_file_indexes(&diff, &view.file_query));
                        let files = file_map.len();
                        let reviewed = view.store.reviewed.get(&key).cloned().unwrap_or_default();
                        view.selection = None;
                        view.keyboard_cursor = None;
                        view.pending_focus_diff = true;
                        let diff = Arc::new(diff);
                        view.loaded = Some(Loaded {
                            bootstrap,
                            base_diff: diff.clone(),
                            diff,
                            context20: None,
                            expanded_hunks: BTreeSet::new(),
                            rows: Rc::new(indexed),
                            rows_split,
                            list: code_list(count),
                            file_list: ListState::new(files, ListAlignment::Top, px(30.)),
                            file_map,
                            selected_file,
                            reviewed,
                            highlights: Rc::new(highlights),
                            anchor_side: None,
                            worktree_base,
                            comparison_turn,
                        });
                        view.phase = Phase::Loaded;
                        if !matches_layout {
                            view.schedule_rows_index(ScrollAfterIndex::None, cx);
                        }
                        view.load_notes(review_id, cx);
                        view.sync_poll_scope(true, cx);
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
        if self.connection.is_none() || self.switching {
            return;
        }
        if self.composer_is_busy(cx) || self.note_action_busy.is_some() {
            self.pending_session = None;
            self.switch_error = Some("Wait for the note operation before switching.".into());
            cx.notify();
            return;
        }
        if !self.guard_dirty_before_action(
            PendingDraftAction::SwitchTo {
                source,
                target: target.clone(),
                base: base.clone(),
                turn_id: turn_id.clone(),
                dark,
            },
            cx,
        ) {
            return;
        }
        self.perform_switch_to(source, target, base, turn_id, dark, cx);
    }

    fn perform_switch_to(
        &mut self,
        source: DiffSource,
        target: Option<String>,
        base: Option<String>,
        turn_id: Option<String>,
        dark: bool,
        cx: &mut Context<Self>,
    ) {
        self.load_comparison(source, target, base, turn_id, dark, false, cx);
    }

    fn toggle_context(&mut self, cx: &mut Context<Self>) {
        if self.composer_is_busy(cx) || self.note_action_busy.is_some() {
            self.switch_error = Some("Wait for the note operation before changing context.".into());
            cx.notify();
            return;
        }
        let Some(loaded) = &self.loaded else { return };
        let source = loaded.diff.source;
        let target = matches!(source, DiffSource::Commit | DiffSource::Branch)
            .then(|| loaded.diff.target.clone());
        let base = match source {
            DiffSource::Branch => Some(loaded.diff.base.clone()),
            DiffSource::Commit if loaded.worktree_base.is_some() => Some(loaded.diff.base.clone()),
            _ => loaded.worktree_base.clone(),
        };
        self.load_comparison(
            source,
            target,
            base,
            loaded.comparison_turn.clone(),
            self.last_dark,
            true,
            cx,
        );
    }

    /// Toggle selective 20-line context for one hunk only. Other hunks keep
    /// their current lines, and review identity, markers and drafts stay put.
    fn toggle_hunk_context(&mut self, file: usize, hunk: usize, cx: &mut Context<Self>) {
        if self.switching || self.hunk_context_pending.is_some() {
            return;
        }
        if self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.expanded_context)
        {
            return;
        }
        if self.composer_is_busy(cx) || self.note_action_busy.is_some() {
            self.switch_error = Some("Wait for the note operation before changing context.".into());
            cx.notify();
            return;
        }
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let base_diff = loaded.base_diff.clone();
        let Some(file_entry) = base_diff.files.get(file) else {
            return;
        };
        let Some(hunk_entry) = file_entry.hunks.get(hunk) else {
            return;
        };
        let key = hunk_context::hunk_key(file_entry, hunk_entry);
        if loaded.expanded_hunks.contains(&key) {
            if let Some(loaded) = &mut self.loaded {
                loaded.expanded_hunks.remove(&key);
            }
            self.switch_error = None;
            self.rebuild_hunk_context(cx);
            return;
        }
        let cached_alt = loaded
            .context20
            .clone()
            .filter(|alt| context_alt_matches_base(alt, &base_diff));
        if cached_alt.is_some() {
            if let Some(loaded) = &mut self.loaded {
                loaded.expanded_hunks.insert(key);
            }
            self.switch_error = None;
            self.rebuild_hunk_context(cx);
            return;
        }
        let Some(mut connection) = self.connection.clone() else {
            return;
        };
        connection.expanded_context = true;
        let source = base_diff.source;
        let target = matches!(source, DiffSource::Commit | DiffSource::Branch)
            .then(|| base_diff.target.clone());
        let base = match source {
            DiffSource::Branch => Some(base_diff.base.clone()),
            DiffSource::Commit if loaded.worktree_base.is_some() => Some(base_diff.base.clone()),
            _ => loaded.worktree_base.clone(),
        };
        let turn_id = loaded.comparison_turn.clone();
        let review_id = base_diff.id.clone();
        let revision = base_diff.revision.clone();
        let context_generation = self.context_generation;
        self.switch_error = None;
        self.hunk_context_pending = Some((file, hunk));
        cx.notify();
        self.hunk_context_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    connection.load_diff(
                        source,
                        target.as_deref(),
                        base.as_deref(),
                        turn_id.as_deref(),
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.context_generation != context_generation
                    || view.hunk_context_pending != Some((file, hunk))
                {
                    return;
                }
                view.hunk_context_pending = None;
                view.hunk_context_task = None;
                match result {
                    Ok(alt) => {
                        let matches = view.loaded.as_ref().is_some_and(|loaded| {
                            loaded.base_diff.id == review_id
                                && loaded.base_diff.revision == revision
                                && loaded.base_diff.source == source
                        });
                        if !matches
                            || alt.id != review_id
                            || alt.revision != revision
                            || alt.source != source
                        {
                            view.switch_error =
                                Some("Comparison changed. Context was not updated.".into());
                            cx.notify();
                            return;
                        }
                        if let Some(loaded) = &mut view.loaded {
                            let current_key = loaded.base_diff.files.get(file).and_then(|entry| {
                                entry
                                    .hunks
                                    .get(hunk)
                                    .map(|block| hunk_context::hunk_key(entry, block))
                            });
                            loaded.context20 = Some(Arc::new(alt));
                            if let Some(current_key) = current_key {
                                loaded.expanded_hunks.insert(current_key);
                            }
                        }
                        view.rebuild_hunk_context(cx);
                    }
                    Err(message) => {
                        view.switch_error = Some(message);
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// Rebuild the painted diff from the canonical base diff, the cached
    /// expanded-context response and the selected hunk keys.
    fn rebuild_hunk_context(&mut self, cx: &mut Context<Self>) {
        self.docs.clear();
        self.layout_generation += 1;
        self.layout_task = None;
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let global_expanded = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.expanded_context);
        let base = loaded.base_diff.clone();
        let alt = loaded
            .context20
            .clone()
            .filter(|alt| context_alt_matches_base(alt, &base));
        let displayed = if global_expanded {
            (*base).clone()
        } else if !loaded.expanded_hunks.is_empty()
            && let Some(alt) = &alt
        {
            hunk_context::apply_expanded_hunks(
                &base,
                alt,
                &loaded.expanded_hunks,
                hunk_context::EXPANDED_CONTEXT,
            )
        } else {
            (*base).clone()
        };
        if displayed == *loaded.diff {
            cx.notify();
            return;
        }
        let old_diff = loaded.diff.clone();
        let old_anchor_side = loaded.anchor_side;
        let old_top = loaded.list.logical_scroll_top();
        let old_row = loaded.rows.get(old_top.item_ix).copied();
        let old_side = pair_anchor_side(old_row.as_ref(), old_anchor_side);
        let old_origin = old_row.and_then(|row| anchor_side_of(&row)).or(old_side);
        let split = self.split;
        let only_file = self.single_file.then_some(loaded.selected_file);
        let new_rows = rows::index_view(&displayed, split, only_file);
        let target_ix = old_row.and_then(|old| {
            remap_context_scroll_row(&old_diff, old, old_origin, &displayed, &new_rows)
        });
        let has_detached_composer = self.has_detached_new_composer();
        let layout = notes_ui::place_visible_notes(
            &self.notes,
            &displayed,
            &new_rows,
            loaded.hidden(&self.store),
        );
        let has_detached = !layout.detached.is_empty() || has_detached_composer;
        let count = new_rows.len() + usize::from(has_detached);
        let displayed = Arc::new(displayed);
        let pending_highlights = {
            let mut highlights = Highlights::default();
            highlights.dark = self.last_dark;
            highlights.longest_line = loaded.highlights.longest_line;
            highlights
        };
        if let Some(loaded) = &mut self.loaded {
            loaded.diff = displayed.clone();
            loaded.highlights = Rc::new(pending_highlights);
            loaded.anchor_side = None;
            loaded.rows = Rc::new(new_rows);
            loaded.rows_split = split;
            loaded
                .list
                .reset_with_uniform_height(count, paint::line_height());
            if let Some(ix) = target_ix
                && !loaded.rows.is_empty()
            {
                loaded.list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: old_top.offset_in_item,
                });
                if let Some(pair) = loaded.rows.get(ix)
                    && pair.replacement_pair()
                    && let Some(origin) = old_origin
                {
                    loaded.anchor_side = Some((*pair, origin));
                }
            }
        }
        self.spawn_highlight_refresh(displayed.clone(), cx);
        self.selection = remap_selection(self.selection, &old_diff, &displayed);
        self.keyboard_cursor = remap_position(self.keyboard_cursor, &old_diff, &displayed);
        self.resync_composer_target(&displayed);
        self.sync_composer_target(cx);
        cx.notify();
    }

    fn spawn_highlight_refresh(&mut self, diff: Arc<DiffResponse>, cx: &mut Context<Self>) {
        let dark = self.last_dark;
        self.context_highlight_task = Some(cx.spawn(async move |this, cx| {
            let source = diff.clone();
            let colors = cx
                .background_executor()
                .spawn(async move { highlight::compute(&source, dark) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(loaded) = &mut view.loaded
                    && Arc::ptr_eq(&loaded.diff, &diff)
                {
                    loaded.highlights = Rc::new(colors);
                    cx.notify();
                }
            });
        }));
    }

    fn resync_composer_target(&mut self, diff: &DiffResponse) {
        let Some(session) = &mut self.composer else {
            return;
        };
        if let Some(editing) = &session.editing {
            if let Some(note) = self.notes.iter().find(|n| n.id == editing.id) {
                session.target = if let Some(marker) = resolve_in_diff(&note.anchor, diff) {
                    ComposerAnchorTarget::Position(Position {
                        file: marker.file,
                        hunk: marker.hunk,
                        line: marker.end_row,
                        side: marker.side,
                    })
                } else {
                    ComposerAnchorTarget::DetachedNote(editing.id.clone())
                };
            }
        } else if let Some(content) = self.draft_model.content() {
            session.target = if let Some(marker) = resolve_in_diff(&content.anchor, diff) {
                ComposerAnchorTarget::Position(Position {
                    file: marker.file,
                    hunk: marker.hunk,
                    line: marker.end_row,
                    side: marker.side,
                })
            } else {
                ComposerAnchorTarget::DetachedNote(String::new())
            };
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn load_comparison(
        &mut self,
        source: DiffSource,
        target: Option<String>,
        base: Option<String>,
        turn_id: Option<String>,
        dark: bool,
        toggle_context: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut connection) = self.connection.clone() else {
            return;
        };
        if self.switching {
            return;
        }
        self.context_generation += 1;
        self.hunk_context_task = None;
        self.hunk_context_pending = None;
        connection.expanded_context ^= toggle_context;
        let expanded = connection.expanded_context;
        let comparison_turn = turn_id.clone();
        if !toggle_context {
            self.generation += 1;
            self.notes_generation += 1;
            self.notes_task = None;
        }
        let generation = self.generation;
        self.switching = true;
        self.switch_error = None;
        self.last_dark = dark;
        self.pause_polling();
        let split = self.split;
        let single_file = self.single_file;
        let worktree_base = base.clone();
        let previous_id = self
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.diff.files.get(loaded.selected_file))
            .map(|file| file.id.clone());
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
                    let highlights = highlight::compute(&diff, dark);
                    let selected_file = previous_id
                        .as_deref()
                        .and_then(|id| diff.files.iter().position(|file| file.id == id))
                        .unwrap_or(0);
                    let indexed =
                        rows::index_view(&diff, split, single_file.then_some(selected_file));
                    Ok::<_, String>((
                        diff,
                        highlights,
                        PreIndexedRows {
                            split,
                            single_file,
                            selected_file,
                            rows: indexed,
                        },
                    ))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.switching = false;
                match result {
                    Ok((mut diff, highlights, preindexed)) if toggle_context => {
                        if let Some(loaded) = &view.loaded
                            && loaded.diff.id == diff.id
                        {
                            diff.label = loaded.diff.label.clone();
                            if let Some(conn) = &mut view.connection {
                                conn.expanded_context = expanded;
                            }
                            view.apply_refreshed_worktree_diff(diff, highlights, preindexed, cx);
                        } else {
                            view.switch_error =
                                Some("Comparison changed. Context was not updated.".into());
                            view.sync_poll_scope(false, cx);
                        }
                    }
                    Ok((diff, highlights, preindexed)) => {
                        if let Some(session) = view.pending_session.take() {
                            view.selected_session = session;
                        }
                        if let Some(loaded) = &mut view.loaded {
                            loaded.worktree_base = worktree_base;
                            loaded.comparison_turn = comparison_turn;
                        }
                        view.apply_loaded_diff_with_rows(diff, highlights, Some(preindexed), cx);
                    }
                    Err(message) => {
                        view.pending_session = None;
                        view.switch_error = Some(message);
                        view.sync_poll_scope(false, cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Swap in a freshly loaded diff, keeping the review view alive.
    ///
    /// The previously selected file is followed across diffs when it still
    /// exists, and the row view is built from the layout, mode, reviewed
    /// markers and file filter that are current at completion, not from the
    /// values captured when the switch started.
    #[cfg_attr(not(test), allow(dead_code))]
    fn apply_loaded_diff(
        &mut self,
        diff: DiffResponse,
        highlights: Highlights,
        cx: &mut Context<Self>,
    ) {
        self.apply_loaded_diff_with_rows(diff, highlights, None, cx);
    }

    fn apply_loaded_diff_with_rows(
        &mut self,
        diff: DiffResponse,
        highlights: Highlights,
        preindexed: Option<PreIndexedRows>,
        cx: &mut Context<Self>,
    ) {
        self.layout_generation += 1;
        self.layout_task = None;
        self.selection = None;
        self.keyboard_cursor = None;
        self.hunk_target = None;
        self.reset_notes_and_draft();
        let previous_id = self
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.diff.files.get(loaded.selected_file))
            .map(|file| file.id.clone());
        let selected_file = previous_id
            .and_then(|id| diff.files.iter().position(|file| file.id == id))
            .unwrap_or(0);
        let preindexed = preindexed.filter(|pre| {
            pre.split == self.split
                && pre.single_file == self.single_file
                && pre.selected_file == selected_file
        });
        let needs_reindex = preindexed.is_none();
        let (indexed, rows_split) = match preindexed {
            Some(pre) => (pre.rows, pre.split),
            None => (Vec::new(), self.split),
        };
        let count = indexed.len();
        let file_map = Rc::new(filtered_file_indexes(&diff, &self.file_query));
        let files = file_map.len();
        if let Some(loaded) = &mut self.loaded {
            let tree = self
                .connection
                .as_ref()
                .and_then(Connection::selected_worktree)
                .unwrap_or(&loaded.bootstrap.repo.path);
            loaded.reviewed = self
                .store
                .reviewed
                .get(&reviewed_key(&diff, tree))
                .cloned()
                .unwrap_or_default();
            loaded.list = code_list(count);
            loaded.file_list = ListState::new(files, ListAlignment::Top, px(30.));
            loaded.file_map = file_map;
            loaded.selected_file = selected_file;
            loaded.rows = Rc::new(indexed);
            loaded.rows_split = rows_split;
            let global_expanded = self
                .connection
                .as_ref()
                .is_some_and(|connection| connection.expanded_context);
            let diff = Arc::new(diff);
            loaded.context20 = global_expanded.then(|| diff.clone());
            loaded.expanded_hunks.clear();
            loaded.base_diff = diff.clone();
            loaded.diff = diff;
            loaded.highlights = Rc::new(highlights);
            loaded.anchor_side = None;
            let review_id = loaded.diff.id.clone();
            if needs_reindex {
                self.schedule_rows_index(ScrollAfterIndex::None, cx);
            }
            self.load_notes(review_id, cx);
            self.sync_poll_scope(true, cx);
        }
    }

    fn reset_worktrees(&mut self) {
        self.turns_task = None;
        self.turns_error = None;
        self.worktree_generation += 1;
        self.worktree_task = None;
        self.worktrees = None;
        self.worktrees_loading = false;
        self.worktree_error = None;
    }

    fn refresh_turns(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self
            .loaded
            .as_ref()
            .is_none_or(|loaded| self.on_linked_worktree(loaded))
        {
            return;
        }
        let generation = self.generation;
        self.turns_error = None;
        self.turns_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.refresh_turns() })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                let Some(loaded) = &mut view.loaded else {
                    return;
                };
                match result {
                    Ok(bootstrap) if bootstrap.repo.path == loaded.bootstrap.repo.path => {
                        loaded.bootstrap.turns = bootstrap.turns;
                        loaded.bootstrap.sessions = bootstrap.sessions;
                    }
                    Ok(_) => {
                        view.turns_error = Some("Repository changed. Reopen the review.".into())
                    }
                    Err(_) => {
                        view.turns_error =
                            Some("Could not refresh turns. Showing saved results.".into())
                    }
                }
                cx.notify();
            });
        }));
    }

    fn load_worktrees(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.worktrees_loading {
            return;
        }
        self.worktree_generation += 1;
        let generation = self.worktree_generation;
        self.worktrees_loading = true;
        self.worktree_error = None;
        cx.notify();
        self.worktree_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.worktrees() })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.worktree_generation != generation {
                    return;
                }
                view.worktrees_loading = false;
                match result {
                    Ok(found) => {
                        view.worktrees = Some(found.worktrees);
                        view.worktree_error = None;
                    }
                    Err(message) => view.worktree_error = Some(message),
                }
                cx.notify();
            });
        }));
    }

    fn switch_worktree(&mut self, worktree: Option<String>, dark: bool, cx: &mut Context<Self>) {
        if self.connection.is_none() || self.switching {
            return;
        }
        if self.composer_is_busy(cx) || self.note_action_busy.is_some() {
            self.switch_error = Some("Wait for the note operation before switching.".into());
            cx.notify();
            return;
        }
        if !self.guard_dirty_before_action(
            PendingDraftAction::SwitchWorktree {
                worktree: worktree.clone(),
                dark,
            },
            cx,
        ) {
            return;
        }
        self.perform_switch_worktree(worktree, dark, cx);
    }

    fn perform_switch_worktree(
        &mut self,
        worktree: Option<String>,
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
        self.notes_generation += 1;
        self.notes_task = None;
        self.switching = true;
        self.switch_error = None;
        self.last_dark = dark;
        self.pause_polling();
        let split = self.split;
        let single_file = self.single_file;
        let previous_id = self
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.diff.files.get(loaded.selected_file))
            .map(|file| file.id.clone());
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let candidate = connection.with_worktree(worktree.as_deref());
            let loader = candidate.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let diff = loader.load_diff(DiffSource::Worktree, None, None, None)?;
                    let highlights = highlight::compute(&diff, dark);
                    let selected_file = previous_id
                        .as_deref()
                        .and_then(|id| diff.files.iter().position(|file| file.id == id))
                        .unwrap_or(0);
                    let indexed =
                        rows::index_view(&diff, split, single_file.then_some(selected_file));
                    Ok::<_, String>((
                        diff,
                        highlights,
                        PreIndexedRows {
                            split,
                            single_file,
                            selected_file,
                            rows: indexed,
                        },
                    ))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.switching = false;
                match result {
                    Ok((diff, highlights, preindexed)) => {
                        view.connection = Some(candidate);
                        if let Some(loaded) = &mut view.loaded {
                            loaded.worktree_base = None;
                            loaded.comparison_turn = None;
                        }
                        view.apply_loaded_diff_with_rows(diff, highlights, Some(preindexed), cx);
                    }
                    Err(message) => {
                        view.switch_error = Some(message);
                        view.sync_poll_scope(false, cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn select_session(&mut self, session: SelectedSession, dark: bool, cx: &mut Context<Self>) {
        if self.switching || self.selected_session == session {
            return;
        }
        let on_turn = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.diff.source == DiffSource::Turn);
        let next_turn = if on_turn {
            let connection = self.connection.as_ref();
            let loaded = self.loaded.as_ref();
            match (connection, loaded) {
                (Some(connection), Some(loaded)) => connection
                    .timeline(&loaded.bootstrap, session.scope())
                    .first()
                    .map(|turn| turn.id.clone()),
                _ => None,
            }
        } else {
            None
        };
        if on_turn {
            self.pending_session = Some(session);
            match next_turn {
                Some(turn_id) => {
                    self.switch_to(DiffSource::Turn, None, None, Some(turn_id), dark, cx);
                }
                None => {
                    self.switch_to(DiffSource::Worktree, None, None, None, dark, cx);
                }
            }
        } else {
            self.selected_session = session;
            self.sync_composer_target(cx);
            cx.notify();
        }
    }

    fn timeline_turns<'a>(&self, loaded: &'a Loaded) -> Vec<&'a Turn> {
        let Some(connection) = self.connection.as_ref() else {
            return Vec::new();
        };
        connection.session_timeline(&loaded.bootstrap, self.selected_session.scope())
    }

    /// One session/target picker body, driven through the owning entity so it
    /// can render inside a popover as well as inline.
    fn timeline_element(
        &self,
        loaded: &Loaded,
        entity: &Entity<Self>,
        cx: &App,
    ) -> Option<gpui::AnyElement> {
        menus::sessions(self, loaded, entity, cx)
    }

    /// Apply the comparison chosen in the target and base inputs.
    ///
    /// Mirrors the browser's compare form and the server's diff semantics: the
    /// target ref applies to commit and branch sources only (the worktree is
    /// always compared against its live snapshot), the base ref is optional
    /// everywhere, and an empty field keeps the server's simple default (HEAD,
    /// parent commit, or the default-branch merge base). A failed load keeps
    /// the currently visible diff intact.
    fn apply_comparison(
        &mut self,
        source: DiffSource,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.input_value(&self.target_input, cx);
        let base = self.input_value(&self.base_input, cx);
        let dark = cx.theme().mode.is_dark();
        let (target, base) = if source == DiffSource::Worktree {
            (None, base)
        } else {
            (target, base)
        };
        self.switch_to(source, target, base, None, dark, cx);
    }

    fn set_comparison_ref(
        &mut self,
        role: CompareRole,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match role {
            CompareRole::Target => self
                .target_input
                .update(cx, |state, cx| state.set_value(value, window, cx)),
            CompareRole::Base => self
                .base_input
                .update(cx, |state, cx| state.set_value(value, window, cx)),
        }
        self.picking_ref = None;
        cx.notify();
    }

    fn input_value(&self, input: &Entity<InputState>, cx: &Context<Self>) -> Option<String> {
        let value = input.read(cx).value().trim().to_string();
        (!value.is_empty()).then_some(value)
    }

    fn reset_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compare_source = None;
        self.comparison_drafts.clear();
        self.picking_ref = None;
        self.compare_open = false;
        self.target_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.base_input
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    fn on_linked_worktree(&self, loaded: &Loaded) -> bool {
        self.connection
            .as_ref()
            .and_then(|connection| connection.selected_worktree())
            .is_some_and(|worktree| worktree != loaded.bootstrap.repo.path)
    }

    fn refresh_file_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.file_filter.read(cx).value().to_string();
        self.set_file_query(query, cx);
    }

    fn set_file_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.file_query = query;
        let query = self.file_query.clone();
        if let Some(loaded) = &mut self.loaded {
            let file_map = Rc::new(filtered_file_indexes(&loaded.diff, &query));
            loaded.file_list.reset(file_map.len());
            loaded.file_map = file_map;
        }
        cx.notify();
    }

    fn reset_refs(&mut self) {
        self.ref_generation += 1;
        self.ref_task = None;
        self.ref_searching = false;
        self.ref_query = None;
        self.ref_error = None;
        self.ref_results.clear();
    }

    fn search_refs(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let query = self.ref_input.read(cx).value().trim().to_string();
        self.reset_refs();
        self.ref_query = Some(query.clone());
        let generation = self.ref_generation;
        if query.encode_utf16().count() > 120 {
            self.ref_error = Some("Search must be at most 120 characters".into());
            cx.notify();
            return;
        }
        self.ref_searching = true;
        cx.notify();
        self.ref_task = Some(cx.spawn(async move |this, cx| {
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
                        view.ref_results = found.refs.into_iter().take(20).collect();
                    }
                    Err(message) => {
                        view.ref_error = Some(message);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.load_task = None;
        self.layout_generation += 1;
        self.layout_task = None;
        self.loaded = None;
        self.connection = None;
        self.selection = None;
        self.keyboard_cursor = None;
        self.setup_open = false;
        self.switching = false;
        self.switch_error = None;
        self.pause_polling();
        self.reset_worktrees();
        self.reset_refs();
        self.reset_notes_and_draft();
        self.selected_session = SelectedSession::Unselected;
        self.pending_session = None;
        self.reset_comparison(window, cx);
        self.search = Default::default();
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.file_query.clear();
        self.file_filter
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.ref_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.phase = Phase::Link;
        let link = self.link.clone();
        link.update(cx, |state, cx| state.set_value("", window, cx));
        link.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn rail_collapsed(&self, window: &Window) -> bool {
        self.rail_collapsed
            .unwrap_or(window.viewport_size().width < px(900.))
    }

    fn fit_rail(width: f32, viewport: f32) -> f32 {
        width.clamp(218., (viewport * 0.42).clamp(218., 620.))
    }

    fn toggle_rail(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.rail_collapsed = Some(!self.rail_collapsed(window));
        cx.notify();
    }

    fn finish_rail_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing_rail || self.pane.resizing {
            self.resizing_rail = false;
            self.pane.resizing = false;
            self.save_store(cx);
            cx.notify();
        }
    }

    fn schedule_rows_index(&mut self, scroll: ScrollAfterIndex, cx: &mut Context<Self>) {
        self.docs.clear();
        let Some(loaded) = &self.loaded else {
            return;
        };
        self.layout_generation += 1;
        let layout_gen = self.layout_generation;
        let load_gen = self.generation;
        let diff = loaded.diff.clone();
        let split = self.split;
        let only_file = self.single_file.then_some(loaded.selected_file);
        self.layout_task = Some(cx.spawn(async move |this, cx| {
            let new_rows = cx
                .background_executor()
                .spawn(async move { rows::index_view(&diff, split, only_file) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.layout_generation != layout_gen {
                    return;
                }
                view.layout_task = None;
                let has_detached_composer = view.has_detached_new_composer();
                let Some(loaded) = &mut view.loaded else {
                    return;
                };
                let layout = notes_ui::place_visible_notes(
                    &view.notes,
                    &loaded.diff,
                    &new_rows,
                    loaded.hidden(&view.store),
                );
                let has_detached = !layout.detached.is_empty() || has_detached_composer;
                let count = new_rows.len() + usize::from(has_detached);
                loaded
                    .list
                    .reset_with_uniform_height(count, paint::line_height());
                match scroll {
                    ScrollAfterIndex::PreserveAnchor {
                        anchor,
                        old_row,
                        side,
                        origin,
                    } => {
                        if let Some(old) = old_row
                            && let Some(ix) = rows::matching_row_side(&new_rows, old, side)
                            && !new_rows.is_empty()
                        {
                            loaded.list.scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: anchor.offset_in_item,
                            });
                            if let Some(pair) = new_rows.get(ix)
                                && pair.replacement_pair()
                                && let Some(origin) = origin
                            {
                                loaded.anchor_side = Some((*pair, origin));
                            }
                        }
                    }
                    ScrollAfterIndex::Remap {
                        anchor,
                        old_diff,
                        old_row,
                        origin,
                    } => {
                        if let Some(old) = old_row
                            && let Some(ix) = remap_context_scroll_row(
                                &old_diff,
                                old,
                                origin,
                                &loaded.diff,
                                &new_rows,
                            )
                        {
                            loaded.list.scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: anchor.offset_in_item,
                            });
                            if let Some(pair) = new_rows.get(ix)
                                && pair.replacement_pair()
                                && let Some(origin) = origin
                            {
                                loaded.anchor_side = Some((*pair, origin));
                            }
                        }
                    }
                    ScrollAfterIndex::Top => {
                        if !new_rows.is_empty() {
                            loaded.list.scroll_to(ListOffset {
                                item_ix: 0,
                                offset_in_item: px(0.),
                            });
                        }
                    }
                    ScrollAfterIndex::FileTop(file) => {
                        if let Some(ix) = rows::file_row(&new_rows, file) {
                            loaded.list.scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: px(0.),
                            });
                        }
                    }
                    ScrollAfterIndex::Hunk(file, hunk) => {
                        if let Some(item_ix) = new_rows
                            .iter()
                            .position(|row| *row == Row::Hunk { file, hunk })
                        {
                            loaded.list.scroll_to(ListOffset {
                                item_ix,
                                offset_in_item: px(0.),
                            });
                        }
                    }
                    ScrollAfterIndex::Answer(pos) => {
                        if let Some(item_ix) = row_for_position(&new_rows, pos) {
                            loaded.list.scroll_to(ListOffset {
                                item_ix,
                                offset_in_item: px(0.),
                            });
                        }
                    }
                    ScrollAfterIndex::None => {}
                }
                loaded.rows = Rc::new(new_rows);
                loaded.rows_split = split;
                cx.notify();
            });
        }));
    }

    fn toggle_layout(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        let scroll = loaded.capture_scroll_anchor();
        self.split = !self.split;
        self.scroll_x = 0.;
        if loaded.selected_file >= loaded.diff.files.len() {
            loaded.selected_file = 0;
        }
        self.store.split = self.split;
        self.save_store(cx);
        self.schedule_rows_index(scroll, cx);
        cx.notify();
    }

    fn toggle_file_mode(&mut self, cx: &mut Context<Self>) {
        self.set_single_file(!self.single_file, cx);
    }

    fn set_single_file(&mut self, single: bool, cx: &mut Context<Self>) {
        if self.single_file == single {
            return;
        }
        self.single_file = single;
        self.store.single_file = single;
        self.save_store(cx);
        let mut file_changed = false;
        let mut scroll = None;
        if let Some(loaded) = &mut self.loaded {
            let previous_file = loaded.selected_file;
            let files = loaded.diff.files.len();
            if loaded.selected_file >= files {
                loaded.selected_file = 0;
            }
            let anchor = loaded.capture_scroll_anchor();
            if single
                && let ScrollAfterIndex::PreserveAnchor {
                    old_row: Some(row), ..
                } = anchor
                && row.file() < files
            {
                loaded.selected_file = row.file();
            }
            file_changed = loaded.selected_file != previous_file;
            scroll = Some(anchor);
        }
        if file_changed {
            self.selection = None;
            self.keyboard_cursor = None;
        }
        if let Some(scroll) = scroll {
            self.schedule_rows_index(scroll, cx);
        }
        cx.notify();
    }

    fn save_store(&self, cx: &Context<Self>) {
        if let Some(path) = &self.state_file {
            self.state_saves.save(path.clone(), self.store.clone(), cx);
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
        let tree = self
            .connection
            .as_ref()
            .and_then(Connection::selected_worktree)
            .unwrap_or(&loaded.bootstrap.repo.path);
        self.store
            .reviewed
            .insert(reviewed_key(&loaded.diff, tree), loaded.reviewed.clone());
        self.save_store(cx);
        cx.notify();
    }

    fn select_at(&mut self, position: Position, extend: bool, cx: &mut Context<Self>) {
        self.docs.clear();
        let Some(diff) = self.loaded.as_ref().map(|loaded| loaded.diff.clone()) else {
            return;
        };
        let Some(position) = Position::for_line(
            &diff,
            position.file,
            position.hunk,
            position.line,
            position.side,
        ) else {
            return;
        };
        let selection = if extend {
            match self.selection {
                Some(current) => {
                    let Some(extended) = current.extend(position) else {
                        return;
                    };
                    if extended.anchor_to(&diff).is_none() {
                        return;
                    }
                    extended
                }
                None => Selection::single(position),
            }
        } else {
            Selection::single(position)
        };
        self.keyboard_cursor = Some(position);
        if self.selection != Some(selection) {
            self.selection = Some(selection);
            cx.notify();
        }
    }

    fn selection_text(&self) -> Option<String> {
        let loaded = self.loaded.as_ref()?;
        self.selection?.anchor_to(&loaded.diff)?.original_text
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selection_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette
            .update(cx, |palette, cx| palette.reset(window, cx));
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        self.palette_open = false;
        if self.bench.is_none() {
            if self.phase == Phase::Loaded && self.loaded.is_some() {
                self.diff_focus.focus(window, cx);
            } else {
                self.link.focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open {
            self.close_palette(window, cx);
        } else {
            self.open_palette(window, cx);
        }
    }

    fn on_toggle_palette(
        &mut self,
        _: &keys::TogglePalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette(window, cx);
    }

    fn on_dismiss_palette(
        &mut self,
        _: &keys::DismissPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(window, cx);
    }

    fn on_close_window(
        &mut self,
        _: &keys::CloseWindow,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.remove_window();
    }

    fn on_quit(&mut self, _: &keys::Quit, _: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }

    fn palette_snapshot(&self, cx: &App) -> palette::Snapshot {
        let hidden = self.loaded.as_ref().and_then(|l| l.hidden(&self.store));
        palette::Snapshot {
            can_clear: self
                .notes
                .iter()
                .any(|n| notes_ui::is_resolved(n) && !notes_ui::is_hidden(n, hidden)),
            can_restore: hidden.is_some_and(|ids| !ids.is_empty()),
            has_review: self.phase == Phase::Loaded && self.loaded.is_some(),
            split: self.split,
            single_file: self.single_file,
            wrap: self.store.wrap,
            expanded_context: self
                .connection
                .as_ref()
                .is_some_and(|connection| connection.expanded_context),
            dark: cx.theme().mode.is_dark(),
            can_copy: self.selection_text().is_some(),
            composer_open: self.composer.is_some(),
            setup_open: self.setup_open,
        }
    }

    fn run_palette_command(
        &mut self,
        command: palette::CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(window, cx);
        match command {
            palette::CommandId::ServerSetup => {
                self.setup_open = true;
                self.setup
                    .update(cx, |setup, cx| setup.focus_target(window, cx));
            }
            palette::CommandId::SearchDiff => self.open_search(&keys::SearchDiff, window, cx),
            palette::CommandId::ClearAnswers => self.set_answers_hidden(true, cx),
            palette::CommandId::RestoreAnswers => self.set_answers_hidden(false, cx),
            palette::CommandId::FocusFileSearch => {
                self.on_focus_file_search(&keys::FocusFileSearch, window, cx);
            }
            palette::CommandId::OpenComposer => {
                self.on_open_composer(&keys::OpenComposer, window, cx);
            }
            palette::CommandId::CopySelection => {
                self.copy_selection(cx);
            }
            palette::CommandId::ChangeComparison => {
                if self.loaded.is_some() {
                    self.show_worktrees = false;
                    self.picking_ref = None;
                    self.compare_open = true;
                }
            }
            palette::CommandId::NextFile => self.next_file(cx),
            palette::CommandId::PreviousFile => self.previous_file(cx),
            palette::CommandId::NextHunk => self.next_hunk(cx),
            palette::CommandId::PreviousHunk => self.previous_hunk(cx),
            palette::CommandId::NextSymbol => self.keyboard_symbol(false, cx),
            palette::CommandId::PreviousSymbol => self.keyboard_symbol(true, cx),
            palette::CommandId::ToggleLayout => self.toggle_layout(cx),
            palette::CommandId::ToggleFileMode => self.toggle_file_mode(cx),
            palette::CommandId::ToggleWrap => {
                self.store.wrap = !self.store.wrap;
                self.scroll_x = 0.;
                if let Some(loaded) = &self.loaded {
                    loaded.list.remeasure();
                }
                self.save_store(cx);
            }
            palette::CommandId::ToggleContext => self.toggle_context(cx),
            palette::CommandId::ToggleTheme => {
                let mode = if cx.theme().mode.is_dark() {
                    gpui_kit::component::ThemeMode::Light
                } else {
                    gpui_kit::component::ThemeMode::Dark
                };
                menus::set_theme(mode, window, cx);
            }
            palette::CommandId::Disconnect => self.disconnect(window, cx),
        }
        cx.notify();
    }

    fn render_palette(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let snapshot = self.palette_snapshot(cx);
        let weak = cx.weak_entity();
        let run_weak = weak.clone();
        let run: palette::RunCallback = Rc::new(move |command, window, cx| {
            if let Some(entity) = run_weak.upgrade() {
                entity.update(cx, |view, cx| {
                    view.run_palette_command(command, window, cx);
                });
            }
        });
        let close: palette::CloseCallback = Rc::new(move |window, cx| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |view, cx| view.close_palette(window, cx));
            }
        });
        palette::render(&self.palette, snapshot, close, run, cx)
    }

    fn on_copy_selection(
        &mut self,
        _: &keys::CopySelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_selection(cx);
    }

    fn on_focus_file_search(
        &mut self,
        _: &keys::FocusFileSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.phase != Phase::Loaded || self.loaded.is_none() {
            return;
        }
        self.pane.open = false;
        if self.rail_collapsed(window) {
            self.rail_collapsed = Some(false);
            cx.notify();
        }
        self.file_filter.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Escape returns focus from the file filter, cancels the inline composer,
    /// or clears the selection in the diff view.
    fn on_return_to_diff(
        &mut self,
        _: &keys::ReturnToDiff,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.docs.clear() {
            cx.notify();
            return;
        }
        if self.pane.open && self.composer.is_none() && !self.search.open {
            self.toggle_review_pane(window, cx);
            return;
        }
        if self.phase != Phase::Loaded || self.loaded.is_none() {
            return;
        }
        if self.search.open
            && self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            self.close_search(window, cx);
            return;
        }
        if self
            .file_filter
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.diff_focus.focus(window, cx);
            return;
        }
        if let Some(composer) = &self.composer
            && composer.entity.read(cx).has_focus(window, cx)
        {
            if composer.entity.read(cx).confirm_discard() {
                let entity = composer.entity.clone();
                entity.update(cx, |c, cx| {
                    c.set_confirm_discard(false, cx);
                    c.focus_input(window, cx);
                });
                self.pending_action = None;
                self.remeasure_composer_row();
                cx.notify();
            } else {
                self.cancel_composer(window, cx);
            }
            return;
        }
        if !self.diff_focus.is_focused(window) {
            if self.composer.is_none() {
                self.diff_focus.focus(window, cx);
                cx.notify();
            }
            return;
        }
        if self.selection.take().is_some() {
            cx.notify();
        }
    }

    fn on_open_composer(
        &mut self,
        _: &keys::OpenComposer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.phase != Phase::Loaded || self.composer.is_some() {
            return;
        }
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let diff = loaded.diff.clone();
        let selection = if let Some(selection) = self.selection {
            selection
        } else if let Some(cursor) = self.keyboard_cursor {
            Selection::single(cursor)
        } else if let Some(cursor) = self.cursor_base(&diff, loaded, 1) {
            self.keyboard_cursor = Some(cursor);
            Selection::single(cursor)
        } else {
            return;
        };
        let target_pos = Position {
            line: selection.anchor().line.max(selection.focus().line),
            ..selection.anchor()
        };
        self.open_composer_for_selection(selection, target_pos, window, cx);
    }

    fn on_comment_click(
        &mut self,
        position: Position,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.loaded.as_ref().map(|loaded| loaded.diff.clone()) else {
            return;
        };
        let Some(position) = Position::for_line(
            &diff,
            position.file,
            position.hunk,
            position.line,
            position.side,
        ) else {
            return;
        };
        let selection = if extend {
            match self.selection {
                Some(current) => current
                    .extend(position)
                    .filter(|sel| sel.anchor_to(&diff).is_some())
                    .unwrap_or_else(|| Selection::single(position)),
                None => Selection::single(position),
            }
        } else if let Some(current) = self.selection
            && current.contains(position)
        {
            current
        } else {
            Selection::single(position)
        };
        self.selection = Some(selection);
        self.keyboard_cursor = Some(position);
        let target_pos = Position {
            line: selection.anchor().line.max(selection.focus().line),
            ..selection.anchor()
        };
        self.open_composer_for_selection(selection, target_pos, window, cx);
    }

    fn is_ambiguous_transport_error(message: &str) -> bool {
        message.contains("timed out")
            || message.contains("Could not reach")
            || message.contains("Could not read")
            || message.contains("invalid response")
    }

    fn reset_notes_and_draft(&mut self) {
        self.copy_drafts_task = None;
        self.context_generation += 1;
        self.hunk_context_task = None;
        self.context_highlight_task = None;
        self.hunk_context_pending = None;
        self.notes_generation += 1;
        self.notes_task = None;
        self.notes.clear();
        self.pane = review_pane::Pane::default();
        self.hunk_target = None;
        self.answer_id = None;
        self.notes_error = None;
        self.notes_error_from_load = false;
        self.delivery = None;
        self.scroll_x = 0.;
        self.notes_notice = None;
        self.note_action_busy = None;
        self.pending_composer_send = false;
        self.composer = None;
        self.pending_action = None;
        self.pending_focus_composer = false;
        self.draft_model = DraftModel::default();
    }

    fn target_session_id(&self) -> Option<String> {
        match &self.selected_session {
            SelectedSession::Session(id) => Some(id.clone()),
            SelectedSession::Manual | SelectedSession::Unselected => None,
        }
    }

    fn target_required(&self) -> bool {
        let (Some(connection), Some(loaded)) = (&self.connection, &self.loaded) else {
            return false;
        };
        self.selected_session == SelectedSession::Unselected
            && connection.sessions(&loaded.bootstrap).len() > 1
    }

    fn note_can_send(&self, note: &Note) -> bool {
        note.status == NoteStatus::Draft
            && note_has_session(note)
            && self
                .loaded
                .as_ref()
                .is_some_and(|loaded| resolve_in_diff(&note.anchor, &loaded.diff).is_some())
    }

    fn send_available_for(&self, editing_id: Option<&str>) -> bool {
        match editing_id {
            Some(id) => self
                .notes
                .iter()
                .find(|note| note.id == id)
                .is_some_and(|note| self.note_can_send(note)),
            None => self.target_session_id().is_some(),
        }
    }

    fn is_sending_note(&self, id: &str) -> bool {
        matches!(
            &self.note_action_busy,
            Some((busy_id, NoteActionKind::Sending)) if busy_id == id
        )
    }

    fn target_hint_text(&self) -> String {
        match &self.selected_session {
            SelectedSession::Session(id) => self.session_target_hint(Some(id)),
            SelectedSession::Manual => "Target: Copy prompt manually".to_string(),
            SelectedSession::Unselected => {
                let multiple = self.connection.as_ref().is_some_and(|connection| {
                    self.loaded
                        .as_ref()
                        .is_some_and(|loaded| connection.sessions(&loaded.bootstrap).len() > 1)
                });
                if multiple {
                    "Choose an agent session".to_string()
                } else {
                    "Target: Copy prompt manually".to_string()
                }
            }
        }
    }

    fn session_target_hint(&self, session_id: Option<&str>) -> String {
        let Some(id) = session_id else {
            return "Target: Copy prompt manually".to_string();
        };
        let name = self
            .connection
            .as_ref()
            .and_then(|connection| {
                let loaded = self.loaded.as_ref()?;
                connection
                    .sessions(&loaded.bootstrap)
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.name.clone())
            })
            .unwrap_or_else(|| id.to_string());
        format!("Target: {name}")
    }

    fn composer_target_hint(&self) -> String {
        if let Some(editing_id) = self
            .composer
            .as_ref()
            .and_then(|s| s.editing.as_ref())
            .map(|e| e.id.clone())
            && let Some(note) = self.notes.iter().find(|n| n.id == editing_id)
        {
            return self.session_target_hint(note.session_id.as_deref());
        }
        self.target_hint_text()
    }

    fn sync_composer_target(&self, cx: &mut Context<Self>) {
        let hint = self.composer_target_hint();
        let required = self.target_required();
        let editing_id = self
            .composer
            .as_ref()
            .and_then(|s| s.editing.as_ref())
            .map(|e| e.id.clone());
        let send_available = self.send_available_for(editing_id.as_deref());
        let Some(session) = &self.composer else {
            return;
        };
        session.entity.update(cx, |composer, cx| {
            composer.set_target_hint(Some(hint), cx);
            composer.set_send_available(send_available, cx);
            if !required && composer.has_target_error() {
                composer.set_error(None, cx);
            }
        });
    }

    fn composer_is_dirty(&self, cx: &App) -> bool {
        if let Some(session) = &self.composer
            && let Some(editing) = &session.editing
        {
            let current = session.entity.read(cx);
            return current.text(cx) != editing.original_body
                || current.note_mode() != editing.original_mode;
        }
        self.draft_model.is_dirty()
    }

    fn composer_is_busy(&self, cx: &App) -> bool {
        self.composer
            .as_ref()
            .is_some_and(|s| s.entity.read(cx).saving())
            || matches!(
                self.draft_model.save_state(),
                SaveState::Pending(_) | SaveState::Ambiguous(_)
            )
    }

    fn composer_row_index(&self) -> Option<usize> {
        let loaded = self.loaded.as_ref()?;
        let session = self.composer.as_ref()?;
        match &session.target {
            ComposerAnchorTarget::Position(pos) => row_for_position(&loaded.rows, *pos),
            ComposerAnchorTarget::DetachedNote(_) => None,
        }
    }

    fn remeasure_composer_row(&self) {
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        if let Some(ix) = self.composer_row_index() {
            loaded.list.remeasure_items(ix..ix + 1);
        } else if !loaded.rows.is_empty() && loaded.list.item_count() > loaded.rows.len() {
            let n = loaded.rows.len();
            loaded.list.remeasure_items(n..n + 1);
        }
    }

    fn has_detached_new_composer(&self) -> bool {
        self.composer.as_ref().is_some_and(|session| {
            matches!(&session.target, ComposerAnchorTarget::DetachedNote(id) if id.is_empty())
        })
    }

    fn sync_list_for_notes(&mut self) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let scroll_top = loaded.list.logical_scroll_top();
        let rows_len = loaded.rows.len();
        let layout = notes_ui::place_visible_notes(
            &self.notes,
            &loaded.diff,
            &loaded.rows,
            loaded.hidden(&self.store),
        );
        let has_detached = !layout.detached.is_empty() || self.has_detached_new_composer();
        let current_count = loaded.list.item_count();
        if has_detached && current_count == rows_len {
            loaded.list.splice(rows_len..rows_len, 1);
        } else if !has_detached && current_count > rows_len {
            loaded.list.splice(rows_len..current_count, 0);
        }
        if rows_len > 0 {
            loaded.list.remeasure_items(0..rows_len);
        }
        if has_detached && loaded.list.item_count() > rows_len {
            loaded.list.remeasure_items(rows_len..rows_len + 1);
        }
        let item_count = loaded.list.item_count();
        if item_count > 0 && scroll_top.item_ix < item_count {
            loaded.list.scroll_to(scroll_top);
        }
    }

    fn pause_polling(&mut self) {
        self.docs.clear();
        self.poll_notes_error = None;
        self.poll_diff_error = None;
        // Keep in-flight tasks attached or let them finish; PollScheduler holds
        // their slots occupied until `complete(&req, ...)` runs.
        let _ = self.poll_scheduler.set_scope(None);
        self.poll_timer_task = None;
    }

    fn current_poll_scope(&self) -> Option<PollScope> {
        let (Some(connection), Some(loaded)) = (&self.connection, &self.loaded) else {
            return None;
        };
        let worktree = connection
            .selected_worktree()
            .unwrap_or(&loaded.bootstrap.repo.path)
            .to_string();
        Some(PollScope {
            connection: ConnectionId(self.connection_id),
            worktree,
            session: connection.pinned_session().map(str::to_string),
            source: loaded.diff.source,
            comparison: loaded.diff.id.clone(),
            generation: self.generation,
        })
    }

    fn sync_poll_scope(&mut self, mark_fresh: bool, cx: &mut Context<Self>) {
        let scope = self.current_poll_scope();
        let _ = self.poll_scheduler.set_scope(scope.clone());
        if scope.is_some() && mark_fresh {
            // The load that just succeeded already fetched the diff and kicked
            // off `load_notes`, so advance idle lanes to their regular interval.
            if let Some(req) = self.poll_scheduler.start_due(ReadResource::Notes) {
                let _ = self.poll_scheduler.complete(&req, ReadOutcome::Success);
            }
            if let Some(req) = self.poll_scheduler.start_due(ReadResource::WorktreeDiff) {
                let _ = self.poll_scheduler.complete(&req, ReadOutcome::Success);
            }
        }
        self.schedule_poll_timer(cx);
    }

    fn schedule_poll_timer(&mut self, cx: &mut Context<Self>) {
        let next_due = [
            self.poll_scheduler.next_due(ReadResource::Notes),
            self.poll_scheduler.next_due(ReadResource::WorktreeDiff),
        ]
        .into_iter()
        .flatten()
        .min();
        let Some(due_at) = next_due else {
            self.poll_timer_task = None;
            return;
        };
        let now = Instant::now() + self.poll_clock_offset.get();
        let delay = due_at.saturating_duration_since(now);
        let generation = self.generation;
        self.poll_timer_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.poll_tick(cx);
            });
        }));
    }

    #[cfg(test)]
    fn advance_poll_clock(&self, delta: Duration) {
        self.poll_clock_offset
            .set(self.poll_clock_offset.get().saturating_add(delta));
    }

    fn poll_tick(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Loaded || self.loaded.is_none() || self.switching {
            self.schedule_poll_timer(cx);
            return;
        }
        if let Some(request) = self.poll_scheduler.start_due(ReadResource::Notes) {
            self.spawn_notes_poll(request, cx);
        }
        if let Some(request) = self.poll_scheduler.start_due(ReadResource::WorktreeDiff) {
            self.spawn_worktree_diff_poll(request, cx);
        }
        self.schedule_poll_timer(cx);
    }

    fn spawn_notes_poll(&mut self, request: ReadRequest, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            let _ = self.poll_scheduler.complete(&request, ReadOutcome::Failure);
            return;
        };
        let review_id = request.key().scope.comparison.clone();
        self.poll_notes_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.notes(&review_id) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let outcome = if result.is_ok() {
                    ReadOutcome::Success
                } else {
                    ReadOutcome::Failure
                };
                if view.poll_scheduler.complete(&request, outcome) == Completion::Stale {
                    view.schedule_poll_timer(cx);
                    return;
                }
                match result {
                    Ok(notes) => {
                        let cleared_poll_err = view.poll_notes_error.take().is_some();
                        let cleared_load_err = if view.notes_error_from_load {
                            view.notes_error_from_load = false;
                            view.notes_error.take().is_some()
                        } else {
                            false
                        };
                        let changed = view.notes != notes;
                        if changed {
                            view.notes = notes;
                            view.reveal_changed_replies(cx);
                            view.sync_list_for_notes();
                        }
                        if cleared_poll_err || cleared_load_err || changed {
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        view.poll_notes_error = Some(err);
                        cx.notify();
                    }
                }
                view.schedule_poll_timer(cx);
            });
        }));
    }

    fn spawn_worktree_diff_poll(&mut self, request: ReadRequest, cx: &mut Context<Self>) {
        let (Some(connection), Some(loaded)) = (self.connection.clone(), self.loaded.as_ref())
        else {
            let _ = self.poll_scheduler.complete(&request, ReadOutcome::Failure);
            return;
        };
        let current_diff = loaded.base_diff.clone();
        let base = loaded.worktree_base.clone();
        let dark = self.last_dark;
        let split = self.split;
        let single_file = self.single_file;
        let previous_id = loaded
            .diff
            .files
            .get(loaded.selected_file)
            .map(|file| file.id.clone());
        self.poll_diff_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(diff) =
                        connection.poll_worktree_diff(base.as_deref(), &current_diff.revision)?
                    else {
                        return Ok::<_, String>(None);
                    };
                    let changed = diff.revision != current_diff.revision
                        || diff.previews != current_diff.previews
                        || diff.files != current_diff.files
                        || diff.summary != current_diff.summary;
                    if !changed {
                        return Ok::<_, String>(None);
                    }
                    let highlights = highlight::compute(&diff, dark);
                    let selected_file = previous_id
                        .as_deref()
                        .and_then(|id| diff.files.iter().position(|file| file.id == id))
                        .unwrap_or(0);
                    let indexed =
                        rows::index_view(&diff, split, single_file.then_some(selected_file));
                    Ok(Some((
                        diff,
                        highlights,
                        PreIndexedRows {
                            split,
                            single_file,
                            selected_file,
                            rows: indexed,
                        },
                    )))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let outcome = if result.is_ok() {
                    ReadOutcome::Success
                } else {
                    ReadOutcome::Failure
                };
                if view.poll_scheduler.complete(&request, outcome) == Completion::Stale {
                    view.schedule_poll_timer(cx);
                    return;
                }
                match result {
                    Ok(None) => {
                        if view.poll_diff_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    Ok(Some((diff, highlights, preindexed))) => {
                        view.poll_diff_error = None;
                        view.apply_refreshed_worktree_diff(diff, highlights, preindexed, cx);
                    }
                    Err(err) => {
                        view.poll_diff_error = Some(err);
                        cx.notify();
                    }
                }
                view.schedule_poll_timer(cx);
            });
        }));
    }

    fn apply_refreshed_worktree_diff(
        &mut self,
        diff: DiffResponse,
        highlights: Highlights,
        preindexed: PreIndexedRows,
        cx: &mut Context<Self>,
    ) {
        self.layout_generation += 1;
        self.layout_task = None;
        self.docs.clear();

        let global_expanded = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.expanded_context);
        let (mut expanded_hunks, context20) = match self.loaded.as_ref() {
            Some(loaded)
                if loaded.base_diff.id == diff.id && loaded.base_diff.revision == diff.revision =>
            {
                let mut keys = loaded.expanded_hunks.clone();
                if global_expanded {
                    (keys, Some(Arc::new(diff.clone())))
                } else {
                    let alt = loaded
                        .context20
                        .clone()
                        .filter(|alt| context_alt_matches_base(alt, &diff));
                    if alt.is_none() {
                        keys.clear();
                    }
                    (keys, alt)
                }
            }
            _ => {
                self.context_generation += 1;
                self.hunk_context_task = None;
                self.hunk_context_pending = None;
                if global_expanded {
                    (BTreeSet::new(), Some(Arc::new(diff.clone())))
                } else {
                    (BTreeSet::new(), None)
                }
            }
        };

        let base_diff = Arc::new(diff);
        let displayed = if !global_expanded && !expanded_hunks.is_empty() {
            match &context20 {
                Some(alt) => hunk_context::apply_expanded_hunks(
                    &base_diff,
                    alt,
                    &expanded_hunks,
                    hunk_context::EXPANDED_CONTEXT,
                ),
                None => {
                    expanded_hunks.clear();
                    (*base_diff).clone()
                }
            }
        } else {
            (*base_diff).clone()
        };
        let displayed_changed = displayed != *base_diff;
        let displayed = Arc::new(displayed);
        let highlights = (!displayed_changed).then_some(highlights);

        // Re-resolve active composer target without disturbing typed text or focus.
        if let Some(session) = &mut self.composer {
            if let Some(editing) = &session.editing {
                if let Some(note) = self.notes.iter().find(|n| n.id == editing.id) {
                    session.target = if let Some(marker) = resolve_in_diff(&note.anchor, &displayed)
                    {
                        ComposerAnchorTarget::Position(Position {
                            file: marker.file,
                            hunk: marker.hunk,
                            line: marker.end_row,
                            side: marker.side,
                        })
                    } else {
                        ComposerAnchorTarget::DetachedNote(editing.id.clone())
                    };
                }
            } else if let Some(content) = self.draft_model.content() {
                session.target = if let Some(marker) = resolve_in_diff(&content.anchor, &displayed)
                {
                    ComposerAnchorTarget::Position(Position {
                        file: marker.file,
                        hunk: marker.hunk,
                        line: marker.end_row,
                        side: marker.side,
                    })
                } else {
                    ComposerAnchorTarget::DetachedNote(String::new())
                };
            }
        }

        self.hunk_target = None;
        // Clear raw index-based cursor/selection so stale indices cannot point
        // into wrong lines of the updated diff; the draft's Anchor stays intact.
        self.selection = None;
        self.keyboard_cursor = None;

        let previous_id = self
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.diff.files.get(loaded.selected_file))
            .map(|file| file.id.clone());
        let selected_file = previous_id
            .and_then(|id| displayed.files.iter().position(|file| file.id == id))
            .unwrap_or(0);
        let matches_layout = preindexed.split == self.split
            && preindexed.single_file == self.single_file
            && preindexed.selected_file == selected_file;
        let mut preindexed = preindexed;
        if matches_layout && displayed_changed {
            preindexed.rows = rows::index_view(
                &displayed,
                preindexed.split,
                preindexed.single_file.then_some(selected_file),
            );
            preindexed.selected_file = selected_file;
        }
        let file_map = Rc::new(filtered_file_indexes(&displayed, &self.file_query));
        let files = file_map.len();
        let has_detached_composer = self.has_detached_new_composer();

        if let Some(loaded) = &mut self.loaded
            && base_diff.source == DiffSource::Worktree
            && loaded.base_diff.revision != base_diff.revision
        {
            let tree = self
                .connection
                .as_ref()
                .and_then(Connection::selected_worktree)
                .unwrap_or(&loaded.bootstrap.repo.path);
            let key = reviewed_key(&base_diff, tree);
            if let Some(saved) = self.store.reviewed.get(&key) {
                loaded.reviewed = saved.clone();
            } else {
                loaded.reviewed =
                    unchanged_reviewed_files(&loaded.base_diff, &base_diff, &loaded.reviewed);
                if !loaded.reviewed.is_empty() {
                    self.store.reviewed.insert(key, loaded.reviewed.clone());
                    self.save_store(cx);
                }
            }
        }
        if let Some(loaded) = &mut self.loaded {
            let old_diff = loaded.diff.clone();
            let old_top = loaded.list.logical_scroll_top();
            let old_row = loaded.rows.get(old_top.item_ix).copied();
            let old_side = pair_anchor_side(old_row.as_ref(), loaded.anchor_side);
            let old_origin = old_row.and_then(|row| anchor_side_of(&row)).or(old_side);

            loaded.file_list.reset(files);
            loaded.file_map = file_map;
            loaded.selected_file = selected_file;
            if let Some(highlights) = highlights {
                loaded.highlights = Rc::new(highlights);
            } else {
                let mut pending = Highlights::default();
                pending.dark = self.last_dark;
                pending.longest_line = loaded.highlights.longest_line;
                loaded.highlights = Rc::new(pending);
            }
            loaded.anchor_side = None;
            loaded.base_diff = base_diff.clone();
            loaded.context20 = context20;
            loaded.expanded_hunks = expanded_hunks;

            if matches_layout {
                let new_rows = preindexed.rows;
                let target_ix = old_row.and_then(|old| {
                    if displayed_changed {
                        remap_context_scroll_row(&old_diff, old, old_origin, &displayed, &new_rows)
                    } else {
                        remap_scroll_row_across_diff(
                            &old_diff, old, old_origin, &displayed, &new_rows,
                        )
                    }
                });
                let layout = notes_ui::place_visible_notes(
                    &self.notes,
                    &displayed,
                    &new_rows,
                    loaded.hidden(&self.store),
                );
                let has_detached = !layout.detached.is_empty() || has_detached_composer;
                let count = new_rows.len() + usize::from(has_detached);
                loaded
                    .list
                    .reset_with_uniform_height(count, paint::line_height());
                if let Some(ix) = target_ix
                    && !new_rows.is_empty()
                {
                    loaded.list.scroll_to(ListOffset {
                        item_ix: ix,
                        offset_in_item: old_top.offset_in_item,
                    });
                }
                loaded.rows = Rc::new(new_rows);
                loaded.rows_split = preindexed.split;
                loaded.diff = displayed;
            } else {
                loaded.diff = displayed;
                if displayed_changed {
                    self.schedule_rows_index(
                        ScrollAfterIndex::Remap {
                            anchor: old_top,
                            old_diff,
                            old_row,
                            origin: old_origin,
                        },
                        cx,
                    );
                } else {
                    self.schedule_rows_index(
                        ScrollAfterIndex::PreserveAnchor {
                            anchor: old_top,
                            old_row,
                            side: old_side,
                            origin: old_origin,
                        },
                        cx,
                    );
                }
            }
        }
        if displayed_changed && let Some(loaded) = self.loaded.as_ref() {
            let displayed = loaded.diff.clone();
            self.spawn_highlight_refresh(displayed, cx);
        }
        self.sync_poll_scope(false, cx);
        cx.notify();
    }

    fn load_notes(&mut self, review_id: String, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        self.notes_generation += 1;
        let notes_gen = self.notes_generation;
        let load_gen = self.generation;
        self.notes_error = None;
        self.notes_error_from_load = false;
        self.notes_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.notes(&review_id) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.notes_generation != notes_gen {
                    return;
                }
                view.notes_task = None;
                match result {
                    Ok(notes) => {
                        view.notes = notes;
                        view.reveal_changed_replies(cx);
                        view.notes_error = None;
                        view.notes_error_from_load = false;
                        view.sync_list_for_notes();
                    }
                    Err(err) => {
                        view.notes_error = Some(err);
                        view.notes_error_from_load = true;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn show_discard_confirmation(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.composer {
            session.entity.update(cx, |composer, cx| {
                composer.set_confirm_discard(true, cx);
            });
            self.remeasure_composer_row();
            if let (Some(loaded), Some(ix)) = (self.loaded.as_ref(), self.composer_row_index()) {
                loaded.list.scroll_to_reveal_item(ix);
            }
            cx.notify();
        }
    }

    fn reveal_existing_composer_error(&mut self, message: &str, cx: &mut Context<Self>) {
        if let Some(session) = &self.composer {
            session.entity.update(cx, |composer, cx| {
                composer.set_error(Some(message.to_string()), cx);
            });
            self.remeasure_composer_row();
            if let (Some(loaded), Some(ix)) = (self.loaded.as_ref(), self.composer_row_index()) {
                loaded.list.scroll_to_reveal_item(ix);
            }
            cx.notify();
        }
    }

    fn guard_dirty_before_action(
        &mut self,
        pending: PendingDraftAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer_is_busy(cx) {
            self.reveal_existing_composer_error(
                "Finish or reload the pending note save before leaving this draft.",
                cx,
            );
            return false;
        }
        if self.composer_is_dirty(cx) {
            self.pending_action = Some(pending);
            self.show_discard_confirmation(cx);
            return false;
        }
        true
    }

    fn close_composer_internal(&mut self, cx: &mut Context<Self>) {
        let prev_row = self.composer_row_index();
        self.composer = None;
        self.pending_action = None;
        self.pending_focus_composer = false;
        self.pending_composer_send = false;
        if let Some(loaded) = &self.loaded {
            if let Some(ix) = prev_row {
                loaded.list.remeasure_items(ix..ix + 1);
            } else if !loaded.rows.is_empty() && loaded.list.item_count() > loaded.rows.len() {
                let n = loaded.rows.len();
                loaded.list.remeasure_items(n..n + 1);
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_composer(
        &mut self,
        window: &mut Window,
        target: ComposerAnchorTarget,
        editing: Option<EditingDraft>,
        body: &str,
        mode: NoteMode,
        anchor_label: String,
        target_hint: String,
        saving: bool,
        ambiguous: bool,
        cx: &mut Context<Self>,
    ) {
        let editing_id = editing.as_ref().map(|e| e.id.clone());
        let send_available = self.send_available_for(editing_id.as_deref());
        let entity = cx.new(|cx| {
            let mut c = Composer::new(window, cx);
            c.set_text(body, window, cx);
            c.set_mode(ComposerMode::from(mode), window, cx);
            c.set_anchor_label(Some(anchor_label), cx);
            c.set_editing_note_id(editing_id, cx);
            c.set_target_hint(Some(target_hint), cx);
            c.set_send_available(send_available, cx);
            c.set_saving(saving, cx);
            c.set_ambiguous(ambiguous, cx);
            c
        });
        let subscription = cx.subscribe_in(
            &entity,
            window,
            |this, _, event: &ComposerEvent, window, cx| match event {
                ComposerEvent::BodyChanged(body) => {
                    let is_editing = this.composer.as_ref().is_some_and(|s| s.editing.is_some());
                    if !is_editing {
                        let _ = this.draft_model.set_body(body.clone());
                    }
                    this.remeasure_composer_row();
                }
                ComposerEvent::ModeChanged(mode) => {
                    let is_editing = this.composer.as_ref().is_some_and(|s| s.editing.is_some());
                    if !is_editing {
                        let _ = this.draft_model.set_mode(*mode);
                    }
                    this.remeasure_composer_row();
                }
                ComposerEvent::SaveDraft => {
                    this.save_composer(false, window, cx);
                }
                ComposerEvent::Send => {
                    this.save_composer(true, window, cx);
                }
                ComposerEvent::Cancel => {
                    this.cancel_composer(window, cx);
                }
                ComposerEvent::KeepEditing => {
                    this.pending_action = None;
                    this.remeasure_composer_row();
                    cx.notify();
                }
                ComposerEvent::ConfirmDiscard => {
                    this.confirm_discard_composer(window, cx);
                }
                ComposerEvent::Delete => {
                    this.delete_composer_note(window, cx);
                }
                ComposerEvent::ReloadNotes => {
                    this.reload_notes_and_reconcile(cx);
                }
            },
        );
        self.composer = Some(ComposerSession {
            entity: entity.clone(),
            _subscription: subscription,
            target,
            editing,
        });
        self.notes_notice = None;
        self.pending_focus_composer = true;
        entity.update(cx, |c, cx| c.focus_input(window, cx));
        self.remeasure_composer_row();
        if let (Some(loaded), Some(ix)) = (self.loaded.as_ref(), self.composer_row_index()) {
            loaded.list.scroll_to_reveal_item(ix);
        }
        cx.notify();
    }

    fn open_composer_for_selection(
        &mut self,
        selection: Selection,
        target_pos: Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let diff = loaded.diff.clone();
        let linked_worktree = self
            .on_linked_worktree(loaded)
            .then(|| {
                self.connection
                    .as_ref()
                    .and_then(Connection::selected_worktree)
            })
            .flatten();
        let Some(anchor) = notes_ui::build_anchor(selection, &diff, linked_worktree) else {
            return;
        };
        if self.composer.as_ref().is_some_and(|s| s.editing.is_some()) {
            if !self.guard_dirty_before_action(
                PendingDraftAction::OpenNew {
                    selection,
                    target_pos,
                },
                cx,
            ) {
                return;
            }
            self.close_composer_internal(cx);
        }
        match self.draft_model.open(&diff.id, anchor) {
            Ok(()) => {}
            Err(DraftError::DiscardRequired) => {
                self.pending_action = Some(PendingDraftAction::OpenNew {
                    selection,
                    target_pos,
                });
                self.show_discard_confirmation(cx);
                return;
            }
            Err(DraftError::SavePending | DraftError::SaveAmbiguous) => {
                self.reveal_existing_composer_error(
                    "Finish or reload the pending draft before opening another.",
                    cx,
                );
                return;
            }
            Err(_) => return,
        }
        let Some(content) = self.draft_model.content().cloned() else {
            return;
        };
        let anchor_label = notes_ui::format_anchor_label(&content.anchor);
        let target_hint = self.target_hint_text();
        let saving = matches!(self.draft_model.save_state(), SaveState::Pending(_));
        let ambiguous = matches!(self.draft_model.save_state(), SaveState::Ambiguous(_));
        self.mount_composer(
            window,
            ComposerAnchorTarget::Position(target_pos),
            None,
            &content.body,
            content.mode,
            anchor_label,
            target_hint,
            saving,
            ambiguous,
            cx,
        );
    }

    fn open_composer_for_edit(&mut self, note: Note, window: &mut Window, cx: &mut Context<Self>) {
        if note.status != NoteStatus::Draft {
            return;
        }
        if !self.guard_dirty_before_action(PendingDraftAction::EditNote(Box::new(note.clone())), cx)
        {
            return;
        }
        let _ = self.draft_model.discard();
        self.close_composer_internal(cx);
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let target = if let Some(marker) =
            diff_tool_native::review::markers::resolve_in_diff(&note.anchor, &loaded.diff)
        {
            ComposerAnchorTarget::Position(Position {
                file: marker.file,
                hunk: marker.hunk,
                line: marker.end_row,
                side: marker.side,
            })
        } else {
            ComposerAnchorTarget::DetachedNote(note.id.clone())
        };
        let anchor_label = notes_ui::format_anchor_label(&note.anchor);
        let target_hint = self.session_target_hint(note.session_id.as_deref());
        let editing = EditingDraft {
            id: note.id.clone(),
            original_body: note.body.clone(),
            original_mode: note.mode,
        };
        self.mount_composer(
            window,
            target,
            Some(editing),
            &note.body,
            note.mode,
            anchor_label,
            target_hint,
            false,
            false,
            cx,
        );
    }

    fn cancel_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_is_busy(cx) {
            return;
        }
        if self.composer_is_dirty(cx) {
            self.show_discard_confirmation(cx);
            return;
        }
        let is_editing = self.composer.as_ref().is_some_and(|s| s.editing.is_some());
        if !is_editing {
            let _ = self.draft_model.discard();
        }
        self.close_composer_internal(cx);
        self.pending_focus_diff = true;
        self.diff_focus.focus(window, cx);
    }

    fn confirm_discard_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_is_busy(cx) {
            return;
        }
        let pending = self.pending_action.take();
        let _ = self.draft_model.discard();
        self.close_composer_internal(cx);
        match pending {
            Some(PendingDraftAction::SwitchTo {
                source,
                target,
                base,
                turn_id,
                dark,
            }) => {
                self.perform_switch_to(source, target, base, turn_id, dark, cx);
            }
            Some(PendingDraftAction::SwitchWorktree { worktree, dark }) => {
                self.perform_switch_worktree(worktree, dark, cx);
            }
            Some(PendingDraftAction::OpenNew {
                selection,
                target_pos,
            }) => {
                self.open_composer_for_selection(selection, target_pos, window, cx);
            }
            Some(PendingDraftAction::EditNote(note)) => {
                self.open_composer_for_edit(*note, window, cx);
            }
            None => {
                self.pending_focus_diff = true;
                self.diff_focus.focus(window, cx);
            }
        }
    }

    fn save_composer(&mut self, send: bool, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some(connection), Some(loaded), Some(session)) = (
            self.connection.clone(),
            self.loaded.as_ref(),
            &self.composer,
        ) else {
            return;
        };
        let entity = session.entity.clone();
        let raw_body = entity.read(cx).text(cx);
        let trimmed = raw_body.trim().to_string();
        if trimmed.is_empty() {
            entity.update(cx, |c, cx| {
                c.set_error(Some("Enter a note before saving.".to_string()), cx);
            });
            self.remeasure_composer_row();
            return;
        }
        let mode = entity.read(cx).note_mode();
        self.pending_composer_send = send;

        if let Some(editing) = &session.editing {
            let note_id = editing.id.clone();
            let req = UpdateNoteRequest {
                body: Some(trimmed),
                mode: Some(mode),
            };
            let load_gen = self.generation;
            let notes_gen = self.notes_generation;
            entity.update(cx, |c, cx| {
                c.set_saving(true, cx);
                c.set_sending(send, cx);
                c.set_error(None, cx);
                c.set_confirm_discard(false, cx);
            });
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { connection.update_note(&note_id, &req) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.generation != load_gen || view.notes_generation != notes_gen {
                        return;
                    }
                    match result {
                        Ok(updated) => {
                            let updated_id = updated.id.clone();
                            if let Some(slot) = view.notes.iter_mut().find(|n| n.id == updated.id) {
                                *slot = updated;
                            } else {
                                view.notes.push(updated);
                            }
                            view.close_composer_internal(cx);
                            view.sync_list_for_notes();
                            view.pending_focus_diff = true;
                            if send {
                                if !view.send_one_draft(&updated_id, cx) {
                                    view.notes_notice =
                                        Some("Draft updated · Not sent".to_string());
                                }
                            } else {
                                view.notes_notice = Some("Draft updated".to_string());
                            }
                        }
                        Err(err) => {
                            if let Some(session) = &view.composer {
                                session.entity.update(cx, |c, cx| {
                                    c.set_saving(false, cx);
                                    c.set_error(Some(err), cx);
                                });
                            }
                            view.remeasure_composer_row();
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        if self.target_required() {
            let message = if send {
                "Choose an agent session before sending."
            } else {
                "Choose an agent session or Clipboard before saving."
            };
            entity.update(cx, |c, cx| c.set_target_error(message, cx));
            self.remeasure_composer_row();
            return;
        }
        if send && self.target_session_id().is_none() {
            entity.update(cx, |c, cx| {
                c.set_target_error(
                    "No agent session is selected. Save the draft and copy it.",
                    cx,
                )
            });
            self.remeasure_composer_row();
            return;
        }

        let _ = self.draft_model.set_body(raw_body);
        let _ = self.draft_model.set_mode(mode);
        let _ = self.draft_model.set_session_id(self.target_session_id());

        let save_req = match self
            .draft_model
            .begin_save(&loaded.diff.id, &loaded.diff.revision)
        {
            Ok(req) => req,
            Err(DraftError::SavePending | DraftError::SaveAmbiguous) => return,
            Err(err) => {
                let message = match err {
                    DraftError::EmptyBody => "Enter a note before saving.",
                    DraftError::WrongReview | DraftError::RevisionChanged => {
                        "The diff changed while editing. Reload notes or discard to continue."
                    }
                    _ => "Could not save draft.",
                };
                entity.update(cx, |c, cx| c.set_error(Some(message.to_string()), cx));
                self.remeasure_composer_row();
                return;
            }
        };

        let save_id = save_req.id;
        let create_req = CreateNoteRequest {
            review_id: save_req.content.review_id,
            mode: save_req.content.mode,
            body: trimmed,
            anchor: save_req.content.anchor,
            session_id: save_req.content.session_id,
        };
        let load_gen = self.generation;
        let notes_gen = self.notes_generation;
        entity.update(cx, |c, cx| {
            c.set_saving(true, cx);
            c.set_sending(send, cx);
            c.set_error(None, cx);
            c.set_ambiguous(false, cx);
            c.set_confirm_discard(false, cx);
        });
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.create_note(&create_req) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.notes_generation != notes_gen {
                    return;
                }
                match result {
                    Ok(created) => {
                        let _ = view.draft_model.finish_save(save_id, SaveOutcome::Saved);
                        let created_id = created.id.clone();
                        if !view.notes.iter().any(|n| n.id == created.id) {
                            view.notes.push(created);
                        }
                        if view.pane.open {
                            view.compact_note(&created_id,cx);
                        }
                        view.close_composer_internal(cx);
                        view.sync_list_for_notes();
                        view.pending_focus_diff = true;
                        if send {
                            if !view.send_one_draft(&created_id, cx) {
                                view.notes_notice = Some("Draft saved · Not sent".to_string());
                            }
                        } else {
                            view.notes_notice = Some("Draft saved · Not sent".to_string());
                        }
                    }
                    Err(err) => {
                        let ambiguous = Self::is_ambiguous_transport_error(&err);
                        let outcome = if ambiguous {
                            SaveOutcome::Ambiguous
                        } else {
                            SaveOutcome::NotSaved
                        };
                        let _ = view.draft_model.finish_save(save_id, outcome);
                        if let Some(session) = &view.composer {
                            let message = if ambiguous {
                                format!(
                                    "{err}. The draft may have been saved — reload notes before retrying."
                                )
                            } else {
                                err
                            };
                            session.entity.update(cx, |c, cx| {
                                c.set_saving(false, cx);
                                c.set_ambiguous(ambiguous, cx);
                                c.set_error(Some(message), cx);
                            });
                        }
                        view.remeasure_composer_row();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_composer_note(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(note_id) = self
            .composer
            .as_ref()
            .and_then(|s| s.editing.as_ref())
            .map(|e| e.id.clone())
        else {
            return;
        };
        self.delete_note(note_id, cx);
    }

    fn delete_note(&mut self, note_id: String, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.note_action_busy.is_some() {
            return;
        }
        let Some(original) = self
            .notes
            .iter()
            .find(|n| n.id == note_id && n.status == NoteStatus::Draft)
            .cloned()
        else {
            return;
        };
        let editing_this = self
            .composer
            .as_ref()
            .and_then(|s| s.editing.as_ref())
            .is_some_and(|e| e.id == note_id);
        if editing_this && let Some(session) = &self.composer {
            session.entity.update(cx, |c, cx| {
                c.set_saving(true, cx);
                c.set_error(None, cx);
            });
        }
        self.note_action_busy = Some((note_id.clone(), NoteActionKind::Deleting));
        self.notes_error = None;
        let load_gen = self.generation;
        let notes_gen = self.notes_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_for_req = note_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { connection.delete_note(&id_for_req) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.notes_generation != notes_gen {
                    return;
                }
                view.note_action_busy = None;
                match result {
                    Ok(true) => {
                        view.notes.retain(|n| n.id != note_id);
                        view.pane.deleted = Some(original);
                        view.notes_notice = Some("Draft deleted".to_string());
                        if view
                            .composer
                            .as_ref()
                            .and_then(|s| s.editing.as_ref())
                            .is_some_and(|e| e.id == note_id)
                        {
                            view.close_composer_internal(cx);
                            view.pending_focus_diff = true;
                        }
                        view.sync_list_for_notes();
                    }
                    Ok(false) => {
                        let msg = "Draft could not be deleted".to_string();
                        if let Some(session) = &view.composer
                            && session.editing.as_ref().is_some_and(|e| e.id == note_id)
                        {
                            session.entity.update(cx, |c, cx| {
                                c.set_saving(false, cx);
                                c.set_error(Some(msg.clone()), cx);
                            });
                            view.remeasure_composer_row();
                        } else {
                            view.notes_error = Some(msg);
                            view.notes_error_from_load = false;
                        }
                    }
                    Err(err) => {
                        if let Some(session) = &view.composer
                            && session.editing.as_ref().is_some_and(|e| e.id == note_id)
                        {
                            session.entity.update(cx, |c, cx| {
                                c.set_saving(false, cx);
                                c.set_error(Some(err.clone()), cx);
                            });
                            view.remeasure_composer_row();
                        } else {
                            view.notes_error = Some(err);
                            view.notes_error_from_load = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_queued_note(&mut self, note_id: String, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.note_action_busy.is_some() {
            return;
        }
        self.note_action_busy = Some((note_id.clone(), NoteActionKind::Cancelling));
        self.notes_error = None;
        let load_gen = self.generation;
        let notes_gen = self.notes_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.cancel_note(&note_id) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.notes_generation != notes_gen {
                    return;
                }
                view.note_action_busy = None;
                match result {
                    Ok(updated_notes) => {
                        for updated in updated_notes.into_iter().flatten() {
                            if let Some(slot) = view.notes.iter_mut().find(|n| n.id == updated.id) {
                                *slot = updated;
                            }
                        }
                        view.notes_notice = Some("Cancelled queued send".to_string());
                        view.sync_list_for_notes();
                    }
                    Err(err) => {
                        view.notes_error = Some(err);
                        view.notes_error_from_load = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_notes_and_reconcile(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), Some(loaded)) = (self.connection.clone(), self.loaded.as_ref())
        else {
            return;
        };
        let review_id = loaded.diff.id.clone();
        let SaveState::Ambiguous(save_id) = self.draft_model.save_state() else {
            self.load_notes(review_id, cx);
            return;
        };
        let expected = self.draft_model.content().cloned();
        if let Some(session) = &self.composer {
            session.entity.update(cx, |c, cx| c.set_saving(true, cx));
        }
        let load_gen = self.generation;
        let notes_gen = self.notes_generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { connection.notes(&review_id) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != load_gen || view.notes_generation != notes_gen {
                    return;
                }
                match result {
                    Ok(notes) => {
                        let matched_id = expected.as_ref().and_then(|exp| {
                            let expected_body = exp.body.trim();
                            notes
                                .iter()
                                .find(|n| {
                                    n.review_id == exp.review_id
                                        && n.mode == exp.mode
                                        && n.body.trim() == expected_body
                                        && n.anchor.path == exp.anchor.path
                                        && n.anchor.old_line == exp.anchor.old_line
                                        && n.anchor.new_line == exp.anchor.new_line
                                        && n.anchor.side == exp.anchor.side
                                })
                                .map(|n| n.id.clone())
                        });
                        view.notes = notes;
                            view.reveal_changed_replies(cx);
                        view.notes_error = None;
                        view.notes_error_from_load = false;
                        if let Some(matched_id) = matched_id {
                            let send_intent = view.pending_composer_send;
                            let _ = view.draft_model.finish_save(save_id, SaveOutcome::Saved);
                            view.close_composer_internal(cx);
                            view.pending_focus_diff = true;
                            if send_intent {
                                if !view.send_one_draft(&matched_id, cx) {
                                    view.notes_notice =
                                        Some("Draft was saved · Not sent".to_string());
                                }
                            } else {
                                view.notes_notice =
                                    Some("Draft was saved · Not sent".to_string());
                            }
                        } else {
                            let _ = view.draft_model.finish_save(save_id, SaveOutcome::NotSaved);
                            if let Some(session) = &view.composer {
                                session.entity.update(cx, |c, cx| {
                                    c.set_saving(false, cx);
                                    c.set_ambiguous(false, cx);
                                    c.set_error(
                                        Some("No matching draft found on server. You can retry saving.".to_string()),
                                        cx,
                                    );
                                });
                            }
                            view.remeasure_composer_row();
                        }
                        view.sync_list_for_notes();
                    }
                    Err(err) => {
                        if let Some(session) = &view.composer {
                            session.entity.update(cx, |c, cx| {
                                c.set_saving(false, cx);
                                c.set_error(Some(err), cx);
                            });
                        }
                        view.remeasure_composer_row();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_next_file(&mut self, _: &keys::NextFile, _: &mut Window, cx: &mut Context<Self>) {
        self.next_file(cx);
    }

    fn on_previous_file(&mut self, _: &keys::PreviousFile, _: &mut Window, cx: &mut Context<Self>) {
        self.previous_file(cx);
    }

    fn on_next_hunk(&mut self, _: &keys::NextHunk, _: &mut Window, cx: &mut Context<Self>) {
        self.next_hunk(cx);
    }

    fn on_previous_hunk(&mut self, _: &keys::PreviousHunk, _: &mut Window, cx: &mut Context<Self>) {
        self.previous_hunk(cx);
    }

    fn on_move_selection_down(
        &mut self,
        _: &keys::MoveSelectionDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_step(1, false, cx);
    }

    fn on_move_selection_up(
        &mut self,
        _: &keys::MoveSelectionUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_step(-1, false, cx);
    }

    fn on_extend_selection_down(
        &mut self,
        _: &keys::ExtendSelectionDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_step(1, true, cx);
    }

    fn on_extend_selection_up(
        &mut self,
        _: &keys::ExtendSelectionUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keyboard_step(-1, true, cx);
    }

    /// Where a keyboard step starts: the remembered cursor, else the moving
    /// end of a selection, else the first selectable line at the top of the
    /// viewport for a downward step.
    fn cursor_base(&self, diff: &DiffResponse, loaded: &Loaded, delta: isize) -> Option<Position> {
        self.keyboard_cursor
            .or_else(|| self.selection.as_ref().map(|selection| selection.focus()))
            .or_else(|| {
                if delta < 0 {
                    return None;
                }
                let top = loaded.list.logical_scroll_top().item_ix;
                loaded.rows.get(top..)?.iter().find_map(|row| match *row {
                    Row::Line {
                        file,
                        hunk,
                        left,
                        right,
                    } => left
                        .or(right)
                        .and_then(|line| selection::line_position(diff, file, hunk, line)),
                    _ => None,
                })
            })
    }

    /// Move the keyboard cursor one line and extend a selection with Shift.
    /// A plain move clears the selection; an extension stays on the anchor's
    /// side inside its hunk, so the range always copies exact source lines.
    fn keyboard_step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.docs.clear();
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let diff = loaded.diff.clone();
        let Some(base) = self.cursor_base(&diff, loaded, delta) else {
            return;
        };
        if extend {
            let Some(target) = selection::step_line_side(&diff, base, delta) else {
                return;
            };
            let extended = self
                .selection
                .unwrap_or_else(|| Selection::single(base))
                .extend(target);
            let Some(extended) = extended else {
                return;
            };
            self.selection = Some(extended);
            self.keyboard_cursor = Some(target);
            self.reveal_position(target, cx);
        } else {
            let Some(target) = selection::step_line(&diff, base, delta) else {
                return;
            };
            self.selection = None;
            self.keyboard_cursor = Some(target);
            if self.single_file && target.file != loaded.selected_file {
                self.goto_file(target.file, cx);
            }
            self.reveal_position(target, cx);
        }
        cx.notify();
    }

    /// Scroll the list so the cursor row is visible.
    fn reveal_position(&mut self, position: Position, _: &mut Context<Self>) {
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        if let Some(ix) = row_for_position(&loaded.rows, position) {
            loaded.list.scroll_to_reveal_item(ix);
        }
    }

    fn goto_file(&mut self, file: usize, cx: &mut Context<Self>) {
        self.docs.clear();
        self.hunk_target = None;
        let changes_file = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.selected_file != file && file < loaded.diff.files.len());
        if changes_file {
            self.scroll_x = 0.;
            self.selection = None;
            self.keyboard_cursor = None;
        }
        let Some(loaded) = &mut self.loaded else {
            return;
        };
        if file >= loaded.diff.files.len() {
            return;
        }
        loaded.selected_file = file;
        if self.single_file {
            self.schedule_rows_index(ScrollAfterIndex::Top, cx);
        } else if self.layout_task.is_some() {
            self.schedule_rows_index(ScrollAfterIndex::FileTop(file), cx);
        } else if let Some(ix) = rows::file_row(&loaded.rows, file) {
            loaded.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn current_file(&self, loaded: &Loaded) -> Option<usize> {
        let files = loaded.diff.files.len();
        if files == 0 {
            return None;
        }
        if !self.single_file {
            let anchor = loaded.list.logical_scroll_top();
            if let Some(row) = loaded.rows.get(anchor.item_ix) {
                let file = row.file();
                if file < files {
                    return Some(file);
                }
            }
        }
        Some(loaded.selected_file.min(files - 1))
    }

    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        if loaded.file_map.is_empty() {
            return;
        }
        let Some(current) = self.current_file(loaded) else {
            return;
        };
        let map = &loaded.file_map;
        let target = if let Some(pos) = map.iter().position(|&file| file == current) {
            let next = if delta < 0 {
                pos.saturating_sub(1)
            } else {
                (pos + 1).min(map.len() - 1)
            };
            map[next]
        } else if delta < 0 {
            match map.iter().rev().copied().find(|&file| file < current) {
                Some(file) => file,
                None => return,
            }
        } else {
            match map.iter().copied().find(|&file| file > current) {
                Some(file) => file,
                None => return,
            }
        };
        if target != current {
            self.goto_file(target, cx);
            if let Some(diff) = self.loaded.as_ref().map(|loaded| loaded.diff.clone()) {
                self.keyboard_cursor = selection::first_line_of_file(&diff, target);
            }
        }
    }

    fn previous_file(&mut self, cx: &mut Context<Self>) {
        self.step_file(-1, cx);
    }

    fn next_file(&mut self, cx: &mut Context<Self>) {
        self.step_file(1, cx);
    }

    fn composer_on_other_file(&self, file: usize) -> bool {
        self.composer.as_ref().is_some_and(|composer| {
            matches!(composer.target, ComposerAnchorTarget::Position(pos) if pos.file != file)
        })
    }

    fn step_hunk(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.docs.clear();
        if self.layout_task.is_some() {
            return;
        }
        let diff = self.loaded.as_ref().map(|loaded| loaded.diff.clone());
        let mut file_changed = false;
        let mut landed_hunk = None;
        {
            let Some(loaded) = &mut self.loaded else {
                return;
            };
            if loaded.rows.is_empty() {
                return;
            }
            let mut anchor = loaded.list.logical_scroll_top().item_ix;
            // On the last screenful, including files too short to scroll,
            // the last navigation target can be below the viewport's top row.
            if loaded.list.is_scrolled_to_end() != Some(false)
                && let Some((file, hunk)) = self.hunk_target
                && let Some(ix) = loaded
                    .rows
                    .iter()
                    .position(|row| *row == Row::Hunk { file, hunk })
            {
                anchor = anchor.max(ix);
            }
            let target = if delta < 0 {
                rows::previous_hunk_row(&loaded.rows, anchor)
            } else {
                rows::next_hunk_row(&loaded.rows, anchor)
            };
            if let Some(ix) = target {
                let file = loaded.rows[ix].file();
                file_changed = loaded.selected_file != file;
                landed_hunk = loaded.rows.get(ix).and_then(|row| match *row {
                    Row::Hunk { file, hunk } => Some((file, hunk)),
                    _ => None,
                });
                loaded.selected_file = file;
                loaded.list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: px(0.),
                });
            }
        }
        if landed_hunk.is_none() && self.single_file {
            let loaded = self.loaded.as_ref().unwrap();
            let current = loaded.selected_file;
            let target = if delta < 0 {
                loaded
                    .file_map
                    .iter()
                    .rev()
                    .copied()
                    .find(|&i| i < current && !loaded.diff.files[i].hunks.is_empty())
            } else {
                loaded
                    .file_map
                    .iter()
                    .copied()
                    .find(|&i| i > current && !loaded.diff.files[i].hunks.is_empty())
            };
            if let Some(file) = target.filter(|file| !self.composer_on_other_file(*file)) {
                let hunk = if delta < 0 {
                    loaded.diff.files[file].hunks.len() - 1
                } else {
                    0
                };
                self.loaded.as_mut().unwrap().selected_file = file;
                self.scroll_x = 0.;
                file_changed = true;
                landed_hunk = Some((file, hunk));
                self.schedule_rows_index(ScrollAfterIndex::Hunk(file, hunk), cx);
            }
        }
        if file_changed {
            self.selection = None;
            self.keyboard_cursor = None;
        }
        if let (Some(diff), Some((file, hunk))) = (&diff, landed_hunk) {
            self.hunk_target = Some((file, hunk));
            self.keyboard_cursor = selection::first_line_of_hunk(diff, file, hunk);
        }
        if self.loaded.is_some() {
            cx.notify();
        }
    }

    fn set_answers_hidden(&mut self, hide: bool, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let key = loaded.answer_scope();
        if hide {
            for n in self.notes.iter().filter(|n| notes_ui::is_resolved(n)) {
                self.store
                    .read_replies
                    .insert(n.id.clone(), n.updated_at.clone());
            }
            let ids = self.store.hidden_answers.entry(key).or_default();
            ids.extend(
                self.notes
                    .iter()
                    .filter(|n| notes_ui::is_resolved(n))
                    .map(|n| n.id.clone()),
            );
            self.answer_id = None;
        } else {
            self.store.hidden_answers.remove(&key);
        }
        self.save_store(cx);
        self.sync_list_for_notes();
        cx.notify();
    }

    fn visible_answers(&self) -> Vec<&Note> {
        let hidden = self.loaded.as_ref().and_then(|l| l.hidden(&self.store));
        self.notes
            .iter()
            .filter(|n| {
                (n.answer.is_some() || n.reply.is_some()) && !notes_ui::is_hidden(n, hidden)
            })
            .collect()
    }

    fn step_answer(&mut self, previous: bool, cx: &mut Context<Self>) {
        let answers = self.visible_answers();
        if answers.is_empty() {
            return;
        }
        let current = answers
            .iter()
            .position(|n| self.answer_id.as_ref() == Some(&n.id));
        let index = if previous {
            (current.unwrap_or(0) + answers.len() - 1) % answers.len()
        } else {
            current.map_or(0, |i| (i + 1) % answers.len())
        };
        let note = answers[index];
        let marker = self
            .loaded
            .as_ref()
            .and_then(|l| resolve_in_diff(&note.anchor, &l.diff));
        let id = note.id.clone();
        self.read_reply(&id, cx);
        self.answer_id = Some(id);
        self.pane.open = false;
        cx.notify();
        let Some(marker) = marker else {
            return;
        };
        let pos = Position {
            file: marker.file,
            hunk: marker.hunk,
            line: marker.end_row,
            side: marker.side,
        };
        self.jump_to_line(pos, cx);
    }

    fn jump_to_line(&mut self, pos: Position, cx: &mut Context<Self>) {
        // Keep an inline composer visible on its page. The Answers panel can
        // still show the selected response without jumping to its anchor.
        if self.single_file && self.composer_on_other_file(pos.file) {
            return;
        }
        let loaded = self.loaded.as_mut().unwrap();
        self.hunk_target = None;
        self.selection = None;
        self.keyboard_cursor = Some(pos);
        self.scroll_x = 0.;
        let change_page = self.single_file && loaded.selected_file != pos.file;
        loaded.selected_file = pos.file;
        if change_page || self.layout_task.is_some() {
            self.schedule_rows_index(ScrollAfterIndex::Answer(pos), cx);
        } else if let Some(item_ix) = row_for_position(&loaded.rows, pos) {
            loaded.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    fn previous_hunk(&mut self, cx: &mut Context<Self>) {
        self.step_hunk(-1, cx);
    }

    fn next_hunk(&mut self, cx: &mut Context<Self>) {
        self.step_hunk(1, cx);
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
                    .child(
                        Label::new("Run diff-tool in a Git repository to start the local service and print a review link.")
                            .text_xs()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Label::new("Review link").text_sm())
                            .child(Input::new(&self.link).aria_label("Review link")),
                    )
                    .child(ui::pulse(
                        "connect",
                        Button::new("connect")
                            .primary()
                            .label(if loading { "Connecting…" } else { "Open review" })
                            .disabled(loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::mark_press("connect");
                                this.connect(window, cx);
                            })),
                    ))
                    .children(failed.map(|message| {
                        div().text_color(theme.danger).child(message)
                    }))
                    .child(self.setup.clone()),
            )
    }

    fn render_loaded(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = self.loaded.as_ref().expect("loaded phase");
        let theme = cx.theme().clone();
        let diff = loaded.diff.clone();
        let viewport = f32::from(window.viewport_size().width);
        let compact = viewport < 860.;
        let collapsed = self.rail_collapsed(window);
        let rail_width = if collapsed {
            36.
        } else {
            Self::fit_rail(f32::from(self.store.rail_width.unwrap_or(286)), viewport)
        };
        let wide = viewport - rail_width >= 844.;
        let pane_open = self.pane.open && self.composer.is_none();
        let full_pane = pane_open && !wide;
        let pane_width = if pane_open && wide {
            review_pane::width(self.store.review_width, viewport - rail_width)
        } else {
            0.
        };
        let indexed = loaded.rows.clone();
        let file_map = loaded.file_map.clone();
        let split = self.split;
        let rows_split = loaded.rows_split;
        let wrap = self.store.wrap;
        let single_file = self.single_file;
        let selected_file = loaded.selected_file;
        let selection = self.selection;
        let copy_enabled = selection.is_some();
        let entity = cx.entity().clone();
        // The rail's list closure owns one handle; the popovers reuse another.
        let rail_entity = entity.clone();
        let symbol = self.symbol_handler(cx);
        let select: paint::SelectHandler = {
            let watcher = cx.entity().downgrade();
            let focus = self.diff_focus.clone();
            Rc::new(move |position, extend, window, cx| {
                window.focus(&focus, cx);
                if let Some(view) = watcher.upgrade() {
                    view.update(cx, |view, cx| view.select_at(position, extend, cx));
                }
            })
        };

        let repo = &loaded.bootstrap.repo;
        let summary = &diff.summary;
        let reviewed_count = loaded
            .reviewed
            .iter()
            .filter(|id| diff.files.iter().any(|f| &f.id == *id))
            .count();
        let reviewed_set: Rc<std::collections::HashSet<String>> =
            Rc::new(loaded.reviewed.iter().cloned().collect());
        let files_label = if self.file_query.is_empty() {
            format!("Files {} · {} reviewed", diff.files.len(), reviewed_count)
        } else {
            format!(
                "Files {}/{} · {} reviewed",
                file_map.len(),
                diff.files.len(),
                reviewed_count
            )
        };
        let rail_list: gpui::AnyElement = if file_map.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .px_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if diff.files.is_empty() {
                    "No changed files in this diff"
                } else {
                    "No matching files"
                })
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    list(loaded.file_list.clone(), {
                        let diff = diff.clone();
                        let reviewed_set = reviewed_set.clone();
                        let rail_theme = theme.clone();
                        let file_map = file_map.clone();
                        move |ix, _, _cx| {
                            let Some(&file_ix) = file_map.get(ix) else {
                                return div().into_any_element();
                            };
                            let file = &diff.files[file_ix];
                            let letter = paint::status_letter(file.status);
                            let path = if file.new_path.is_empty() {
                                file.old_path.as_str()
                            } else {
                                file.new_path.as_str()
                            };
                            let target = rail_entity.clone();
                            let toggle_target = rail_entity.clone();
                            let is_reviewed = reviewed_set.contains(&file.id);
                            let file_id = file.id.clone();
                            let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
                            let status_color = match letter {
                                "A" => rail_theme.success,
                                "D" => rail_theme.danger,
                                _ => rail_theme.muted_foreground,
                            };
                            let item = div()
                                .id(("file", file_ix))
                                .debug_selector(move || format!("rail-file-{file_ix}"))
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .border_l_2()
                                .border_color(if file_ix == selected_file {
                                    rail_theme.primary
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(rail_theme.muted))
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .h(px(46.))
                                .text_sm()
                                .cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    target.update(cx, |view, cx| {
                                        view.goto_file(file_ix, cx);
                                        let _ = window;
                                    });
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .w(px(14.))
                                        .text_xs()
                                        .text_center()
                                        .text_color(status_color)
                                        .child(letter),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .w_full()
                                                .truncate()
                                                .when(is_reviewed, |s| {
                                                    s.text_color(rail_theme.muted_foreground)
                                                })
                                                .child(name.to_owned()),
                                        )
                                        .when(!directory.is_empty(), |s| {
                                            s.child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(rail_theme.muted_foreground)
                                                    .child(directory.to_owned()),
                                            )
                                        }),
                                )
                                .child({
                                    let press_id = format!("rev-{file_ix}");
                                    let press_for_click = press_id.clone();
                                    ui::pulse(
                                        &press_id,
                                        Button::new(press_id.clone())
                                            .small()
                                            .flex_none()
                                            .min_w(px(64.))
                                            .accessibility_label(format!(
                                                "{} {path}",
                                                if is_reviewed {
                                                    "Mark unviewed"
                                                } else {
                                                    "Mark viewed"
                                                }
                                            ))
                                            .tooltip(if is_reviewed {
                                                "Mark unviewed"
                                            } else {
                                                "Mark viewed"
                                            })
                                            .ghost()
                                            .debug_selector(move || {
                                                format!("review-count-{file_ix}")
                                            })
                                            .label(format!(
                                                "{} {} {}",
                                                if is_reviewed { "✓" } else { "☐" },
                                                ui::format_additions(file.additions),
                                                ui::format_deletions(file.deletions)
                                            ))
                                            .on_click(move |_, _, cx| {
                                                ui::mark_press(&press_for_click);
                                                toggle_target.update(cx, |view, cx| {
                                                    view.toggle_reviewed(&file_id, cx)
                                                });
                                            }),
                                    )
                                });
                            if file_ix == selected_file {
                                item.bg(rail_theme.primary.opacity(0.10)).into_any_element()
                            } else {
                                item.into_any_element()
                            }
                        }
                    })
                    .w_full()
                    .min_w_0()
                    .flex_1()
                    .min_h_0(),
                )
                .into_any_element()
        };
        let rail = if collapsed {
            div()
                .w(px(36.))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .py_2()
                .border_r_1()
                .border_color(theme.border)
                .child(ui::pulse(
                    "rail-toggle",
                    Button::new("rail-toggle")
                        .ghost()
                        .small()
                        .label("»")
                        .accessibility_label("Expand file list")
                        .tooltip("Expand file list")
                        .debug_selector(|| "rail-expand".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            ui::mark_press("rail-toggle");
                            this.toggle_rail(window, cx)
                        })),
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{}/{}", file_map.len(), diff.files.len())),
                )
        } else {
            div()
                .w(px(rail_width))
                .bg(theme.muted.opacity(0.23))
                .overflow_hidden()
                .flex_none()
                .flex()
                .flex_col()
                .min_h_0()
                .border_r_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .pl_3()
                        .pr_1()
                        .py_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(files_label),
                        )
                        .child(ui::pulse(
                            "rail-toggle",
                            Button::new("rail-toggle")
                                .ghost()
                                .small()
                                .label("«")
                                .accessibility_label("Collapse file list")
                                .tooltip("Collapse file list")
                                .debug_selector(|| "rail-collapse".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    ui::mark_press("rail-toggle");
                                    this.toggle_rail(window, cx)
                                })),
                        )),
                )
                .child(
                    div()
                        .px_3()
                        .pb_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.file_filter).aria_label("Find a file")),
                        )
                        .children(
                            Kbd::global_binding_for_action(&keys::FocusFileSearch, window)
                                .map(Kbd::outline),
                        ),
                )
                .child(rail_list)
        };

        // The comparison, view and session pickers are consolidated into the
        // toolbar as popovers, so a laptop window never wraps controls into
        // clipped rows.
        let worktree = self
            .connection
            .as_ref()
            .and_then(Connection::selected_worktree);
        let linked = worktree.and_then(|path| {
            self.worktrees
                .as_ref()?
                .iter()
                .find(|entry| entry.path == path)
        });
        let branch = linked.map_or(repo.branch.as_str(), |entry| entry.branch.as_str());
        let context = match linked {
            Some(entry) if entry.name != branch && entry.name != repo.name => {
                format!("{} / {branch}", entry.name)
            }
            _ => branch.to_owned(),
        };
        let accent = ui::accent(theme.mode.is_dark());
        let session_label = self
            .connection
            .as_ref()
            .map(|connection| match &self.selected_session {
                SelectedSession::Session(id) => {
                    let name = connection
                        .sessions(&loaded.bootstrap)
                        .iter()
                        .find(|session| &session.id == id)
                        .and_then(|session| session.name.clone())
                        .unwrap_or_else(|| id.chars().take(12).collect::<String>());
                    if id.starts_with("pi:") && !name.starts_with("Pi · ") {
                        format!("Pi · {name}")
                    } else {
                        name
                    }
                }
                SelectedSession::Manual => "Clipboard".to_string(),
                SelectedSession::Unselected => "Recipient".to_string(),
            })
            .unwrap_or_else(|| "Recipient".to_string());
        let active_turn = loaded
            .comparison_turn
            .as_ref()
            .and_then(|id| loaded.bootstrap.turns.iter().find(|t| &t.id == id));
        let comparison_label =
            if let Some(turn) = active_turn.filter(|_| diff.source == DiffSource::Turn) {
                timeline_turn_label(turn)
            } else if diff.label.is_empty() {
                format!("{} vs {}", diff.target, diff.base)
            } else {
                diff.label.clone()
            };
        let limit_label = |text: String, limit: usize| {
            if text.chars().count() > limit {
                format!("{}…", text.chars().take(limit - 1).collect::<String>())
            } else {
                text
            }
        };
        let comparison_label = limit_label(comparison_label, if compact { 16 } else { 28 });
        let session_label = limit_label(session_label, if compact { 10 } else { 18 });
        let view_label = if split { "Split" } else { "Unified" };
        let entity_for_content = entity.clone();
        let entity_for_compare_open = entity.clone();
        let compare_popover = Popover::new("compare-picker")
            .open(self.compare_open)
            .trigger(
                menus::toolbar_button("compare", "icons/git-compare.svg", &comparison_label, cx)
                    .bg(theme.muted.opacity(0.65))
                    .debug_selector(|| "compare-picker".into()),
            )
            .on_open_change(move |open, _, cx| {
                entity_for_compare_open.update(cx, |this, cx| {
                    this.compare_open = *open;
                    this.show_worktrees = false;
                    this.picking_ref = None;
                    cx.notify();
                    if *open {
                        this.refresh_turns(cx);
                    }
                    if *open && !this.worktrees_loading {
                        this.load_worktrees(cx);
                    }
                });
            })
            .content(move |_, window, cx| compare_content(&entity_for_content, window, cx));
        let entity_for_view = entity.clone();
        let view_popover = Popover::new("view-picker")
            .trigger(
                menus::toolbar_button(
                    "view",
                    if split {
                        "icons/columns-2.svg"
                    } else {
                        "icons/rows-2.svg"
                    },
                    view_label,
                    cx,
                )
                .debug_selector(|| "view-picker".into()),
            )
            .content(move |_, _, cx| view_content(&entity_for_view, cx));
        let entity_for_session = entity.clone();
        let session_popover = self.connection.is_some().then(|| {
            Popover::new("session-picker")
                .trigger(
                    menus::toolbar_button("session", "icons/send.svg", &session_label, cx)
                        .tooltip("Destination for new drafts")
                        .debug_selector(|| "session-picker".into()),
                )
                .content(move |_, _, cx| {
                    let review = entity_for_session.read(cx);
                    let Some(loaded) = review.loaded.as_ref() else {
                        return div().into_any_element();
                    };
                    review
                        .timeline_element(loaded, &entity_for_session, cx)
                        .unwrap_or_else(|| div().into_any_element())
                })
        });
        let poll_banner =
            (self.poll_notes_error.is_some() || self.poll_diff_error.is_some()).then(|| {
                (
                    Some("poll-status-banner"),
                    "Connection lost — retrying…".to_string(),
                    theme.warning,
                )
            });
        let status_items: Vec<(Option<&'static str>, String, gpui::Hsla)> = [
            self.switch_error.clone().map(|m| (None, m, theme.danger)),
            self.notes_error.clone().map(|m| (None, m, theme.danger)),
            self.ref_error.clone().map(|m| (None, m, theme.danger)),
            self.worktree_error.clone().map(|m| (None, m, theme.danger)),
            self.state_warning
                .map(|m| (None, m.to_string(), theme.danger)),
            poll_banner,
            self.notes_notice
                .clone()
                .map(|m| (None, m, theme.muted_foreground)),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mode_label = if compact && !self.visible_answers().is_empty() {
            String::new()
        } else if diff.files.is_empty() {
            "No files".to_string()
        } else if single_file {
            format!("File {} of {}", selected_file + 1, diff.files.len())
        } else {
            format!("Continuous · {} files", diff.files.len())
        };
        // Bottom navigation bar: one quiet row that keeps the mode label
        // and the step actions visible on a laptop window.
        let drafts = self
            .notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft)
            .count();
        let answers = self.visible_answers();
        let active_answer = answers
            .iter()
            .position(|n| self.answer_id.as_ref() == Some(&n.id));
        let nav_bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(mode_label),
            )
            .when(!compact && summary.files > 0, |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mr_3()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .child(
                            div()
                                .text_color(theme.success)
                                .child(ui::format_additions(summary.additions)),
                        )
                        .child(
                            div()
                                .text_color(theme.danger)
                                .child(ui::format_deletions(summary.deletions)),
                        ),
                )
            })
            .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
            .when(!answers.is_empty() && !pane_open, |bar| {
                bar.child(ui::pulse(
                    "answers",
                    Button::new("answers")
                        .accessibility_label("Browse agent responses")
                        .small()
                        .ghost()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_color(accent)
                                .child("Answers")
                                .child(
                                    div()
                                        .px_1()
                                        .rounded(theme.radius)
                                        .bg(accent.opacity(0.13))
                                        .child(answers.len().to_string()),
                                ),
                        )
                        .debug_selector(|| "answers".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            ui::mark_press("answers");
                            this.step_answer(false, cx)
                        })),
                ))
            })
            .child(ui::pulse(
                "batch",
                Button::new("batch")
                    .small()
                    .outline()
                    .label(format!("Batch ({drafts})"))
                    .disabled(
                        drafts == 0
                            || self.copy_drafts_task.is_some()
                            || self.note_action_busy.is_some()
                            || self.composer.is_some()
                            || self.switching,
                    )
                    .debug_selector(|| "batch".into())
                    .on_click(cx.listener(|view, _, _, cx| {
                        ui::mark_press("batch");
                        view.open_delivery(cx)
                    })),
            ))
            .child(ui::pulse(
                "copy-selection",
                Button::new("copy-selection")
                    .small()
                    .outline()
                    .label(if compact { "Copy" } else { "Copy selection" })
                    .disabled(!copy_enabled)
                    .debug_selector(|| "copy-selection".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        ui::mark_press("copy-selection");
                        this.copy_selection(cx);
                    })),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::pulse(
                        "prev-file",
                        Button::new("prev-file")
                            .small()
                            .outline()
                            .label("Prev file")
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::mark_press("prev-file");
                                this.previous_file(cx);
                                this.diff_focus.focus(window, cx);
                            })),
                    ))
                    .children(
                        Kbd::binding_for_action(&keys::PreviousFile, Some(DIFF_CONTEXT), window)
                            .filter(|_| !compact)
                            .map(Kbd::outline),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::pulse(
                        "next-file",
                        Button::new("next-file")
                            .small()
                            .outline()
                            .label("Next file")
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::mark_press("next-file");
                                this.next_file(cx);
                                this.diff_focus.focus(window, cx);
                            })),
                    ))
                    .children(
                        Kbd::binding_for_action(&keys::NextFile, Some(DIFF_CONTEXT), window)
                            .filter(|_| !compact)
                            .map(Kbd::outline),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::pulse(
                        "prev-hunk",
                        Button::new("prev-hunk")
                            .small()
                            .outline()
                            .label("Prev hunk")
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::mark_press("prev-hunk");
                                this.previous_hunk(cx);
                                this.diff_focus.focus(window, cx);
                            })),
                    ))
                    .children(
                        Kbd::binding_for_action(&keys::PreviousHunk, Some(DIFF_CONTEXT), window)
                            .filter(|_| !compact)
                            .map(Kbd::outline),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::pulse(
                        "next-hunk",
                        Button::new("next-hunk")
                            .small()
                            .outline()
                            .label("Next hunk")
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::mark_press("next-hunk");
                                this.next_hunk(cx);
                                this.diff_focus.focus(window, cx);
                            })),
                    ))
                    .children(
                        Kbd::binding_for_action(&keys::NextHunk, Some(DIFF_CONTEXT), window)
                            .filter(|_| !compact)
                            .map(Kbd::outline),
                    ),
            );

        let comment: paint::CommentHandler = {
            let watcher = cx.entity().downgrade();
            Rc::new(move |position, extend, window, cx| {
                if let Some(view) = watcher.upgrade() {
                    view.update(cx, |view, cx| {
                        view.on_comment_click(position, extend, window, cx);
                    });
                }
            })
        };
        let notes: Rc<Vec<Note>> = Rc::new(self.notes.clone());
        let note_layout: Rc<NoteLayout> = Rc::new(notes_ui::place_visible_notes(
            &notes,
            &diff,
            &indexed,
            loaded.hidden(&self.store),
        ));
        let permitted_sessions: Rc<Vec<diff_tool_native::wire::Session>> = Rc::new(
            self.connection
                .as_ref()
                .map(|conn| {
                    conn.sessions(&loaded.bootstrap)
                        .into_iter()
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        );
        let active_session = self.selected_session.clone();
        let busy_action = self.note_action_busy.clone();
        let composer_entity = self.composer.as_ref().map(|s| s.entity.clone());
        let composer_editing_id = self
            .composer
            .as_ref()
            .and_then(|s| s.editing.as_ref())
            .map(|e| e.id.clone());
        let composer_row_ix = self.composer_row_index();
        let composer_detached_id = self.composer.as_ref().and_then(|s| match &s.target {
            ComposerAnchorTarget::DetachedNote(id) => Some(id.clone()),
            ComposerAnchorTarget::Position(_) => None,
        });
        let composer_side = self.composer.as_ref().and_then(|s| match &s.target {
            ComposerAnchorTarget::Position(pos) => Some(pos.side),
            ComposerAnchorTarget::DetachedNote(_) => None,
        });
        let has_detached_new_composer = composer_detached_id.as_deref() == Some("");

        let pane_indices = self.pane_notes(loaded);
        let unread = pane_indices
            .iter()
            .filter(|&&i| self.is_unread(&self.notes[i]))
            .count();
        let review_panel =
            pane_open.then(|| self.review_panel(&pane_indices, &note_layout, pane_width, cx));
        let build_note_card = {
            let answer_id = self.answer_id.clone();
            let allow_jump = self.composer.is_none();
            let unread_ids: std::collections::HashSet<_> = self
                .notes
                .iter()
                .filter(|n| self.is_unread(n))
                .map(|n| n.id.clone())
                .collect();
            let entity = entity.clone();
            let note_layout = note_layout.clone();
            let permitted_sessions = permitted_sessions.clone();
            let active_session = active_session.clone();
            let busy_action = busy_action.clone();
            Rc::new(
                move |note_ix: usize, note: &Note, show_anchor_snippet: bool, cx: &App| {
                    if pane_open {
                        let id = note.id.clone();
                        let entity = entity.clone();
                        let press_id = format!("compact-note-{id}");
                        let press_for_click = press_id.clone();
                        return ui::pulse(
                            &press_id,
                            Button::new(press_id.clone())
                                .small()
                                .ghost()
                                .label(format!(
                                    "{} · {}",
                                    notes_ui::mode_badge_label(note.mode),
                                    notes_ui::status_badge_label(note)
                                ))
                                .on_click(move |_, _, cx| {
                                    ui::mark_press(&press_for_click);
                                    entity.update(cx, |v, cx| v.compact_note(&id, cx))
                                }),
                        );
                    }
                    let session_refs: Vec<&diff_tool_native::wire::Session> =
                        permitted_sessions.iter().collect();
                    let target_label = notes_ui::note_target_diff_label(
                        note.session_id.as_deref(),
                        &active_session,
                        &session_refs,
                    );
                    let relocated_hint = note_layout.relocated_hints.get(&note_ix).cloned();
                    let busy = busy_action.is_some();
                    let sending = matches!(
                        &busy_action,
                        Some((id, NoteActionKind::Sending)) if id == &note.id
                    );
                    let has_session = note_has_session(note);
                    let draft_actions = note.status == NoteStatus::Draft && !show_anchor_snippet;
                    let send_label = draft_actions.then_some(if has_session {
                        if sending { "Sending…" } else { "Send" }
                    } else {
                        "Copy"
                    });
                    let on_send = draft_actions.then(|| {
                        let entity = entity.clone();
                        let note_id = note.id.clone();
                        Rc::new(move |_window: &mut Window, cx: &mut App| {
                            entity.update(cx, |view, cx| {
                                if has_session {
                                    view.send_one_draft(&note_id, cx);
                                } else {
                                    view.copy_one_draft(&note_id, cx);
                                }
                            });
                        }) as notes_ui::NoteCallback
                    });
                    let preview_label = (draft_actions && has_session).then_some("Preview");
                    let on_preview = (draft_actions && has_session).then(|| {
                        let entity = entity.clone();
                        let note_id = note.id.clone();
                        Rc::new(move |_window: &mut Window, cx: &mut App| {
                            entity.update(cx, |view, cx| {
                                view.preview_one_draft(&note_id, cx);
                            });
                        }) as notes_ui::NoteCallback
                    });
                    let on_edit = (note.status == NoteStatus::Draft).then(|| {
                        let entity = entity.clone();
                        let note = note.clone();
                        Rc::new(move |window: &mut Window, cx: &mut App| {
                            entity.update(cx, |view, cx| {
                                view.open_composer_for_edit(note.clone(), window, cx);
                            });
                        }) as notes_ui::NoteCallback
                    });
                    let on_delete = (note.status == NoteStatus::Draft).then(|| {
                        let entity = entity.clone();
                        let note_id = note.id.clone();
                        Rc::new(move |_window: &mut Window, cx: &mut App| {
                            entity.update(cx, |view, cx| {
                                view.delete_note(note_id.clone(), cx);
                            });
                        }) as notes_ui::NoteCallback
                    });
                    let on_cancel_queued = (note.status == NoteStatus::Queued).then(|| {
                        let entity = entity.clone();
                        let note_id = note.id.clone();
                        Rc::new(move |_window: &mut Window, cx: &mut App| {
                            entity.update(cx, |view, cx| {
                                view.cancel_queued_note(note_id.clone(), cx);
                            });
                        }) as notes_ui::NoteCallback
                    });
                    let card = notes_ui::render_note_card(
                        NoteCardProps {
                            note,
                            active: answer_id.as_ref() == Some(&note.id),
                            target_label,
                            relocated_hint,
                            busy,
                            show_anchor_snippet,
                            send_label,
                            on_send,
                            preview_label,
                            on_preview,
                            on_edit,
                            on_delete,
                            on_cancel_queued,
                        },
                        cx,
                    );
                    if !allow_jump || show_anchor_snippet {
                        return card;
                    }
                    let id = note.id.clone();
                    let entity = entity.clone();
                    let marker_press_id = format!("open-review-{id}");
                    let marker_press_for_click = marker_press_id.clone();
                    let marker = ui::pulse(
                        &marker_press_id,
                        Button::new(marker_press_id.clone())
                            .small()
                            .ghost()
                            .label(if unread_ids.contains(&id) {
                                "● New"
                            } else {
                                "Review"
                            })
                            .tooltip("Show in Review")
                            .accessibility_label(format!(
                                "Open {} in Review",
                                notes_ui::format_anchor_label(&note.anchor)
                            ))
                            .debug_selector({
                                let id = id.clone();
                                move || format!("open-review-{id}")
                            })
                            .on_click(move |_, window, cx| {
                                ui::mark_press(&marker_press_for_click);
                                entity.update(cx, |v, cx| {
                                    v.toggle_review_pane(window, cx);
                                    v.compact_note(&id, cx);
                                })
                            }),
                    );
                    if viewport - rail_width < 640. {
                        div()
                            .flex()
                            .flex_col()
                            .child(marker)
                            .child(card)
                            .into_any_element()
                    } else {
                        div()
                            .relative()
                            .child(div().absolute().left(px(-78.)).top_1().child(marker))
                            .child(card)
                            .into_any_element()
                    }
                },
            )
        };

        let main = if diff.files.is_empty() {
            let mut empty = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(
                    if diff.source == DiffSource::Worktree
                        && self.poll_diff_error.is_none()
                        && self.delivery.is_none()
                        && self.connection.is_some()
                    {
                        "Waiting for local changes"
                    } else {
                        "No changes in this comparison."
                    },
                );
            if (!pane_open && !note_layout.detached.is_empty()) || has_detached_new_composer {
                let mut detached_items = Vec::new();
                for &note_ix in &note_layout.detached {
                    let note = &notes[note_ix];
                    if composer_detached_id.as_deref() == Some(note.id.as_str())
                        && let Some(composer) = &composer_entity
                    {
                        detached_items.push(composer.clone().into_any_element());
                    } else {
                        detached_items.push(build_note_card(note_ix, note, true, cx));
                    }
                }
                if has_detached_new_composer && let Some(composer) = &composer_entity {
                    detached_items.push(composer.clone().into_any_element());
                }
                empty = empty.child(notes_ui::render_detached_notes_section(detached_items, cx));
            }
            empty.into_any_element()
        } else {
            let max_x = paint::max_scroll_x(
                loaded.highlights.longest_line,
                rows_split,
                viewport - rail_width - 5. - pane_width - if pane_open && wide { 5. } else { 0. },
            );
            let scroll_x = self.scroll_x.min(max_x);
            div()
                .id("code-pane")
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .on_scroll(cx.listener(move |view, event: &gpui::ScrollEvent, _, cx| {
                    if view.docs.clear() {
                        cx.notify();
                    }
                    let delta = event.delta.pixel_delta(px(21.));
                    let dx = f32::from(delta.x);
                    let dy = f32::from(delta.y);
                    if !wrap && dx.abs() > 2. * dy.abs() && dx.abs() >= 1. {
                        view.scroll_x = (view.scroll_x.min(max_x) - dx).clamp(0., max_x);
                        cx.notify();
                    }
                }))
                .debug_selector(|| "code-pane".into())
                .track_focus(&self.diff_focus)
                // Inline inputs are descendants of this pane. Do not expose
                // diff shortcuts to them while they own keyboard focus.
                .when(self.diff_focus.is_focused(window), |pane| {
                    pane.key_context(DIFF_CONTEXT)
                })
                .on_action(
                    cx.listener(|view, _: &keys::NextSymbol, _, cx| {
                        view.keyboard_symbol(false, cx)
                    }),
                )
                .on_action(cx.listener(|view, _: &keys::PreviousSymbol, _, cx| {
                    view.keyboard_symbol(true, cx)
                }))
                .on_action(cx.listener(Self::on_copy_selection))
                .on_action(cx.listener(Self::on_open_composer))
                .on_action(cx.listener(Self::on_next_file))
                .on_action(cx.listener(Self::on_previous_file))
                .on_action(cx.listener(Self::on_next_hunk))
                .on_action(cx.listener(Self::on_previous_hunk))
                .on_action(cx.listener(Self::on_move_selection_down))
                .on_action(cx.listener(Self::on_move_selection_up))
                .on_action(cx.listener(Self::on_extend_selection_down))
                .on_action(cx.listener(Self::on_extend_selection_up))
                // Visible keyboard focus on the code pane, in the one accent
                // the theme defines.
                .when(self.diff_focus.is_focused(window), |el| {
                    el.focus_ring_style(window, cx)
                })
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(
                            list(loaded.list.clone(), {
                                let marker = self.measurement.as_ref().map(|m| m.marker.clone());
                                let main_diff = diff.clone();
                                let highlights = loaded.highlights.clone();
                                let notes = notes.clone();
                                let note_layout = note_layout.clone();
                                let build_note_card = build_note_card.clone();
                                let composer_entity = composer_entity.clone();
                                let composer_editing_id = composer_editing_id.clone();
                                let composer_detached_id = composer_detached_id.clone();
                                let slot_border = theme.border;
                                let hunk_bg = theme.muted.opacity(0.75);
                                let hunk_fg = theme.foreground;
                                let hunk_muted_fg = theme.muted_foreground;
                                let hunk_hover = theme.accent;
                                let hunk_context_watcher = cx.entity().downgrade();
                                let hunk_context_global = self
                                    .connection
                                    .as_ref()
                                    .is_some_and(|connection| connection.expanded_context);
                                let hunk_context_pending = self.hunk_context_pending;
                                let hunk_context_base = loaded.base_diff.clone();
                                let hunk_context_keys = loaded.expanded_hunks.clone();
                                move |ix, _, cx| {
                                    if ix == indexed.len() {
                                        if (pane_open || note_layout.detached.is_empty())
                                            && !has_detached_new_composer
                                        {
                                            return div().into_any_element();
                                        }
                                        let mut detached_items = Vec::new();
                                        for &note_ix in &note_layout.detached {
                                            let note = &notes[note_ix];
                                            if composer_detached_id.as_deref()
                                                == Some(note.id.as_str())
                                                && let Some(composer) = &composer_entity
                                            {
                                                detached_items
                                                    .push(composer.clone().into_any_element());
                                            } else {
                                                detached_items
                                                    .push(build_note_card(note_ix, note, true, cx));
                                            }
                                        }
                                        if has_detached_new_composer
                                            && let Some(composer) = &composer_entity
                                        {
                                            detached_items
                                                .push(composer.clone().into_any_element());
                                        }
                                        return notes_ui::render_detached_notes_section(
                                            detached_items,
                                            cx,
                                        );
                                    }
                                    let Some(&row_item) = indexed.get(ix) else {
                                        return div().into_any_element();
                                    };
                                    let view = paint::RowView {
                                        split: rows_split,
                                        wrap,
                                        scroll_x,
                                        row_ix: ix,
                                        highlights: Some(highlights.as_ref()),
                                        selection: selection.as_ref(),
                                        select: Some(&select),
                                        comment: Some(&comment),
                                        symbol: symbol.as_ref(),
                                    };
                                    let mut code_row = paint::row(&main_diff, row_item, view, cx);
                                    if let Row::Hunk { file, hunk } = row_item {
                                        let key =
                                            hunk_context_base.files.get(file).and_then(|entry| {
                                                entry.hunks.get(hunk).map(|block| {
                                                    hunk_context::hunk_key(entry, block)
                                                })
                                            });
                                        let expanded = key
                                            .as_ref()
                                            .is_some_and(|key| hunk_context_keys.contains(key));
                                        let pending = hunk_context_pending == Some((file, hunk));
                                        let label = if hunk_context_global {
                                            "20 context lines"
                                        } else if pending {
                                            "Loading…"
                                        } else if expanded {
                                            "Less context"
                                        } else {
                                            "More context"
                                        };
                                        let interactive = !hunk_context_global && !pending;
                                        let watcher = hunk_context_watcher.clone();
                                        let selector = format!("hunk-context-{file}-{hunk}");
                                        let toggle_selector =
                                            format!("hunk-context-toggle-{file}-{hunk}");
                                        let button = div()
                                            .id(selector.clone())
                                            .role(gpui::Role::Button)
                                            .aria_label(label)
                                            .debug_selector(move || selector.clone())
                                            .text_xs()
                                            .line_height(px(14.))
                                            .px_1p5()
                                            .rounded(theme.radius)
                                            .bg(hunk_bg)
                                            .text_color(if interactive {
                                                hunk_fg
                                            } else {
                                                hunk_muted_fg
                                            })
                                            .child(
                                                div()
                                                    .id(toggle_selector.clone())
                                                    .debug_selector(move || toggle_selector.clone())
                                                    .child(label),
                                            );
                                        let button = if interactive {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.bg(hunk_hover))
                                                .active(|style| style.opacity(0.6))
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    if let Some(view) = watcher.upgrade() {
                                                        view.update(cx, |view, cx| {
                                                            view.toggle_hunk_context(
                                                                file, hunk, cx,
                                                            );
                                                        });
                                                    }
                                                })
                                        } else {
                                            button
                                        };
                                        code_row = div()
                                            .relative()
                                            .w_full()
                                            .child(code_row)
                                            .child(
                                                div()
                                                    .absolute()
                                                    .right_2()
                                                    .top_0()
                                                    .bottom_0()
                                                    .flex()
                                                    .items_center()
                                                    .child(button),
                                            )
                                            .into_any_element();
                                    }
                                    if let Some(marker) = &marker {
                                        code_row = marker.observe(ix, code_row);
                                    }
                                    let row_notes = note_layout.by_row.get(&ix);
                                    let has_composer =
                                        composer_row_ix == Some(ix) && composer_entity.is_some();
                                    if row_notes.is_none() && !has_composer {
                                        return code_row;
                                    }
                                    let slot = if rows_split
                                        && (pane_open || viewport - rail_width >= 1040.)
                                    {
                                        let mut left_items: Vec<gpui::AnyElement> = Vec::new();
                                        let mut right_items: Vec<gpui::AnyElement> = Vec::new();
                                        if let Some(note_indices) = row_notes {
                                            for &note_ix in note_indices {
                                                let note = &notes[note_ix];
                                                let side = note_layout
                                                    .sides
                                                    .get(&note_ix)
                                                    .copied()
                                                    .unwrap_or(AnchorSide::New);
                                                let el = if composer_editing_id.as_deref()
                                                    == Some(note.id.as_str())
                                                    && has_composer
                                                    && let Some(composer) = &composer_entity
                                                {
                                                    composer.clone().into_any_element()
                                                } else {
                                                    build_note_card(note_ix, note, false, cx)
                                                };
                                                match side {
                                                    AnchorSide::Old => left_items.push(el),
                                                    AnchorSide::New => right_items.push(el),
                                                }
                                            }
                                        }
                                        if has_composer
                                            && composer_editing_id.is_none()
                                            && let Some(composer) = &composer_entity
                                        {
                                            match composer_side.unwrap_or(AnchorSide::New) {
                                                AnchorSide::Old => left_items
                                                    .push(composer.clone().into_any_element()),
                                                AnchorSide::New => right_items
                                                    .push(composer.clone().into_any_element()),
                                            }
                                        }
                                        let mut left_col = div()
                                            .w(gpui::relative(0.5))
                                            .flex_none()
                                            .min_w_0()
                                            .border_r_1()
                                            .border_color(slot_border);
                                        if !left_items.is_empty() {
                                            left_col = left_col
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .pl(px(96.))
                                                .pr_4()
                                                .py_2()
                                                .debug_selector(move || {
                                                    format!("note-slot-{ix}-old")
                                                })
                                                .children(left_items);
                                        }
                                        let mut right_col =
                                            div().w(gpui::relative(0.5)).flex_none().min_w_0();
                                        if !right_items.is_empty() {
                                            right_col = right_col
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .pl(px(96.))
                                                .pr_4()
                                                .py_2()
                                                .debug_selector(move || {
                                                    format!("note-slot-{ix}-new")
                                                })
                                                .children(right_items);
                                        }
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_stretch()
                                            .child(left_col)
                                            .child(right_col)
                                    } else {
                                        let mut slot = div()
                                            .w_full()
                                            .max_w(px(820.))
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .pl(px(if viewport - rail_width < 640. {
                                                12.
                                            } else {
                                                116.
                                            }))
                                            .pr_4()
                                            .py_2();
                                        if let Some(note_indices) = row_notes {
                                            for &note_ix in note_indices {
                                                let note = &notes[note_ix];
                                                if composer_editing_id.as_deref()
                                                    == Some(note.id.as_str())
                                                    && has_composer
                                                    && let Some(composer) = &composer_entity
                                                {
                                                    slot = slot.child(composer.clone());
                                                } else {
                                                    slot = slot.child(build_note_card(
                                                        note_ix, note, false, cx,
                                                    ));
                                                }
                                            }
                                        }
                                        if has_composer
                                            && composer_editing_id.is_none()
                                            && let Some(composer) = &composer_entity
                                        {
                                            slot = slot.child(composer.clone());
                                        }
                                        slot
                                    };
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .child(code_row)
                                        .child(slot)
                                        .into_any_element()
                                }
                            })
                            .flex_1()
                            .min_h_0(),
                        )
                        .child(keep_scrollbar_height_hints(&loaded.list))
                        .child(
                            gpui_kit::base::Scrollbar::vertical(&loaded.list)
                                .mode(gpui_kit::base::ScrollbarMode::Always),
                        ),
                )
                .children(self.docs.panel(cx))
                .into_any_element()
        };

        // Keep the repository visible when a generated worktree name is long.
        let toolbar = div()
            .flex_none()
            .h(px(40.))
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mr_2()
                    .text_sm()
                    .child(
                        menus::glyph("icons/folder-git.svg")
                            .size(px(17.))
                            .text_color(accent),
                    )
                    .child(
                        div()
                            .max_w(px(if compact { 110. } else { 210. }))
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(repo.name.clone()),
                    )
                    .when(!compact && !context.is_empty(), |left| {
                        left.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .ml_1()
                                .text_color(theme.muted_foreground)
                                .child(div().text_color(theme.muted_foreground).child("/"))
                                .child(div().flex_1().min_w_0().truncate().child(context)),
                        )
                    }),
            )
            .when(!compact, |bar| {
                bar.child(ui::pulse(
                    "search-diff",
                    Button::new("search-diff")
                        .ghost()
                        .small()
                        .h(px(28.))
                        .accessibility_label("Search in files")
                        .tooltip("Search in files")
                        .child(menus::glyph("icons/search.svg").text_color(theme.muted_foreground))
                        .on_click(cx.listener(|view, _, window, cx| {
                            ui::mark_press("search-diff");
                            view.open_search(&keys::SearchDiff, window, cx)
                        })),
                ))
            })
            .child(compare_popover)
            .child(view_popover)
            .child(div().mx_1().w(px(1.)).h(px(16.)).bg(theme.border))
            .children(session_popover)
            .when(
                self.selected_session == SelectedSession::Manual
                    && self.connection.is_some()
                    && !compact,
                |bar| {
                    let entity = entity.clone();
                    bar.child(ui::pulse(
                        "copy-all-drafts",
                        Button::new("copy-all-drafts")
                            .ghost()
                            .small()
                            .h(px(28.))
                            .debug_selector(|| "copy-all-drafts".into())
                            .label(if self.copy_drafts_task.is_some() {
                                "Copying…"
                            } else {
                                "Copy all"
                            })
                            .tooltip("Copy matched drafts. Review earlier code in Batch.")
                            .disabled(
                                drafts == 0
                                    || self.switching
                                    || self.copy_drafts_task.is_some()
                                    || self.note_action_busy.is_some(),
                            )
                            .on_click(move |_, _, cx| {
                                ui::mark_press("copy-all-drafts");
                                entity.update(cx, |view, cx| view.copy_drafts(cx))
                            }),
                    ))
                },
            )
            .child(div().mx_1().w(px(1.)).h(px(16.)).bg(theme.border))
            .child(ui::pulse(
                "review-toggle",
                Button::new("review-toggle")
                    .ghost()
                    .small()
                    .h(px(28.))
                    .when(pane_open || unread > 0, |b| b.bg(theme.muted.opacity(0.65)))
                    .disabled(self.composer.is_some())
                    .debug_selector(|| "review-toggle".into())
                    .label(if unread > 0 {
                        format!("Review · {unread} new")
                    } else {
                        format!("Review ({})", pane_indices.len())
                    })
                    .tooltip("Questions, change requests and agent responses")
                    .on_click(cx.listener(|v, _, w, cx| {
                        ui::mark_press("review-toggle");
                        v.toggle_review_pane(w, cx)
                    })),
            ))
            .child({
                let entity = entity.clone();
                ui::pulse(
                    "command-palette",
                    menus::palette_button(cx).on_click(move |_, window, cx| {
                        ui::mark_press("command-palette");
                        entity.update(cx, |view, cx| view.open_palette(window, cx));
                    }),
                )
            });

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Global actions that must reach the diff view from the file
            // filter as well; the binding contexts keep text-field editing.
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(Self::on_focus_file_search))
            .on_action(cx.listener(Self::on_return_to_diff))
            .child(toolbar)
            .when(self.search.open, |body| {
                body.child(self.search_bar(&loaded.diff, cx))
            })
            .children(
                (!status_items.is_empty() || self.pane.deleted.is_some()).then(|| {
                    let mut strip = div()
                        .id("status-strip")
                        .role(gpui::Role::Status)
                        .flex_none()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border);
                    for (selector, message, color) in status_items {
                        let mut item = div().text_sm().text_color(color);
                        if let Some(selector) = selector {
                            item = item.debug_selector(move || selector.to_string());
                        }
                        strip = strip.child(item.child(message));
                    }
                    strip.when(self.pane.deleted.is_some(), |bar| {
                        bar.child(ui::pulse(
                            "undo-delete",
                            Button::new("undo-delete")
                                .small()
                                .outline()
                                .label("Undo delete")
                                .debug_selector(|| "undo-delete".into())
                                .disabled(self.note_action_busy.is_some() || self.switching)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    ui::mark_press("undo-delete");
                                    v.undo_delete(cx)
                                })),
                        ))
                    })
                }),
            )
            .when(self.resizing_rail || self.pane.resizing, |root| {
                root.cursor(gpui::CursorStyle::ResizeLeftRight)
                    .on_mouse_move(cx.listener(
                        move |view, event: &gpui::MouseMoveEvent, window, cx| {
                            if !event.dragging() {
                                view.finish_rail_resize(cx);
                                return;
                            }
                            if view.pane.resizing {
                                let available = f32::from(window.viewport_size().width);
                                let desired = available - f32::from(event.position.x);
                                view.store.review_width = Some(review_pane::width(
                                    Some(desired as u16),
                                    available - rail_width,
                                )
                                    as u16);
                            } else {
                                view.store.rail_width = Some(Self::fit_rail(
                                    event.position.x.into(),
                                    window.viewport_size().width.into(),
                                )
                                    as u16);
                            }
                            cx.notify();
                        },
                    ))
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.finish_rail_resize(cx)),
                    )
                    .on_mouse_up_out(
                        gpui::MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.finish_rail_resize(cx)),
                    )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(!full_pane, |body| body.child(rail))
                    .when(!collapsed && !full_pane, |body| {
                        body.child(
                            div()
                                .id("rail-divider")
                                .debug_selector(|| "rail-divider".into())
                                .w(px(5.))
                                .flex_none()
                                .h_full()
                                .cursor(gpui::CursorStyle::ResizeLeftRight)
                                .hover(|s| s.bg(theme.primary.opacity(0.5)))
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(|view, _, _, cx| {
                                        view.resizing_rail = true;
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .when(!full_pane, |body| body.child(main))
                    .when(pane_open && wide, |body| {
                        body.child(
                            div()
                                .id("review-divider")
                                .debug_selector(|| "review-divider".into())
                                .w(px(5.))
                                .h_full()
                                .flex_none()
                                .cursor(gpui::CursorStyle::ResizeLeftRight)
                                .hover(|s| s.bg(theme.primary.opacity(0.5)))
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(|v, _, _, cx| {
                                        v.pane.resizing = true;
                                        cx.notify()
                                    }),
                                ),
                        )
                    })
                    .children(review_panel),
            )
            .when_some(active_answer, |body, i| {
                let note = answers[i];
                body.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(theme.muted.opacity(0.28))
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .mb_1()
                                .gap_2()
                                .text_sm()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(accent)
                                        .child("Answers"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "{} of {} · {}",
                                            i + 1,
                                            answers.len(),
                                            notes_ui::format_anchor_label(&note.anchor)
                                        )),
                                )
                                .child(ui::pulse(
                                    "prev-answer",
                                    Button::new("prev-answer")
                                        .small()
                                        .ghost()
                                        .label("Previous")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            ui::mark_press("prev-answer");
                                            this.step_answer(true, cx)
                                        })),
                                ))
                                .child(ui::pulse(
                                    "next-answer",
                                    Button::new("next-answer")
                                        .small()
                                        .ghost()
                                        .label("Next")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            ui::mark_press("next-answer");
                                            this.step_answer(false, cx)
                                        })),
                                ))
                                .child(ui::pulse(
                                    "close-answers",
                                    Button::new("close-answers")
                                        .small()
                                        .ghost()
                                        .label("Close")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            ui::mark_press("close-answers");
                                            this.answer_id = None;
                                            cx.notify();
                                        })),
                                )),
                        )
                        .child(
                            div()
                                .id(("answer-body", i))
                                .max_h(px(180.))
                                .overflow_y_scroll()
                                .text_sm()
                                .child(
                                    div()
                                        .mb_2()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(note.body.clone()),
                                )
                                .child(
                                    div()
                                        .border_l_2()
                                        .border_color(accent.opacity(0.65))
                                        .pl_3()
                                        .py_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(accent)
                                                .mb_1()
                                                .child("Agent response"),
                                        )
                                        .child(
                                            div()
                                                .debug_selector({
                                                    let id = note.id.clone();
                                                    move || format!("answer-response-{id}")
                                                })
                                                .child(notes_ui::render_agent_response(
                                                    format!("answer-response-body-{}", note.id),
                                                    note.answer
                                                        .as_deref()
                                                        .or(note.reply.as_deref())
                                                        .unwrap_or_default(),
                                                )),
                                        ),
                                ),
                        ),
                )
            })
            .when(!full_pane, |body| body.child(nav_bar))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompareRole {
    Target,
    Base,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompareChoice {
    value: String,
    label: &'static str,
    detail: String,
    kind: &'static str,
}

impl CompareChoice {
    fn new(
        value: impl Into<String>,
        label: &'static str,
        detail: impl Into<String>,
        kind: &'static str,
    ) -> Self {
        Self {
            value: value.into(),
            label,
            detail: detail.into(),
            kind,
        }
    }

    fn display_label(&self) -> String {
        format!("{} · {}", self.label, self.detail)
    }
}

/// Quick comparison choices, matching the main client's `presets` helper.
///
/// An empty value means the server's default (HEAD, the commit's parent, or
/// the automatic merge base). Explicit choices such as HEAD and HEAD~1 stay
/// available, and main/master branches surface when the search results find
/// one.
fn comparison_presets(
    source: DiffSource,
    role: CompareRole,
    refs: &[RefSuggestion],
) -> Vec<CompareChoice> {
    let default = match (role, source) {
        (CompareRole::Target, DiffSource::Commit) => {
            CompareChoice::new("", "Latest commit", "HEAD", "Preset")
        }
        (CompareRole::Target, _) => CompareChoice::new("", "Current branch", "HEAD", "Preset"),
        (CompareRole::Base, DiffSource::Worktree) => {
            CompareChoice::new("", "Latest commit", "HEAD", "Preset")
        }
        (CompareRole::Base, DiffSource::Commit) => CompareChoice::new(
            "",
            "Parent commit",
            "Parent of the selected commit",
            "Preset",
        ),
        (CompareRole::Base, _) => CompareChoice::new(
            "",
            "Automatic merge base",
            "Upstream or main branch",
            "Preset",
        ),
    };
    let mut choices = vec![default];
    if role == CompareRole::Base && source != DiffSource::Worktree {
        choices.push(CompareChoice::new(
            "HEAD",
            "Latest commit",
            "HEAD",
            "Preset",
        ));
    }
    if refs
        .iter()
        .filter(|suggestion| suggestion.kind == RefKind::Commit)
        .count()
        > 1
    {
        choices.push(CompareChoice::new(
            "HEAD~1",
            "Previous commit",
            "HEAD~1",
            "Preset",
        ));
    }
    if let Some(main) = refs.iter().find(|suggestion| {
        suggestion.kind == RefKind::Branch
            && matches!(
                suggestion.name.as_str(),
                "main" | "master" | "origin/main" | "origin/master"
            )
    }) {
        choices.push(CompareChoice::new(
            main.name.clone(),
            "Main branch",
            main.name.clone(),
            "Preset",
        ));
    }
    choices
}

/// The Compare popover: ref search, commit and branch targets, the optional
/// base ref, quick defaults, and worktree switching. Driven through the
/// owning entity because it renders under the popover's own state.
fn compare_content(entity: &Entity<Review>, window: &Window, cx: &App) -> gpui::AnyElement {
    menus::comparison(entity, window, cx)
}

fn worktree_choices(
    entity: &Entity<Review>,
    loaded: &Loaded,
    mut content: gpui::Stateful<gpui::Div>,
    cx: &App,
) -> gpui::AnyElement {
    let review = entity.read(cx);
    let theme = cx.theme();
    match &review.worktrees {
        Some(worktrees) if worktrees.is_empty() => {
            content = content.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No worktrees found"),
            );
        }
        Some(worktrees) => {
            let selected = review
                .connection
                .as_ref()
                .and_then(Connection::selected_worktree);
            let original_path = loaded.bootstrap.repo.path.as_str();
            let original_entry = worktrees.iter().find(|entry| entry.path == original_path);
            let original_name = original_entry
                .map(|entry| entry.name.clone())
                .unwrap_or_else(|| loaded.bootstrap.repo.name.clone());
            let original_branch = original_entry
                .map(|entry| entry.branch.clone())
                .unwrap_or_else(|| loaded.bootstrap.repo.branch.clone());
            let original_active = selected.is_none() || selected == Some(original_path);
            let original_base = format!("Original · {original_name} ({original_branch})");
            let mut entries = vec![(
                None,
                original_base,
                original_active,
                original_path.to_string(),
            )];
            for entry in worktrees.iter().filter(|entry| entry.path != original_path) {
                let active = selected == Some(entry.path.as_str());
                let base = format!("{} ({})", entry.name, entry.branch);
                entries.push((Some(entry.path.clone()), base, active, entry.path.clone()));
            }
            let mut list = div()
                .id("comparison-worktrees")
                .debug_selector(|| "comparison-worktrees".into())
                .flex()
                .flex_col()
                .gap_0p5()
                .w_full()
                .min_w_0();
            for (ix, (path, label, active, tooltip)) in entries.into_iter().enumerate() {
                let selector = format!("worktree-{ix}");
                let press_for_click = selector.clone();
                list = list.child(ui::pulse(
                    &selector,
                    menus::choice(selector.clone(), label, active)
                        .tooltip(tooltip)
                        .disabled(review.switching || active)
                        .on_click({
                            let entity = entity.clone();
                            let path = path.clone();
                            move |_, window, cx| {
                                ui::mark_press(&press_for_click);
                                entity.update(cx, |this, cx| {
                                    this.reset_comparison(window, cx);
                                    this.switch_worktree(
                                        path.clone(),
                                        is_dark(window.appearance()),
                                        cx,
                                    );
                                });
                            }
                        }),
                ));
            }
            content = content.child(list);
        }
        None => {
            content = content.child(ui::pulse(
                "worktrees",
                Button::new("worktrees")
                    .small()
                    .outline()
                    .label(if review.worktrees_loading {
                        "Loading worktrees…"
                    } else {
                        "Load worktrees"
                    })
                    .disabled(review.worktrees_loading || review.switching)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            ui::mark_press("worktrees");
                            entity.update(cx, |this, cx| this.load_worktrees(cx));
                        }
                    }),
            ));
        }
    }
    content.into_any_element()
}

/// The View popover: layout (unified or split), file mode, and the way back
/// to the link screen.
fn view_content(entity: &Entity<Review>, cx: &App) -> gpui::AnyElement {
    menus::view(entity, cx)
}

fn context_alt_matches_base(alt: &DiffResponse, base: &DiffResponse) -> bool {
    alt.id == base.id && alt.revision == base.revision && alt.source == base.source
}

fn remap_position(
    position: Option<Position>,
    old_diff: &DiffResponse,
    new_diff: &DiffResponse,
) -> Option<Position> {
    let position = position?;
    let old_line = old_diff
        .files
        .get(position.file)?
        .hunks
        .get(position.hunk)?
        .lines
        .get(position.line)?;
    let number = match position.side {
        AnchorSide::Old => old_line.old_line,
        AnchorSide::New => old_line.new_line,
    }?;
    let lines = &new_diff
        .files
        .get(position.file)?
        .hunks
        .get(position.hunk)?
        .lines;
    let line = lines.iter().position(|line| match position.side {
        AnchorSide::Old => line.old_line == Some(number),
        AnchorSide::New => line.new_line == Some(number),
    })?;
    Position::for_line(new_diff, position.file, position.hunk, line, position.side)
}

fn remap_selection(
    selection: Option<Selection>,
    old_diff: &DiffResponse,
    new_diff: &DiffResponse,
) -> Option<Selection> {
    let selection = selection?;
    let anchor = remap_position(Some(selection.anchor()), old_diff, new_diff)?;
    let focus = remap_position(Some(selection.focus()), old_diff, new_diff)?;
    if anchor == focus {
        Some(Selection::single(anchor))
    } else {
        Selection::single(anchor).extend(focus)
    }
}

fn row_for_position(rows: &[Row], position: Position) -> Option<usize> {
    rows.iter().position(|row| match (row, position.side) {
        (
            Row::Line {
                file, hunk, left, ..
            },
            AnchorSide::Old,
        ) => *file == position.file && *hunk == position.hunk && *left == Some(position.line),
        (
            Row::Line {
                file, hunk, right, ..
            },
            AnchorSide::New,
        ) => *file == position.file && *hunk == position.hunk && *right == Some(position.line),
        _ => false,
    })
}

/// Remap a scroll anchor after selective context edits: the hunk header text
/// changes with its context range, while the hunk keeps its index in the same
/// file. Fall back to the general cross-diff remap for merged/split layouts.
fn remap_context_scroll_row(
    old_diff: &DiffResponse,
    old_row: Row,
    origin: Option<rows::AnchorSide>,
    new_diff: &DiffResponse,
    new_rows: &[Row],
) -> Option<usize> {
    if let Row::Hunk { hunk, .. } = old_row {
        let old_file = old_diff.files.get(old_row.file())?;
        let new_file = new_diff
            .files
            .iter()
            .position(|file| file.id == old_file.id)
            .or_else(|| {
                (!old_file.new_path.is_empty())
                    .then(|| {
                        new_diff
                            .files
                            .iter()
                            .position(|file| file.new_path == old_file.new_path)
                    })
                    .flatten()
            })
            .or_else(|| {
                (!old_file.old_path.is_empty())
                    .then(|| {
                        new_diff
                            .files
                            .iter()
                            .position(|file| file.old_path == old_file.old_path)
                    })
                    .flatten()
            })?;
        if let Some(ix) = new_rows.iter().position(|row| {
            *row == Row::Hunk {
                file: new_file,
                hunk,
            }
        }) {
            return Some(ix);
        }
    }
    remap_scroll_row_across_diff(old_diff, old_row, origin, new_diff, new_rows)
}

fn remap_scroll_row_across_diff(
    old_diff: &DiffResponse,
    old_row: Row,
    side: Option<rows::AnchorSide>,
    new_diff: &DiffResponse,
    new_rows: &[Row],
) -> Option<usize> {
    let old_file = old_diff.files.get(old_row.file())?;
    let new_file_ix = new_diff
        .files
        .iter()
        .position(|f| f.id == old_file.id)
        .or_else(|| {
            (!old_file.new_path.is_empty())
                .then(|| {
                    new_diff
                        .files
                        .iter()
                        .position(|f| f.new_path == old_file.new_path)
                })
                .flatten()
        })
        .or_else(|| {
            (!old_file.old_path.is_empty())
                .then(|| {
                    new_diff
                        .files
                        .iter()
                        .position(|f| f.old_path == old_file.old_path)
                })
                .flatten()
        })?;
    match old_row {
        Row::File { .. } => rows::file_row(new_rows, new_file_ix),
        Row::Hunk { hunk, .. } => {
            let old_header = old_file.hunks.get(hunk).map(|h| h.header.as_str());
            new_rows
                .iter()
                .position(|r| match *r {
                    Row::Hunk { file, hunk: nh } if file == new_file_ix => new_diff
                        .files
                        .get(file)
                        .and_then(|f| f.hunks.get(nh))
                        .is_some_and(|h| Some(h.header.as_str()) == old_header),
                    _ => false,
                })
                .or_else(|| rows::file_row(new_rows, new_file_ix))
        }
        Row::Line {
            hunk, left, right, ..
        } => {
            let old_hunk = old_file.hunks.get(hunk);
            let old_left = left.and_then(|i| old_hunk?.lines.get(i));
            let old_right = right.and_then(|i| old_hunk?.lines.get(i));
            let (target_side, target_num, target_text) = match side {
                Some(rows::AnchorSide::Left) => old_left
                    .and_then(|l| l.old_line.map(|n| (AnchorSide::Old, n, l.text.as_str())))
                    .or_else(|| {
                        old_right
                            .and_then(|l| l.new_line.map(|n| (AnchorSide::New, n, l.text.as_str())))
                    }),
                _ => old_right
                    .and_then(|l| l.new_line.map(|n| (AnchorSide::New, n, l.text.as_str())))
                    .or_else(|| {
                        old_left
                            .and_then(|l| l.old_line.map(|n| (AnchorSide::Old, n, l.text.as_str())))
                    }),
            }?;
            let mut best: Option<((bool, bool, u32), usize)> = None;
            for (ix, row) in new_rows.iter().enumerate() {
                let Row::Line {
                    file,
                    hunk: nh,
                    left: nl,
                    right: nr,
                } = *row
                else {
                    continue;
                };
                if file != new_file_ix {
                    continue;
                }
                let line_ix = match target_side {
                    AnchorSide::Old => nl,
                    AnchorSide::New => nr,
                };
                let Some(line) =
                    line_ix.and_then(|i| new_diff.files.get(file)?.hunks.get(nh)?.lines.get(i))
                else {
                    continue;
                };
                let num = match target_side {
                    AnchorSide::Old => line.old_line,
                    AnchorSide::New => line.new_line,
                };
                let Some(num) = num else {
                    continue;
                };
                let text_mismatch = line.text != target_text;
                let dist = num.abs_diff(target_num);
                let line_mismatch = dist != 0;
                let rank = (text_mismatch, line_mismatch, dist);
                if rank == (false, false, 0) {
                    return Some(ix);
                }
                if best.is_none_or(|(prev, _)| rank < prev) {
                    best = Some((rank, ix));
                }
            }
            best.map(|(_, ix)| ix)
                .or_else(|| rows::file_row(new_rows, new_file_ix))
        }
    }
}

fn filtered_file_indexes(diff: &DiffResponse, query: &str) -> Vec<usize> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return (0..diff.files.len()).collect();
    }
    diff.files
        .iter()
        .enumerate()
        .filter_map(|(ix, file)| {
            let path = if file.new_path.is_empty() {
                if file.old_path.is_empty() {
                    "Untitled file"
                } else {
                    file.old_path.as_str()
                }
            } else {
                file.new_path.as_str()
            };
            path.to_lowercase().contains(&needle).then_some(ix)
        })
        .collect()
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

fn timeline_turn_label(turn: &Turn) -> String {
    let mut label = turn_label(turn);
    if turn.session_id == "local" {
        label.push_str(" · Local capture");
    }
    label
}

fn timeline_fallback_message(source: DiffSource) -> Option<&'static str> {
    match source {
        DiffSource::Worktree => Some("No captured turn for this session. Showing the worktree."),
        DiffSource::Turn => None,
        _ => Some("No captured turn for this session."),
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().mode.is_dark();
        self.last_dark = dark;
        if let Some(loaded) = &self.loaded
            && loaded.highlights.dark != dark
            && self.recolor_task.is_none()
        {
            let diff = Arc::clone(&loaded.diff);
            self.recolor_task = Some(cx.spawn(async move |this, cx| {
                let source = Arc::clone(&diff);
                let colors = cx
                    .background_executor()
                    .spawn(async move { highlight::compute(&source, dark) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.recolor_task = None;
                    if let Some(loaded) = &mut view.loaded
                        && Arc::ptr_eq(&diff, &loaded.diff)
                        && cx.theme().mode.is_dark() == dark
                    {
                        loaded.highlights = Rc::new(colors);
                    }
                    cx.notify();
                });
            }));
        }
        if let Some(bench) = &self.bench {
            return bench.render(cx).into_any_element();
        }
        let content: gpui::AnyElement = if self.phase == Phase::Loaded && self.loaded.is_some() {
            if let (Some(tray), Some(loaded)) = (&self.delivery, &self.loaded) {
                tray.render(&loaded.diff, cx).into_any_element()
            } else {
                // Focus newly opened composer, or return keyboard focus to the diff.
                // Defer both while another overlay owns the keyboard.
                if !self.setup_open && !self.palette_open {
                    if self.pending_focus_composer {
                        self.pending_focus_composer = false;
                        if let Some(composer) = &self.composer {
                            let entity = composer.entity.clone();
                            entity.update(cx, |c, cx| c.focus_input(window, cx));
                        }
                    } else if self.pending_focus_diff {
                        self.pending_focus_diff = false;
                        self.diff_focus.focus(window, cx);
                    }
                }
                let review = self.render_loaded(window, cx).into_any_element();
                if self.setup_open {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_none()
                                .p_3()
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .child(self.setup.clone())
                                .child(ui::pulse(
                                    "close-server-setup",
                                    Button::new("close-server-setup")
                                        .small()
                                        .ghost()
                                        .label("Close")
                                        .debug_selector(|| "close-server-setup".into())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            ui::mark_press("close-server-setup");
                                            this.setup_open = false;
                                            if this.composer.is_some() {
                                                this.pending_focus_composer = true;
                                            } else {
                                                this.pending_focus_diff = true;
                                            }
                                            cx.notify();
                                        })),
                                )),
                        )
                        .child(div().flex_1().min_h_0().child(review))
                        .into_any_element()
                } else {
                    review
                }
            }
        } else {
            self.render_link(cx).into_any_element()
        };
        let content = if self.palette_open {
            let overlay = self.render_palette(cx);
            div()
                .size_full()
                .child(content)
                .child(overlay)
                .into_any_element()
        } else {
            content
        };
        div()
            .relative()
            .size_full()
            .on_action(cx.listener(Self::on_toggle_palette))
            .on_action(cx.listener(Self::on_dismiss_palette))
            .on_action(cx.listener(Self::on_close_window))
            .on_action(cx.listener(Self::on_quit))
            .child(content)
            .into_any_element()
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
                .child(
                    Button::new("answers")
                        .accessibility_label("Browse agent responses")
                        .label(answers)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(bench) = &this.bench {
                                let stream = bench.stream.clone();
                                stream.update(cx, |s, cx| s.toggle(false, cx));
                            }
                            cx.notify();
                        })),
                )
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
    let handoff = if args
        .next_if_eq(std::ffi::OsStr::new("--review-stdin"))
        .is_some()
    {
        use std::io::Read;
        let mut link = String::new();
        std::io::stdin().take(65537).read_to_string(&mut link)?;
        if link.len() > 65536 || args.peek().is_some() {
            return Err(std::io::Error::other("Invalid review handoff"));
        }
        Some(link)
    } else {
        None
    };
    let benchmark = args
        .next_if_eq(std::ffi::OsStr::new("--benchmark"))
        .is_some();
    let measure = if !benchmark
        && args
            .next_if_eq(std::ffi::OsStr::new("--measure-link-stdin"))
            .is_some()
    {
        Some(probe::Config::from_args(&mut args)?)
    } else {
        None
    };
    let fixture_rows = match args.next() {
        Some(path) => stream::fixture(Path::new(&path))?,
        None => Vec::new(),
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.), px(440.))),
                ..Default::default()
            };
            if benchmark || measure.is_some() {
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
                let review = cx.new(|cx| {
                    let mut review = Review::new(window, cx, bench);
                    if let Some(link) = handoff {
                        review.connect_link(link, window, cx);
                    }
                    review
                });
                if let Some(config) = measure {
                    probe::start(review.clone(), config, window, cx);
                }
                review
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use diff_tool_native::wire::AnchorSide;
    use gpui_kit::component::Root;
    use std::io::{Read, Write};

    pub(super) fn fake_service() -> String {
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
                } else if request.contains("/api/notes") {
                    r#"{"notes":[]}"#.to_string()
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

    fn multi_diff(source: &str) -> String {
        format!(
            r#"{{"id":"d2","revision":"r2","source":"{source}","label":"Two files","base":"HEAD","target":"worktree","files":[{{"id":"f1","oldPath":"a.ts","newPath":"a.ts","status":"modified","additions":1,"deletions":1,"hunks":[{{"header":"@@ -1 +1 @@","oldStart":1,"newStart":1,"lines":[{{"type":"delete","text":"old","oldLine":1,"newLine":null}},{{"type":"add","text":"new","oldLine":null,"newLine":1}}]}},{{"header":"@@ -10 +10 @@","oldStart":10,"newStart":10,"lines":[{{"type":"context","text":"ctx","oldLine":10,"newLine":10}}]}}]}},{{"id":"f2","oldPath":"b.ts","newPath":"b.ts","status":"modified","additions":1,"deletions":0,"hunks":[{{"header":"@@ -1 +1,2 @@","oldStart":1,"newStart":1,"lines":[{{"type":"context","text":"x","oldLine":1,"newLine":1}},{{"type":"add","text":"y","oldLine":null,"newLine":2}}]}}]}}],"summary":{{"files":2,"additions":2,"deletions":1}}}}"#
        )
    }

    fn selection_long_line() -> String {
        format!("🦀 e\u{301} 日本語 {}", "x".repeat(400))
    }

    fn selection_diff(source: &str) -> String {
        use diff_tool_native::wire::{
            DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus,
        };
        let source = match source {
            "commit" => DiffSource::Commit,
            "branch" => DiffSource::Branch,
            "turn" => DiffSource::Turn,
            _ => DiffSource::Worktree,
        };
        let line = |kind, text: String, old_line, new_line| DiffLine {
            kind,
            text,
            old_line,
            new_line,
        };
        let diff = DiffResponse {
            id: format!("d-{source:?}"),
            revision: "r1".into(),
            source,
            previews: Default::default(),
            label: "Selection".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![DiffFile {
                id: "f1".into(),
                submodule_path: None,
                old_path: "a.ts".into(),
                new_path: "a.ts".into(),
                status: FileStatus::Modified,
                additions: 1,
                deletions: 2,
                hunks: vec![DiffHunk {
                    header: "@@ -1,4 +1,3 @@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![
                        line(DiffLineType::Context, "first".into(), Some(1), Some(1)),
                        line(DiffLineType::Delete, "café\t ".into(), Some(2), None),
                        line(DiffLineType::Delete, selection_long_line(), Some(3), None),
                        line(DiffLineType::Add, "replacement".into(), None, Some(2)),
                        line(DiffLineType::Context, "end".into(), Some(4), Some(3)),
                        line(
                            DiffLineType::Meta,
                            "\\ No newline at end of file".into(),
                            None,
                            None,
                        ),
                    ],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 1,
                deletions: 2,
            },
        };
        serde_json::to_string(&diff).unwrap()
    }

    /// Two files with a hunk gap, an uneven replacement, a pure deletion run
    /// and a meta line, so anchors must survive layout switches by file, hunk,
    /// side, line and pixel offset.
    fn anchor_diff(source: &str) -> String {
        use diff_tool_native::wire::{
            DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus,
        };
        let source = match source {
            "commit" => DiffSource::Commit,
            "branch" => DiffSource::Branch,
            "turn" => DiffSource::Turn,
            _ => DiffSource::Worktree,
        };
        let line = |kind, text: String, old_line, new_line| DiffLine {
            kind,
            text,
            old_line,
            new_line,
        };
        let diff = DiffResponse {
            id: format!("d-{source:?}"),
            revision: "r1".into(),
            source,
            previews: Default::default(),
            label: "Anchors".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![
                DiffFile {
                    id: "f1".into(),
                    submodule_path: None,
                    old_path: "a.ts".into(),
                    new_path: "a.ts".into(),
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 4,
                    hunks: vec![
                        DiffHunk {
                            header: "@@ -1,4 +1,3 @@".into(),
                            old_start: 1,
                            new_start: 1,
                            lines: vec![
                                line(DiffLineType::Context, "c1".into(), Some(1), Some(1)),
                                line(DiffLineType::Delete, "old one".into(), Some(2), None),
                                line(DiffLineType::Delete, "old two".into(), Some(3), None),
                                line(DiffLineType::Add, "new one".into(), None, Some(2)),
                                line(
                                    DiffLineType::Meta,
                                    "\\ No newline at end of file".into(),
                                    None,
                                    None,
                                ),
                                line(DiffLineType::Context, "c2".into(), Some(4), Some(3)),
                            ],
                        },
                        // Old lines 5..9 are uncovered: a gap between hunks.
                        DiffHunk {
                            header: "@@ -10,3 +9,2 @@".into(),
                            old_start: 10,
                            new_start: 9,
                            lines: vec![
                                line(DiffLineType::Delete, "gone a".into(), Some(10), None),
                                line(DiffLineType::Delete, "gone b".into(), Some(11), None),
                                line(DiffLineType::Context, "c3".into(), Some(12), Some(10)),
                            ],
                        },
                    ],
                },
                DiffFile {
                    id: "f2".into(),
                    submodule_path: None,
                    old_path: "b.ts".into(),
                    new_path: "b.ts".into(),
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 0,
                    hunks: vec![DiffHunk {
                        header: "@@ -1,2 +1,3 @@".into(),
                        old_start: 1,
                        new_start: 1,
                        lines: vec![
                            line(DiffLineType::Context, "b1".into(), Some(1), Some(1)),
                            line(DiffLineType::Add, "b2".into(), None, Some(2)),
                        ],
                    }],
                },
            ],
            summary: DiffSummary {
                files: 2,
                additions: 2,
                deletions: 4,
            },
        };
        serde_json::to_string(&diff).unwrap()
    }

    fn draw_window(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    fn assert_top(cx: &mut gpui::VisualTestContext, view: &Entity<Review>, ix: usize, offset: f32) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            let top = loaded.list.logical_scroll_top();
            assert_eq!(top.item_ix, ix);
            assert_eq!(top.offset_in_item, px(offset));
        });
    }

    fn platform_copy_keystroke() -> &'static str {
        if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        }
    }

    fn shrink_for_scroll(cx: &mut gpui::VisualTestContext) {
        // Make the code pane ~60 px: tall enough to scroll, short enough that
        // the rows below an anchor cannot fill it, so the list keeps the
        // anchor at the top instead of pulling earlier content into view.
        // Calibrated against the shell's 40 px toolbar and bottom nav bar.
        cx.simulate_resize(size(px(1800.), px(104.)));
        draw_window(cx);
    }

    fn click_selector(
        cx: &mut gpui::VisualTestContext,
        selector: &'static str,
        modifiers: gpui::Modifiers,
    ) {
        draw_window(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing debug selector {selector}"));
        // Code rows can be wider than the window now that long lines scroll
        // horizontally, so click the visible part of the row, not its center.
        let position = cx.update(|window, _| {
            let visible_right =
                (bounds.origin.x + bounds.size.width).min(window.viewport_size().width);
            let center_x = (bounds.origin.x.max(px(0.)) + visible_right) / 2.;
            gpui::point(center_x, bounds.center().y)
        });
        cx.simulate_click(position, modifiers);
        draw_window(cx);
    }

    fn empty_diff(source: &str) -> String {
        format!(
            r#"{{"id":"d-empty","revision":"r3","source":"{source}","label":"Empty","base":"HEAD","target":"worktree","files":[],"summary":{{"files":0,"additions":0,"deletions":0}}}}"#
        )
    }

    fn service_with_gate(
        diff_for_source: impl Fn(&str) -> String + Send + 'static,
        gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> String {
        service_with_diff_request(move |source, _| diff_for_source(source), gate)
    }

    fn service_with_diff_request(
        diff_for_request: impl Fn(&str, &str) -> String + Send + 'static,
        gate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..40 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let source = if request.contains("source=turn") {
                    "turn"
                } else if request.contains("source=commit") {
                    "commit"
                } else if request.contains("source=branch") {
                    "branch"
                } else {
                    "worktree"
                };
                let body = if request.contains("/api/bootstrap") {
                    r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[{"id":"turn-1","sessionId":"local","status":"ready","startedAt":"2025-01-01T10:00:00.000Z","readyAt":"2025-01-01T10:01:00.000Z","beforeTree":"b","afterTree":"a","label":"Fix parser"}],"sessions":[],"herdrAvailable":false}"#.to_string()
                } else if request.contains("/api/notes") {
                    r#"{"notes":[]}"#.to_string()
                } else if request.contains("/api/refs") {
                    r#"{"refs":[]}"#.to_string()
                } else {
                    if source == "commit"
                        && let Some(gate) = &gate
                    {
                        for _ in 0..3_000 {
                            if gate.load(std::sync::atomic::Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                    diff_for_request(source, &request)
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

    fn connect_review_with(
        cx: &mut gpui::VisualTestContext,
        view: Entity<Review>,
        url: &str,
        state_path: &std::path::Path,
    ) {
        let _ = std::fs::remove_file(state_path);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.state_file = Some(state_path.to_path_buf());
                view.store = UiState::default();
                view.split = false;
                view.single_file = false;
            })
        });
        let link = cx.update(|_, cx| view.read(cx).link.clone());
        cx.update(|window, cx| {
            link.update(cx, |state, cx| state.set_value(url, window, cx));
            link.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).phase, Phase::Loaded);
        });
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
                view.single_file = false;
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
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(view.split);
            assert_eq!(view.loaded.as_ref().unwrap().rows.len(), 3); // paired delete+add
        });
    }

    #[gpui::test]
    fn resizing_and_scrolling_keep_split_gutters_in_place(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let path =
            std::env::temp_dir().join(format!("diff-tool-resize-{}.json", std::process::id()));
        cx.simulate_resize(size(px(1280.), px(800.)));
        connect_review_with(cx, view.clone(), &fake_service(), &path);
        cx.update(|_, cx| {
            view.update(cx, |review, cx| {
                let mut diff = (*review.loaded.as_ref().unwrap().diff).clone();
                diff.files[0].new_path =
                    "deeply/nested/directory/with/a-very-long-name-for-the-file.ts".into();
                diff.files[0].hunks[0].lines[1].text = "long line ".repeat(80);
                let colors = highlight::compute(&diff, review.last_dark);
                review.apply_loaded_diff(diff, colors, cx);
                review.toggle_layout(cx);
            })
        });
        cx.run_until_parked();
        draw_window(cx);
        let divider = cx.debug_bounds("rail-divider").unwrap().center();
        let end = gpui::point(px(350.), divider.y);
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(divider, left, Default::default());
        draw_window(cx);
        cx.simulate_mouse_move(end, left, Default::default());
        cx.simulate_mouse_up(end, left, Default::default());
        cx.run_until_parked();
        draw_window(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).store.rail_width), Some(350));
        let count = cx.debug_bounds("review-count-0").unwrap();
        assert!(count.right() <= px(350.), "{count:?}");
        let pane = cx.debug_bounds("code-pane").unwrap();
        let right = cx.debug_bounds("diff-row-2-new").unwrap();
        let add = cx.debug_bounds("diff-add-2-new").unwrap();
        assert!(add.left() - right.left() < px(10.));
        assert!(add.size.width >= px(24.));
        assert_eq!(add.size.height, paint::line_height());
        assert!(
            (right.left() - pane.center().x).abs() < px(2.),
            "{right:?} {pane:?}"
        );
        let wheel = |cx: &mut gpui::VisualTestContext, x, y| {
            cx.simulate_event(gpui::ScrollEvent {
                position: right.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(x), px(y))),
                ..Default::default()
            });
            draw_window(cx);
            cx.update(|_, cx| view.read(cx).scroll_x)
        };
        assert_eq!(wheel(cx, -4., -32.), 0.);
        assert_eq!(wheel(cx, -52., 0.), 52.);
        assert_eq!(cx.debug_bounds("diff-add-2-new").unwrap(), add);
        assert_eq!(
            cx.debug_bounds("diff-row-2-new").unwrap().left(),
            right.left()
        );
        click_selector(cx, "view-picker", Default::default());
        click_selector(cx, "view-wrap", Default::default());
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        let wrapped = cx.debug_bounds("diff-row-2-new").unwrap();
        assert!(wrapped.size.height > right.size.height, "{wrapped:?}");
        assert_eq!(
            wrapped.size.height,
            cx.debug_bounds("diff-row-2-old").unwrap().size.height
        );
        assert_eq!(wheel(cx, -52., 0.), 0.);
        cx.simulate_resize(size(px(640.), px(440.)));
        draw_window(cx);
        for selector in [
            "rail-expand",
            "compare-picker",
            "view-picker",
            "session-picker",
            "batch",
            "copy-selection",
        ] {
            let bounds = cx.debug_bounds(selector).unwrap();
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= px(640.),
                "{selector}: {bounds:?}"
            );
        }
        click_selector(cx, "rail-expand", Default::default());
        draw_window(cx);
        assert!(cx.debug_bounds("rail-divider").is_some());
        cx.simulate_resize(size(px(1280.), px(800.)));
        draw_window(cx);
        assert_eq!(cx.debug_bounds("rail-divider").unwrap().left(), px(350.));
        let _ = std::fs::remove_file(path);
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
        cx.update(|_, cx| {
            view.update(cx, |v, _| {
                v.loaded.as_mut().unwrap().bootstrap.turns.clear()
            })
        });
        draw_window(cx);
        click_selector(cx, "compare-picker", Default::default());
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("turn-turn-1").is_some());
        click_selector(cx, "compare-Branch", Default::default());
        cx.run_until_parked();
        draw_window(cx);
        click_selector(cx, "choose-target", Default::default());
        cx.run_until_parked();
        draw_window(cx);
        cx.simulate_input("feat");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(ref_input.read(cx).value(), "feat"));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.ref_query.as_deref(), Some("feat"));
            assert_eq!(view.ref_results.len(), 1);
            assert_eq!(view.ref_results[0].name, "feature/x");
            assert_eq!(view.ref_results[0].kind, RefKind::Branch);
            assert!(!view.ref_searching);
        });
        cx.simulate_keystrokes("backspace backspace backspace backspace");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(ref_input.read(cx).value(), ""));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.ref_query.as_deref(), Some(""));
            assert_eq!(view.ref_results.len(), 1);
            assert!(!view.ref_searching);
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.compare_open = false;
                view.picking_ref = None;
                cx.notify();
            });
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
        cx.update(|window, cx| {
            ref_input.update(cx, |state, cx| state.set_value("🦀".repeat(61), window, cx));
            view.update(cx, |view, cx| {
                view.search_refs(window, cx);
                assert!(view.ref_error.is_some());
                assert!(view.ref_results.is_empty());
            });
        });
        cx.update(|window, cx| {
            ref_input.update(cx, |state, cx| state.set_value("new", window, cx));
            view.update(cx, |view, cx| {
                view.search_refs(window, cx);
                assert!(view.ref_error.is_none());
                let generation = view.ref_generation;
                view.disconnect(window, cx);
                assert!(view.ref_generation > generation);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(!view.ref_searching);
            assert!(view.ref_results.is_empty());
            assert!(view.ref_input.read(cx).value().is_empty());
        });
    }

    #[test]
    fn live_refresh_keeps_only_unchanged_reviewed_patches() {
        let old: DiffResponse = serde_json::from_str(&multi_diff("worktree")).unwrap();
        let marks = old.files.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
        assert!(marks.len() >= 2);
        let mut new = old.clone();
        new.revision = "later".into();
        new.files[0].hunks[0].lines[0].text.push_str(" changed");
        let kept = unchanged_reviewed_files(&old, &new, &marks);
        assert!(!kept.contains(&marks[0]));
        assert!(kept.contains(&marks[1]));
        new.base = "different".into();
        assert!(unchanged_reviewed_files(&old, &new, &marks).is_empty());
    }

    #[gpui::test]
    fn reviewed_scope_and_save_order_survive_reconnect(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = format!("{}?source=worktree", fake_service());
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
        std::fs::write(
            &state_path,
            br#"{"reviewed":{"d1":["f1"],"pinned":["f1"]}}"#,
        )
        .unwrap();
        let link = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.store = state::try_load_from(&state_path).unwrap();
                view.state_file = Some(state_path.clone());
                view.split = false;
                view.single_file = false;
                view.link
                    .update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
                view.connect(window, cx);
                view.link.clone()
            })
        });
        cx.run_until_parked();
        let (original, key) = cx.update(|_, cx| {
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert!(
                loaded.reviewed.is_empty(),
                "ambiguous legacy mark must stay hidden"
            );
            (
                (*loaded.diff).clone(),
                reviewed_key(&loaded.diff, &loaded.bootstrap.repo.path),
            )
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        // The save runs on the background executor, so nothing is on disk yet.
        let queue = cx.update(|_, cx| Arc::clone(&view.read(cx).state_saves.queue));
        assert!(queue.lock().expect("save queue lock poisoned").running);
        assert!(
            !state::try_load_from(&state_path)
                .unwrap()
                .reviewed
                .contains_key(&key)
        );
        cx.executor().run_until_parked();
        let saved = state::try_load_from(&state_path).unwrap();
        assert_eq!(saved.reviewed[&key], ["f1"]);
        assert!(!queue.lock().expect("save queue lock poisoned").running);

        // Queue a second, opposite snapshot while the first save is still in
        // flight; only the latest snapshot may reach the file.
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        cx.executor().run_until_parked();
        assert_eq!(
            state::try_load_from(&state_path).unwrap().reviewed[&key],
            ["f1"]
        );
        // One more clean toggle so the later failure test starts from a
        // matching file.
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        cx.executor().run_until_parked();
        assert!(state::try_load_from(&state_path).unwrap().reviewed[&key].is_empty());

        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.state_file = Some(state_path.join("not-a-directory"));
                view.toggle_reviewed("f1", cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).state_warning.is_some());
            assert_eq!(view.read(cx).loaded.as_ref().unwrap().reviewed, ["f1"]);
        });
        assert!(state::try_load_from(&state_path).unwrap().reviewed[&key].is_empty());
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.state_file = Some(state_path.clone());
                view.save_store(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).state_warning.is_none()));
        let saved = state::try_load_from(&state_path).unwrap();
        for key in [key.as_str(), "d1", "pinned"] {
            assert_eq!(saved.reviewed[key], ["f1"]);
        }

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.disconnect(window, cx);
                view.store = saved;
                link.update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
                view.connect(window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert_eq!(view.loaded.as_ref().unwrap().reviewed, ["f1"]);
                let mut new_revision = original.clone();
                new_revision.revision = "r2".into();
                let mut new_base = original.clone();
                new_base.base = "different resolved base".into();
                let mut new_target = original.clone();
                new_target.target = "different snapshot".into();
                for diff in [new_revision, new_base, new_target] {
                    let highlights = highlight::compute(&diff, false);
                    view.apply_loaded_diff(diff, highlights, cx);
                    assert!(view.loaded.as_ref().unwrap().reviewed.is_empty());
                }

                let mut alias = original.clone();
                alias.id = "alias".into();
                view.apply_loaded_diff(alias, highlight::compute(&original, false), cx);
                assert_eq!(view.loaded.as_ref().unwrap().reviewed, ["f1"]);

                let mut pinned = original.clone();
                pinned.source = DiffSource::Commit;
                pinned.id = "pinned".into();
                view.apply_loaded_diff(pinned, highlight::compute(&original, false), cx);
                assert_eq!(view.loaded.as_ref().unwrap().reviewed, ["f1"]);
            })
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.switch_worktree(Some("/linked".into()), false, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view.switch_error.is_none());
            assert!(view.loaded.as_ref().unwrap().reviewed.is_empty());
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.switch_worktree(None, false, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).loaded.as_ref().unwrap().reviewed, ["f1"]));
        // Quit while a save is queued but not written; it must still land.
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_reviewed("f1", cx)));
        drop(view);
        drop(link);
        cx.cx.update(App::shutdown);
        assert!(state::try_load_from(&state_path).unwrap().reviewed[&key].is_empty());
        assert!(
            !std::fs::read_to_string(&state_path)
                .unwrap()
                .contains("/tmp/")
        );
        std::fs::remove_file(&state_path).unwrap();
    }

    #[gpui::test]
    fn single_file_mode_persists_and_keeps_original_indexes(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-mode-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.goto_file(1, cx));
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 1);
            assert!(loaded.rows.iter().any(|row| row.file() == 0));
            assert!(loaded.rows.iter().any(|row| row.file() == 1));
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_file_mode(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(view.single_file);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 1);
            assert_eq!(loaded.rows[0], Row::File { file: 1 });
            assert!(loaded.rows.iter().all(|row| row.file() == 1));
            assert_eq!(loaded.rows.len(), 4);
        });
        assert!(state::load_from(&state_path).single_file);
        cx.update(|_, cx| view.update(cx, |view, cx| view.goto_file(0, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.rows[0], Row::File { file: 0 });
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_file_mode(cx)));
        cx.run_until_parked();
        assert!(!state::load_from(&state_path).single_file);
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn setup_and_context_keep_the_commit_review_and_dirty_draft(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_diff_request(
            |source, request| {
                let mut diff: DiffResponse = serde_json::from_str(&multi_diff(source)).unwrap();
                diff.target = "resolved-commit".into();
                if request.contains("context=20") && !request.contains("target=resolved-commit") {
                    diff.id = "wrong-comparison".into();
                }
                serde_json::to_string(&diff).unwrap()
            },
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-context-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(
            cx,
            view.clone(),
            &format!("{url}?source=commit&target=older"),
            &state_path,
        );
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_input("keep this draft");
        cx.update(|_, cx| {
            view.update(cx, |review, cx| {
                review.notes.push(serde_json::from_value(serde_json::json!({
                "id": "other-file-answer", "reviewId": "d2", "mode": "ask", "status": "sent",
                "body": "Why?", "answer": "Because.", "createdAt": "", "updatedAt": "",
                "anchor": {"path": "b.ts", "newLine": 2, "side": "new"}
            })).unwrap());
                review.step_answer(false, cx);
                assert_eq!(review.answer_id.as_deref(), Some("other-file-answer"));
                assert_eq!(review.loaded.as_ref().unwrap().selected_file, 0);
                assert!(review.composer_row_index().is_some());
                review.answer_id = None;
            })
        });
        click_selector(cx, "command-palette", gpui::Modifiers::none());
        cx.simulate_input("SSH");
        draw_window(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|window, cx| {
            let review = view.read(cx);
            assert!(review.setup_open);
            assert_eq!(review.phase, Phase::Loaded);
            assert!(review.composer.is_some());
            assert!(
                review.setup.read(cx).target_is_focused(window, cx),
                "setup command focuses the install target during review"
            );
        });
        click_selector(cx, "close-server-setup", gpui::Modifiers::none());
        cx.update(|_, cx| {
            view.update(cx, |review, cx| {
                let composer = review.composer.as_ref().unwrap().entity.clone();
                composer.update(cx, |composer, cx| composer.set_saving(true, cx));
                let generation = review.generation;
                review.toggle_context(cx);
                assert!(!review.switching);
                assert_eq!(review.generation, generation);
                composer.update(cx, |composer, cx| composer.set_saving(false, cx));
                review.toggle_context(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |review, _| {
                assert!(review.switch_error.is_none());
                assert!(review.connection.as_ref().unwrap().expanded_context);
                let diff = &review.loaded.as_ref().unwrap().diff;
                assert_eq!(diff.id, "d2");
                assert_eq!(diff.target, "resolved-commit");
                let save = review
                    .draft_model
                    .begin_save(&diff.id, &diff.revision)
                    .unwrap();
                assert_eq!(save.content.body, "keep this draft");
            })
        });
        let _ = std::fs::remove_file(state_path);
    }

    fn context_hunk_fixture(source: &str, expanded: bool) -> String {
        use diff_tool_native::wire::{
            DiffFile, DiffHunk, DiffLine, DiffLineType, DiffResponse, DiffSource, DiffSummary,
            FileStatus,
        };
        let source = match source {
            "commit" => DiffSource::Commit,
            "branch" => DiffSource::Branch,
            "turn" => DiffSource::Turn,
            _ => DiffSource::Worktree,
        };
        let line = |kind, text: String, old_line, new_line| DiffLine {
            kind,
            text,
            old_line,
            new_line,
        };
        let base_hunks = vec![
            DiffHunk {
                header: "@@ -7,7 +7,7 @@".into(),
                old_start: 7,
                new_start: 7,
                lines: vec![
                    line(DiffLineType::Context, "c7".into(), Some(7), Some(7)),
                    line(DiffLineType::Context, "c8".into(), Some(8), Some(8)),
                    line(DiffLineType::Context, "c9".into(), Some(9), Some(9)),
                    line(DiffLineType::Delete, "old10".into(), Some(10), None),
                    line(DiffLineType::Add, "new10".into(), None, Some(10)),
                    line(DiffLineType::Context, "c11".into(), Some(11), Some(11)),
                    line(DiffLineType::Context, "c12".into(), Some(12), Some(12)),
                    line(DiffLineType::Context, "c13".into(), Some(13), Some(13)),
                ],
            },
            DiffHunk {
                header: "@@ -20,7 +20,7 @@".into(),
                old_start: 20,
                new_start: 20,
                lines: vec![
                    line(DiffLineType::Context, "c20".into(), Some(20), Some(20)),
                    line(DiffLineType::Context, "c21".into(), Some(21), Some(21)),
                    line(DiffLineType::Context, "c22".into(), Some(22), Some(22)),
                    line(DiffLineType::Delete, "old23".into(), Some(23), None),
                    line(DiffLineType::Add, "new23".into(), None, Some(23)),
                    line(DiffLineType::Context, "c24".into(), Some(24), Some(24)),
                    line(DiffLineType::Context, "c25".into(), Some(25), Some(25)),
                    line(DiffLineType::Context, "c26".into(), Some(26), Some(26)),
                ],
            },
        ];
        let hunks = if expanded {
            let mut lines = Vec::new();
            for n in 1..=35 {
                if n == 10 || n == 23 {
                    lines.push(line(DiffLineType::Delete, format!("old{n}"), Some(n), None));
                    lines.push(line(DiffLineType::Add, format!("new{n}"), None, Some(n)));
                } else {
                    lines.push(line(
                        DiffLineType::Context,
                        format!("c{n}"),
                        Some(n),
                        Some(n),
                    ));
                }
            }
            vec![DiffHunk {
                header: "@@ -1,35 +1,35 @@".into(),
                old_start: 1,
                new_start: 1,
                lines,
            }]
        } else {
            base_hunks
        };
        let diff = DiffResponse {
            previews: Default::default(),
            id: "d-context".into(),
            revision: "r-context".into(),
            source,
            label: "Context review".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![DiffFile {
                id: "f1".into(),
                submodule_path: None,
                old_path: "a.ts".into(),
                new_path: "a.ts".into(),
                status: FileStatus::Modified,
                additions: 2,
                deletions: 2,
                hunks,
            }],
            summary: DiffSummary {
                files: 1,
                additions: 2,
                deletions: 2,
            },
        };
        serde_json::to_string(&diff).unwrap()
    }

    #[test]
    fn selective_context_keeps_top_hunk_row_by_index() {
        let base: DiffResponse =
            serde_json::from_str(&context_hunk_fixture("worktree", false)).unwrap();
        let expanded: DiffResponse =
            serde_json::from_str(&context_hunk_fixture("worktree", true)).unwrap();
        let old_rows = rows::index_view(&base, false, None);
        let new_rows = rows::index_view(&expanded, false, None);
        let top = Row::Hunk { file: 0, hunk: 0 };
        assert_eq!(old_rows[1], top);
        assert_ne!(
            base.files[0].hunks[0].header,
            expanded.files[0].hunks[0].header
        );
        assert_eq!(
            remap_context_scroll_row(&base, top, None, &expanded, &new_rows),
            Some(1)
        );
    }

    #[gpui::test]
    fn selective_hunk_context_is_reversible_and_preserves_draft(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        cx.update(gpui_kit::init);
        let context_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let calls = context_calls.clone();
        let url = service_with_diff_request(
            move |source, request| {
                let expanded = request.contains("context=20");
                if expanded {
                    calls.fetch_add(1, Ordering::SeqCst);
                }
                context_hunk_fixture(source, expanded)
            },
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-selective-context-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        let base_hunks = cx.update(|_, cx| {
            view.read(cx).loaded.as_ref().unwrap().base_diff.files[0]
                .hunks
                .clone()
        });

        // A dirty draft anchored in the first hunk must survive context edits.
        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_input("keep this draft");
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert_eq!(
                review
                    .draft_model
                    .content()
                    .map(|content| content.body.as_str()),
                Some("keep this draft")
            );
        });

        click_selector(cx, "hunk-context-0-0", gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            let loaded = review.loaded.as_ref().unwrap();
            let first = &loaded.diff.files[0].hunks[0];
            let second = &loaded.diff.files[0].hunks[1];
            assert_eq!(first.lines.len(), 20, "20 context around hunk 0");
            assert_eq!(first.lines.first().unwrap().old_line, Some(1));
            assert_eq!(first.lines.last().unwrap().old_line, Some(19));
            assert_eq!(*second, base_hunks[1], "other hunk stays unchanged");
            assert_eq!(loaded.diff.id, loaded.base_diff.id);
            assert_eq!(loaded.diff.revision, loaded.base_diff.revision);
            assert_eq!(loaded.diff.label, loaded.base_diff.label);
            assert_eq!(
                review
                    .draft_model
                    .content()
                    .map(|content| content.body.as_str()),
                Some("keep this draft")
            );
            assert!(review.composer.is_some());
            assert_eq!(context_calls.load(Ordering::SeqCst), 1);
        });

        click_selector(cx, "hunk-context-0-0", gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            let loaded = review.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.files[0].hunks, base_hunks);
            assert_eq!(context_calls.load(Ordering::SeqCst), 1, "cached collapse");
            assert_eq!(
                review
                    .draft_model
                    .content()
                    .map(|content| content.body.as_str()),
                Some("keep this draft")
            );
        });

        // Re-expanding from the cached 20-context response needs no request.
        cx.update(|_, cx| {
            view.update(cx, |review, cx| review.toggle_hunk_context(0, 0, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert_eq!(context_calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                review.loaded.as_ref().unwrap().diff.files[0].hunks[0]
                    .lines
                    .len(),
                20
            );
        });

        // Global 20-context still works and keeps the selective choices on return.
        cx.update(|_, cx| {
            view.update(cx, |review, cx| review.toggle_context(cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert!(review.connection.as_ref().unwrap().expanded_context);
            let loaded = review.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.files[0].hunks.len(), 1);
            assert_eq!(loaded.diff.files[0].hunks[0].lines.len(), 37);
            assert_eq!(
                review
                    .draft_model
                    .content()
                    .map(|content| content.body.as_str()),
                Some("keep this draft")
            );
        });
        cx.update(|_, cx| {
            view.update(cx, |review, cx| review.toggle_context(cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert!(!review.connection.as_ref().unwrap().expanded_context);
            let loaded = review.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.files[0].hunks[0].lines.len(), 20);
            assert_eq!(loaded.diff.files[0].hunks[1], base_hunks[1]);
            assert_eq!(
                review
                    .draft_model
                    .content()
                    .map(|content| content.body.as_str()),
                Some("keep this draft")
            );
        });
        let _ = std::fs::remove_file(state_path);
    }

    #[gpui::test]
    fn selective_context_safely_handles_merged_expanded_hunks(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_diff_request(
            |source, request| context_hunk_fixture(source, request.contains("context=20")),
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-merged-context-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        let base = cx.update(|_, cx| {
            view.read(cx).loaded.as_ref().unwrap().base_diff.files[0]
                .hunks
                .clone()
        });
        cx.update(|_, cx| {
            view.update(cx, |review, cx| review.toggle_hunk_context(0, 0, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            let loaded = review.loaded.as_ref().unwrap();
            let first = &loaded.diff.files[0].hunks[0];
            let second = &loaded.diff.files[0].hunks[1];
            assert_eq!(first.lines.len(), 20);
            assert_eq!(second, &base[1], "merged response must not absorb hunk 1");
            let first_last = first.lines.last().unwrap().old_line.unwrap();
            let second_first = second.lines.first().unwrap().old_line.unwrap();
            assert_eq!(first_last + 1, second_first, "no overlap or gap");
        });
        let _ = std::fs::remove_file(state_path);
    }

    #[gpui::test]
    fn scrollbar_reaches_unmeasured_rows_after_indexing(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(
            |source| {
                let mut diff: DiffResponse = serde_json::from_str(&multi_diff(source)).unwrap();
                let hunk = &mut diff.files[0].hunks[0];
                hunk.lines = (1..=2_000)
                    .map(|n| {
                        let mut line = hunk.lines[1].clone();
                        line.new_line = Some(n);
                        line
                    })
                    .collect();
                serde_json::to_string(&diff).unwrap()
            },
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-scrollbar-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.simulate_resize(size(px(1200.), px(700.)));
        for reindex in [false, true] {
            if reindex {
                cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
                cx.run_until_parked();
                cx.simulate_resize(size(px(1000.), px(700.)));
            }
            draw_window(cx);
            cx.update(|_, cx| {
                let list = &view.read(cx).loaded.as_ref().unwrap().list;
                list.scrollbar_drag_started();
                let end = list.max_offset_for_scrollbar().y;
                list.set_offset_from_scrollbar(gpui::point(px(0.), -end));
                let top = list.logical_scroll_top().item_ix;
                assert!(
                    top > 1_900,
                    "drag landed on row {top}, out of {} (range {end:?}, reindex {reindex})",
                    list.item_count()
                );
                list.scrollbar_drag_ended();
                list.scroll_to(ListOffset::default());
            });
            draw_window(cx);
        }
        let _ = std::fs::remove_file(state_path);
    }

    #[gpui::test]
    fn hunk_navigation_crosses_short_pages_that_fit_the_viewport(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(
            |source| {
                let mut diff: DiffResponse = serde_json::from_str(&multi_diff(source)).unwrap();
                diff.files[0].hunks.truncate(1);
                serde_json::to_string(&diff).unwrap()
            },
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-short-pages-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        draw_window(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let loaded = view.loaded.as_ref().unwrap();
                assert_eq!(loaded.selected_file, 0);
                assert_eq!(loaded.list.is_scrolled_to_end(), None);
                assert_eq!(loaded.list.logical_scroll_top().item_ix, 0);
                view.next_hunk(cx);
            })
        });
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert_eq!(view.loaded.as_ref().unwrap().selected_file, 1);
                view.previous_hunk(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).loaded.as_ref().unwrap().selected_file, 0));
        let _ = std::fs::remove_file(state_path);
    }

    #[gpui::test]
    fn previous_next_file_and_hunk_navigation(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-nav-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);
        let anchor = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let view = view.read(cx);
                let loaded = view.loaded.as_ref().unwrap();
                (loaded.list.logical_scroll_top(), loaded.selected_file)
            })
        };
        let (top, selected) = anchor(cx);
        assert_eq!(top.item_ix, 0);
        assert_eq!(selected, 0);

        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_file(cx)));
        assert_eq!(anchor(cx).0.item_ix, 0);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_file(cx)));
        let (top, selected) = anchor(cx);
        assert_eq!(selected, 1);
        assert_eq!(top.item_ix, 6);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_file(cx)));
        assert_eq!(anchor(cx).1, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_file(cx)));
        assert_eq!(anchor(cx).0.item_ix, 0);

        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 4);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        let (top, selected) = anchor(cx);
        assert_eq!(top.item_ix, 7);
        assert_eq!(selected, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 7);
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 4);
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 1);

        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 0);
            assert_eq!(loaded.rows[0], Row::File { file: 0 });
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        assert_eq!(anchor(cx).0.item_ix, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        assert_eq!(anchor(cx).0.item_ix, 4);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_hunk(cx)));
        cx.run_until_parked();
        assert_eq!(anchor(cx).1, 1);
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_hunk(cx)));
        cx.run_until_parked();
        assert_eq!(anchor(cx).1, 0);
        assert_eq!(anchor(cx).0.item_ix, 4);
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_file(cx)));
        cx.run_until_parked();
        let view_ref = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            (loaded.selected_file, loaded.rows[0])
        });
        assert_eq!(view_ref.0, 1);
        assert_eq!(view_ref.1, Row::File { file: 1 });
        cx.update(|_, cx| view.update(cx, |view, cx| view.previous_file(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 0);
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn layout_switch_keeps_single_file_selection_and_anchor(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-layout-anchor-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, _| {
                if let Some(loaded) = view.loaded.as_mut() {
                    loaded.list.scroll_to(ListOffset {
                        item_ix: 3,
                        offset_in_item: px(6.),
                    });
                }
            });
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.list.logical_scroll_top().item_ix, 3);
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert!(view.split);
            assert_eq!(loaded.selected_file, 0);
            assert_eq!(loaded.rows.len(), 5);
            let top = loaded.list.logical_scroll_top();
            assert_eq!(top.item_ix, 2);
            assert_eq!(top.offset_in_item, px(6.));
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            let top = loaded.list.logical_scroll_top();
            assert_eq!(top.item_ix, 3);
            assert_eq!(top.offset_in_item, px(6.));
        });
        cx.run_until_parked();
        let saved = state::load_from(&state_path);
        assert!(saved.single_file);
        assert!(!saved.split);
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn switching_to_empty_source_resets_selection_and_navigation(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(
            |source| {
                if source == "commit" {
                    empty_diff(source)
                } else {
                    multi_diff(source)
                }
            },
            None,
        );
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-empty-switch-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |view, cx| view.goto_file(1, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.source, DiffSource::Commit);
            assert!(loaded.diff.files.is_empty());
            assert_eq!(loaded.selected_file, 0);
            assert!(loaded.rows.is_empty());
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.next_file(cx);
                view.previous_file(cx);
                view.next_hunk(cx);
                view.previous_hunk(cx);
                view.toggle_layout(cx);
                view.toggle_file_mode(cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert!(loaded.rows.is_empty());
            assert_eq!(loaded.selected_file, 0);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn source_switch_uses_layout_changed_while_loading(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let url = service_with_gate(multi_diff, Some(gate.clone()));
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-stale-layout-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        assert!(!cx.update(|_, cx| view.read(cx).split));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let dark = false;
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.search_refs(window, cx);
                assert!(view.ref_searching && view.switching);
                view.toggle_layout(cx);
            })
        });
        gate.store(true, std::sync::atomic::Ordering::SeqCst);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            assert!(!view.ref_searching);
            assert!(view.split);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.source, DiffSource::Commit);
            let expected = rows::index_view(&loaded.diff, true, None);
            assert_eq!(loaded.rows.len(), expected.len());
            assert_eq!(loaded.rows.len(), 9);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    /// Serves a bootstrap and one diff per request, recording the exact
    /// path+query of every `/api/diff` request for encoding assertions.
    fn comparison_service(record: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..40 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let first_line = request.lines().next().unwrap_or("").to_string();
                let source = if request.contains("source=turn") {
                    "turn"
                } else if request.contains("source=commit") {
                    "commit"
                } else if request.contains("source=branch") {
                    "branch"
                } else {
                    "worktree"
                };
                let body = if request.contains("/api/bootstrap") {
                    r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[{"id":"turn-1","sessionId":"local","status":"ready","startedAt":"2025-01-01T10:00:00.000Z","readyAt":"2025-01-01T10:01:00.000Z","beforeTree":"b","afterTree":"a","label":"Fix parser"}],"sessions":[],"herdrAvailable":false}"#.to_string()
                } else if request.contains("/api/notes") {
                    r#"{"notes":[]}"#.to_string()
                } else if request.contains("/api/refs") {
                    r#"{"refs":[]}"#.to_string()
                } else {
                    if first_line.contains("/api/diff") {
                        record
                            .lock()
                            .unwrap()
                            .push(first_line.split(' ').nth(1).unwrap_or("").to_string());
                    }
                    diff(source)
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

    fn diff(source: &str) -> String {
        format!(
            r#"{{"id":"d1","revision":"r1","source":"{source}","label":"L","base":"HEAD","target":"worktree","files":[{{"id":"f1","oldPath":"a.ts","newPath":"a.ts","status":"modified","additions":1,"deletions":1,"hunks":[{{"header":"@@ -1 +1 @@","oldStart":1,"newStart":1,"lines":[{{"type":"delete","text":"old","oldLine":1,"newLine":null}},{{"type":"add","text":"new","oldLine":null,"newLine":1}}]}}]}}],"summary":{{"files":1,"additions":1,"deletions":1}}}}"#
        )
    }

    fn set_compare_inputs(
        cx: &mut gpui::VisualTestContext,
        view: Entity<Review>,
        target: &str,
        base: &str,
    ) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.target_input.update(cx, |state, cx| {
                    state.set_value(target.to_string(), window, cx)
                });
                view.base_input.update(cx, |state, cx| {
                    state.set_value(base.to_string(), window, cx)
                });
            })
        });
    }

    fn apply_compare_source(
        cx: &mut gpui::VisualTestContext,
        view: Entity<Review>,
        source: DiffSource,
    ) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.apply_comparison(source, window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    #[test]
    fn comparison_presets_match_client_quick_choices() {
        let refs = vec![
            RefSuggestion {
                name: "feature/x".into(),
                kind: RefKind::Branch,
                detail: Some("Local branch".into()),
            },
            RefSuggestion {
                name: "abc1234".into(),
                kind: RefKind::Commit,
                detail: Some("Fix parser".into()),
            },
            RefSuggestion {
                name: "def5678".into(),
                kind: RefKind::Commit,
                detail: Some("Initial commit".into()),
            },
            RefSuggestion {
                name: "origin/main".into(),
                kind: RefKind::Branch,
                detail: Some("Remote branch".into()),
            },
        ];
        let labels = |source, role, refs: &[RefSuggestion]| {
            comparison_presets(source, role, refs)
                .into_iter()
                .map(|choice| (choice.value, choice.label, choice.detail))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(DiffSource::Commit, CompareRole::Target, &refs),
            vec![
                ("".into(), "Latest commit", "HEAD".into()),
                ("HEAD~1".into(), "Previous commit", "HEAD~1".into()),
                ("origin/main".into(), "Main branch", "origin/main".into()),
            ]
        );
        assert_eq!(
            labels(DiffSource::Branch, CompareRole::Target, &refs),
            vec![
                ("".into(), "Current branch", "HEAD".into()),
                ("HEAD~1".into(), "Previous commit", "HEAD~1".into()),
                ("origin/main".into(), "Main branch", "origin/main".into()),
            ]
        );
        assert_eq!(
            labels(DiffSource::Worktree, CompareRole::Base, &refs),
            vec![
                ("".into(), "Latest commit", "HEAD".into()),
                ("HEAD~1".into(), "Previous commit", "HEAD~1".into()),
                ("origin/main".into(), "Main branch", "origin/main".into()),
            ]
        );
        assert_eq!(
            labels(DiffSource::Commit, CompareRole::Base, &refs),
            vec![
                (
                    "".into(),
                    "Parent commit",
                    "Parent of the selected commit".into()
                ),
                ("HEAD".into(), "Latest commit", "HEAD".into()),
                ("HEAD~1".into(), "Previous commit", "HEAD~1".into()),
                ("origin/main".into(), "Main branch", "origin/main".into()),
            ]
        );
        assert_eq!(
            labels(DiffSource::Branch, CompareRole::Base, &refs),
            vec![
                (
                    "".into(),
                    "Automatic merge base",
                    "Upstream or main branch".into()
                ),
                ("HEAD".into(), "Latest commit", "HEAD".into()),
                ("HEAD~1".into(), "Previous commit", "HEAD~1".into()),
                ("origin/main".into(), "Main branch", "origin/main".into()),
            ]
        );
        // A single commit result keeps only the default and main-branch presets.
        assert_eq!(
            labels(DiffSource::Commit, CompareRole::Base, &refs[..2]),
            vec![
                (
                    "".into(),
                    "Parent commit",
                    "Parent of the selected commit".into()
                ),
                ("HEAD".into(), "Latest commit", "HEAD".into()),
            ]
        );
    }

    #[gpui::test]
    fn picker_uses_visible_defaults_and_recolors_code(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = comparison_service(Default::default());
        let path = std::env::temp_dir().join(format!("diff-picker-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        cx.simulate_resize(size(px(640.), px(440.)));
        connect_review_with(cx, view.clone(), &url, &path);
        let dark = cx.update(|_, cx| cx.theme().mode.is_dark());
        click_selector(cx, "view-picker", Default::default());
        click_selector(cx, "theme-toggle", Default::default());
        draw_window(cx);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_ne!(cx.theme().mode.is_dark(), dark);
            assert_eq!(
                view.read(cx).loaded.as_ref().unwrap().highlights.dark,
                !dark
            );
        });
        cx.simulate_keystrokes("escape");
        click_selector(cx, "compare-picker", Default::default());
        cx.run_until_parked();
        draw_window(cx);
        let bounds = cx.debug_bounds("comparison-picker-content").unwrap();
        assert!(
            bounds.right() <= px(640.) && bounds.bottom() <= px(440.),
            "{bounds:?}"
        );
        click_selector(cx, "compare-Branch", Default::default());
        set_compare_inputs(cx, view.clone(), "feature", "main");
        click_selector(cx, "compare-Commit", Default::default());
        cx.update(|_, cx| assert!(view.read(cx).target_input.read(cx).value().is_empty()));
        click_selector(cx, "compare-Branch", Default::default());
        cx.update(|_, cx| assert_eq!(view.read(cx).base_input.read(cx).value().as_ref(), "main"));
        click_selector(cx, "choose-base", Default::default());
        cx.run_until_parked();
        click_selector(cx, "compare-base-choice-0", Default::default());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert!(review.base_input.read(cx).value().is_empty());
            assert_eq!(review.target_input.read(cx).value().as_ref(), "feature");
            assert_eq!(
                review.loaded.as_ref().unwrap().diff.source,
                DiffSource::Turn
            );
        });
        click_selector(cx, "apply-comparison", Default::default());
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("comparison-picker-content").is_none());
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).loaded.as_ref().unwrap().diff.source,
                DiffSource::Branch
            )
        });
        click_selector(cx, "compare-picker", Default::default());
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).target_input.read(cx).value().as_ref(),
                "feature"
            )
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn comparison_query_encoding_and_optional_base(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let record = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let url = comparison_service(record.clone());
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-compare-encoding-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);

        // Simple default: empty inputs apply the worktree source only.
        apply_compare_source(cx, view.clone(), DiffSource::Worktree);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().diff.source,
                DiffSource::Worktree
            );
        });

        // Target and base refs are form-encoded in the actual URL query.
        set_compare_inputs(cx, view.clone(), "feature/x y", "main v1");
        apply_compare_source(cx, view.clone(), DiffSource::Commit);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().diff.source,
                DiffSource::Commit
            );
            assert!(view.switch_error.is_none());
        });

        // An empty target is omitted; only the base is sent for a branch source.
        set_compare_inputs(cx, view.clone(), "", "refs/heads/main");
        apply_compare_source(cx, view.clone(), DiffSource::Branch);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().diff.source,
                DiffSource::Branch
            );
        });

        let queries = record.lock().unwrap().clone();
        assert_eq!(queries.len(), 4, "queries: {queries:?}");
        assert_eq!(queries[0], "/api/diff?source=turn&turnId=turn-1");
        assert_eq!(queries[1], "/api/diff?source=worktree");
        assert_eq!(
            queries[2],
            "/api/diff?source=commit&target=feature%2Fx+y&base=main+v1"
        );
        assert_eq!(
            queries[3],
            "/api/diff?source=branch&base=refs%2Fheads%2Fmain"
        );
        let _ = std::fs::remove_file(&state_path);
    }

    /// Serves the bootstrap normally but fails `/api/diff` for commit
    /// comparisons, to check that a failed load keeps the visible diff.
    fn failing_compare_service() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..40 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let source = if request.contains("source=turn") {
                    "turn"
                } else {
                    "worktree"
                };
                let body = if request.contains("/api/bootstrap") {
                    r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[{"id":"turn-1","sessionId":"local","status":"ready","startedAt":"2025-01-01T10:00:00.000Z","readyAt":"2025-01-01T10:01:00.000Z","beforeTree":"b","afterTree":"a","label":"Fix parser"}],"sessions":[],"herdrAvailable":false}"#.to_string()
                } else if request.contains("/api/notes") {
                    r#"{"notes":[]}"#.to_string()
                } else if request.contains("source=commit") {
                    let error = r#"{"error":"comparison failed"}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        error.len(),
                        error
                    );
                    continue;
                } else {
                    diff(source)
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
    fn failed_comparison_preserves_visible_diff(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = failing_compare_service();
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-compare-failure-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        set_compare_inputs(cx, view.clone(), "abc123", "");
        apply_compare_source(cx, view.clone(), DiffSource::Commit);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            assert!(
                view.switch_error
                    .as_deref()
                    .is_some_and(|error| error.contains("comparison failed")),
                "error: {:?}",
                view.switch_error
            );
            assert_eq!(view.phase, Phase::Loaded);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.id, "d1");
            assert_eq!(loaded.diff.source, DiffSource::Turn);
            assert_eq!(loaded.rows.len(), 4);
            assert_eq!(loaded.selected_file, 0);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    fn worktree_list_body() -> String {
        r#"{"worktrees":[{"path":"/tmp/repo","name":"repo","branch":"main","current":true,"changes":1},{"path":"/tmp/linked","name":"linked","branch":"agent/task","current":false,"changes":null}]}"#.to_string()
    }

    fn worktree_diff(id: &str, source: &str) -> String {
        format!(
            r#"{{"id":"{id}","revision":"r1","source":"{source}","label":"{id}","base":"HEAD","target":"worktree","files":[{{"id":"f1","oldPath":"a.ts","newPath":"a.ts","status":"modified","additions":1,"deletions":1,"hunks":[{{"header":"@@ -1 +1 @@","oldStart":1,"newStart":1,"lines":[{{"type":"delete","text":"old","oldLine":1,"newLine":null}},{{"type":"add","text":"new","oldLine":null,"newLine":1}}]}}]}}],"summary":{{"files":1,"additions":1,"deletions":1}}}}"#
        )
    }

    fn worktree_service(
        worktrees_body: String,
        worktrees_status: u16,
        fail_linked_diff: bool,
    ) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..40 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                if request.contains("/api/worktrees") {
                    let reason = if worktrees_status == 200 {
                        "OK"
                    } else {
                        "Error"
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {worktrees_status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        worktrees_body.len(),
                        worktrees_body
                    );
                    continue;
                }
                if request.contains("/api/bootstrap") {
                    let body = r#"{"repo":{"name":"repo","path":"/tmp/repo","branch":"main","head":null},"turns":[{"id":"turn-1","sessionId":"local","status":"ready","startedAt":"2025-01-01T10:00:00.000Z","readyAt":"2025-01-01T10:01:00.000Z","beforeTree":"b","afterTree":"a","label":"Fix parser"}],"sessions":[],"herdrAvailable":false}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    continue;
                }
                if request.contains("/api/diff") {
                    let linked = request.contains("worktree=");
                    if linked && fail_linked_diff {
                        let body = r#"{"error":"linked diff failed"}"#;
                        let _ = write!(
                            stream,
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                    } else {
                        let body = if request.contains("source=turn") {
                            worktree_diff("d-turn", "turn")
                        } else if linked {
                            worktree_diff("d-linked", "worktree")
                        } else {
                            worktree_diff("d1", "worktree")
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                    }
                    continue;
                }
                if request.contains("/api/notes") {
                    let body = r#"{"notes":[]}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    continue;
                }
                let body = r#"{"refs":[]}"#;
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

    fn session_service() -> String {
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let other_pi = "pi:ffffffffffffffffffffffffffffffff";
        let herdr = "herdr:abcdef0123456789abcdef0123456789";
        let bootstrap = format!(
            r#"{{"repo":{{"name":"repo","path":"/tmp/repo","branch":"main","head":null}},"turns":[{{"id":"pi-capturing","sessionId":"{pi}","status":"capturing","startedAt":"2025-01-01T09:00:00.000Z","readyAt":null,"beforeTree":"b","afterTree":null,"label":null}},{{"id":"pi-ready","sessionId":"{pi}","status":"ready","startedAt":"2025-01-01T09:30:00.000Z","readyAt":"2025-01-01T09:31:00.000Z","beforeTree":"b","afterTree":"a","label":"Pi fix"}},{{"id":"other-pi-ready","sessionId":"{other_pi}","status":"ready","startedAt":"2025-01-01T09:20:00.000Z","readyAt":"2025-01-01T09:21:00.000Z","beforeTree":"b","afterTree":"a","label":"Other Pi"}},{{"id":"herdr-ready","sessionId":"{herdr}","status":"ready","startedAt":"2025-01-01T09:10:00.000Z","readyAt":"2025-01-01T09:11:00.000Z","beforeTree":"b","afterTree":"a","label":"Herdr change"}},{{"id":"local-capturing","sessionId":"local","status":"capturing","startedAt":"2025-01-01T08:40:00.000Z","readyAt":null,"beforeTree":"b","afterTree":null,"label":null}},{{"id":"local-ready","sessionId":"local","status":"ready","startedAt":"2025-01-01T08:50:00.000Z","readyAt":"2025-01-01T08:51:00.000Z","beforeTree":"b","afterTree":"a","label":null}}],"sessions":[{{"id":"{pi}","name":"Pi · 01234567","status":"connected","cwd":"/tmp/repo"}},{{"id":"{other_pi}","name":"Pi · ffffffff","status":"connected","cwd":"/tmp/repo"}},{{"id":"{herdr}","name":"Herdr agent","status":"idle","cwd":"/tmp/repo"}}],"herdrAvailable":true}}"#
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..80 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]);
                let body = if request.contains("/api/worktrees") {
                    worktree_list_body()
                } else if request.contains("/api/bootstrap") {
                    bootstrap.clone()
                } else if request.contains("/api/notes") {
                    r#"{"notes":[]}"#.to_string()
                } else if request.contains("/api/refs") {
                    r#"{"refs":[]}"#.to_string()
                } else if request.contains("/api/diff") {
                    if request.contains("source=turn") {
                        let turn_id = request
                            .split("turnId=")
                            .nth(1)
                            .and_then(|rest| rest.split(['&', ' ']).next())
                            .unwrap_or("none");
                        worktree_diff(&format!("turn-{turn_id}"), "turn")
                    } else if request.contains("worktree=") {
                        worktree_diff("d-linked", "worktree")
                    } else {
                        worktree_diff("d1", "worktree")
                    }
                } else {
                    r#"{"refs":[]}"#.to_string()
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
    fn session_timeline_scopes_sessions_and_resets_on_disconnect(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let pi = "pi:0123456789abcdef0123456789abcdef";
        let herdr = "herdr:abcdef0123456789abcdef0123456789";
        let url = session_service();
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-session-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            // Unpinned: only the permitted non-Pi session is exposed, so it is
            // the single-session default.
            assert_eq!(
                view.selected_session,
                SelectedSession::Session(herdr.to_string())
            );
            let loaded = view.loaded.as_ref().unwrap();
            let connection = view.connection.as_ref().unwrap();
            let permitted: Vec<_> = connection
                .sessions(&loaded.bootstrap)
                .iter()
                .map(|session| session.id.as_str())
                .collect();
            assert_eq!(permitted, vec![herdr]);
            let timeline = view.timeline_turns(loaded);
            let ids: Vec<_> = timeline.iter().map(|turn| turn.id.as_str()).collect();
            assert_eq!(ids, vec!["herdr-ready", "local-capturing", "local-ready"]);
            assert!(timeline.iter().any(|turn| {
                turn.id == "local-capturing" && turn.status == TurnStatus::Capturing
            }));
            let ready: Vec<_> = connection
                .timeline(&loaded.bootstrap, view.selected_session.scope())
                .iter()
                .map(|turn| turn.id.as_str())
                .collect();
            assert_eq!(ready, vec!["herdr-ready", "local-ready"]);
        });

        // Pinned Pi link: its Pi session plus permitted non-Pi sessions are
        // exposed; the other, inaccessible Pi session stays hidden.
        cx.update(|window, cx| view.update(cx, |view, cx| view.disconnect(window, cx)));
        let pinned_url = format!("{url}?session={pi}#review=abcdef0123456789&source=worktree");
        connect_review_with(cx, view.clone(), &pinned_url, &state_path);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(
                view.selected_session,
                SelectedSession::Session(pi.to_string())
            );
            let loaded = view.loaded.as_ref().unwrap();
            let connection = view.connection.as_ref().unwrap();
            let permitted: Vec<_> = connection
                .sessions(&loaded.bootstrap)
                .iter()
                .map(|session| session.id.as_str())
                .collect();
            assert_eq!(permitted, vec![pi, herdr]);
            let timeline = view.timeline_turns(loaded);
            let ids: Vec<_> = timeline.iter().map(|turn| turn.id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["pi-capturing", "pi-ready", "local-capturing", "local-ready"]
            );
            assert!(!ids.contains(&"other-pi-ready"));
        });

        // Selecting a turn then a different session moves to that session's
        // first ready turn (or would fall back to the worktree if none exist).
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(
                    DiffSource::Turn,
                    None,
                    None,
                    Some("pi-ready".into()),
                    dark,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).loaded.as_ref().unwrap().diff.id,
                "turn-pi-ready"
            );
        });
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.select_session(SelectedSession::Manual, dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.selected_session, SelectedSession::Manual);
            assert_eq!(view.loaded.as_ref().unwrap().diff.id, "turn-local-ready");
        });

        // Linked worktrees expose no turns at all.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_worktree(Some("/tmp/linked".into()), dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert!(view.on_linked_worktree(loaded));
            assert!(view.timeline_turns(loaded).is_empty());
            let connection = view.connection.as_ref().unwrap();
            assert!(
                connection
                    .session_timeline(&loaded.bootstrap, view.selected_session.scope())
                    .is_empty()
            );
            assert_eq!(view.selected_session, SelectedSession::Manual);
        });

        cx.update(|window, cx| view.update(cx, |view, cx| view.disconnect(window, cx)));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.phase, Phase::Link);
            assert_eq!(view.selected_session, SelectedSession::Unselected);
            assert!(view.loaded.is_none());
            assert!(view.connection.is_none());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[test]
    fn timeline_labels_local_captures_and_fallbacks_by_source() {
        let mut local = Turn {
            id: "local-1".into(),
            session_id: "local".into(),
            status: TurnStatus::Ready,
            started_at: "2025-01-01T10:00:00.000Z".into(),
            ready_at: None,
            before_tree: "b".into(),
            after_tree: Some("a".into()),
            label: Some("Fix parser".into()),
        };
        assert_eq!(timeline_turn_label(&local), "Fix parser · Local capture");
        local.session_id = "herdr:1".into();
        assert_eq!(timeline_turn_label(&local), "Fix parser");
        assert_eq!(
            timeline_fallback_message(DiffSource::Worktree),
            Some("No captured turn for this session. Showing the worktree.")
        );
        assert_eq!(
            timeline_fallback_message(DiffSource::Commit),
            Some("No captured turn for this session.")
        );
        assert_eq!(
            timeline_fallback_message(DiffSource::Branch),
            Some("No captured turn for this session.")
        );
        assert_eq!(timeline_fallback_message(DiffSource::Turn), None);
    }

    #[gpui::test]
    fn worktree_selection_switches_linked_and_original(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = worktree_service(worktree_list_body(), 200, false);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-worktree-switch-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(view.worktrees.is_none());
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.id, "d-turn");
            assert_eq!(loaded.diff.source, DiffSource::Turn);
            assert_eq!(view.connection.as_ref().unwrap().selected_worktree(), None);
            assert!(!view.on_linked_worktree(loaded));
        });

        click_selector(cx, "compare-picker", Default::default());
        cx.run_until_parked();
        click_selector(cx, "switch-picker", Default::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.worktrees_loading);
            assert!(view.worktree_error.is_none());
            assert_eq!(view.worktrees.as_ref().unwrap().len(), 2);
        });

        click_selector(cx, "worktree-1", Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            assert!(view.switch_error.is_none());
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.id, "d-linked");
            assert_eq!(loaded.diff.source, DiffSource::Worktree);
            assert_eq!(loaded.bootstrap.repo.path, "/tmp/repo");
            assert_eq!(loaded.bootstrap.turns.len(), 1);
            assert_eq!(
                view.connection.as_ref().unwrap().selected_worktree(),
                Some("/tmp/linked")
            );
            assert!(view.on_linked_worktree(loaded));
        });

        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_worktree(None, dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.id, "d1");
            assert_eq!(view.connection.as_ref().unwrap().selected_worktree(), None);
            assert!(!view.on_linked_worktree(loaded));
        });
        if let Ok(saved) = std::fs::read_to_string(&state_path) {
            assert!(!saved.contains("/tmp/linked"));
            assert!(!saved.contains("/tmp/repo"));
        }
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn failed_worktree_switch_preserves_connection_and_diff(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = worktree_service(worktree_list_body(), 200, true);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-worktree-failure-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_worktree(Some("/tmp/linked".into()), dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.switching);
            assert!(
                view.switch_error
                    .as_deref()
                    .is_some_and(|error| error.contains("linked diff failed")),
                "error: {:?}",
                view.switch_error
            );
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.id, "d-turn");
            assert_eq!(loaded.diff.source, DiffSource::Turn);
            assert_eq!(loaded.rows.len(), 4);
            assert_eq!(loaded.selected_file, 0);
            assert_eq!(view.connection.as_ref().unwrap().selected_worktree(), None);
            assert!(!view.on_linked_worktree(loaded));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn worktree_list_error_and_empty_states_are_reported(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-worktree-list-test-{}.json",
            std::process::id()
        ));
        let error_url = worktree_service(
            r#"{"error":"worktrees unavailable"}"#.to_string(),
            500,
            false,
        );
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &error_url, &state_path);
        cx.update(|_, cx| view.update(cx, |view, cx| view.load_worktrees(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.worktrees_loading);
            assert!(view.worktrees.is_none());
            assert_eq!(
                view.worktree_error.as_deref(),
                Some("worktrees unavailable")
            );
        });

        cx.update(|window, cx| view.update(cx, |view, cx| view.disconnect(window, cx)));
        let empty_url = worktree_service(r#"{"worktrees":[]}"#.to_string(), 200, false);
        connect_review_with(cx, view.clone(), &empty_url, &state_path);
        cx.update(|_, cx| view.update(cx, |view, cx| view.load_worktrees(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert!(!view.worktrees_loading);
            assert!(view.worktree_error.is_none());
            assert!(view.worktrees.as_ref().unwrap().is_empty());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    fn set_file_filter(cx: &mut gpui::VisualTestContext, view: Entity<Review>, query: &str) {
        let filter = cx.update(|_, cx| view.read(cx).file_filter.clone());
        cx.update(|window, cx| {
            filter.update(cx, |state, cx| state.set_value(query, window, cx));
            // `set_value` does not emit InputEvent::Change, so run the same
            // refresh the input subscriber invokes when the user types.
            view.update(cx, |view, cx| view.refresh_file_filter(cx));
        });
    }

    #[gpui::test]
    fn file_filter_maps_nonzero_index_to_original_file(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-filter-index-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);
        set_file_filter(cx, view.clone(), "B.TS");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.file_map.as_slice(), &[1]);
            assert_eq!(loaded.file_list.item_count(), 1);
            assert_eq!(view.file_query, "B.TS");
        });
        // Navigation follows the filtered map and jumps to the original index.
        cx.update(|_, cx| view.update(cx, |view, cx| view.next_file(cx)));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            eprintln!(
                "DBG mine after next_file+draw: top={:?} b0={:?}",
                loaded.list.logical_scroll_top(),
                loaded.list.bounds_for_item(0)
            );
            assert_eq!(loaded.selected_file, 1);
            assert_eq!(loaded.list.logical_scroll_top().item_ix, 6);
            assert_eq!(loaded.rows[6].file(), 1);
        });
        // Clearing restores every file without changing the selected index.
        set_file_filter(cx, view.clone(), "");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.file_map.as_slice(), &[0, 1]);
            assert_eq!(loaded.file_list.item_count(), 2);
            assert_eq!(loaded.selected_file, 1);
            assert!(view.file_query.is_empty());
        });
        // Typing into the GPUI input emits Change and refreshes the mapping.
        let filter = cx.update(|_, cx| view.read(cx).file_filter.clone());
        cx.update(|window, cx| {
            filter.focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("b");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.file_map.as_slice(), &[1]);
            assert_eq!(view.file_query, "b");
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn file_filter_no_matches_and_source_switch_are_safe(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-filter-empty-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        set_file_filter(cx, view.clone(), "missing");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert!(loaded.file_map.is_empty());
            assert_eq!(loaded.file_list.item_count(), 0);
        });
        // Zero matches must not break navigation, hunks or single-file mode.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.set_single_file(true, cx);
                view.next_file(cx);
                view.previous_file(cx);
                view.next_hunk(cx);
                view.previous_hunk(cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert!(loaded.file_map.is_empty());
            assert_eq!(loaded.selected_file, 0);
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        // A source switch rebuilds the mapping with the active query, and
        // clearing the query shows the new source's files.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.source, DiffSource::Commit);
            assert!(loaded.file_map.is_empty());
            assert_eq!(loaded.file_list.item_count(), 0);
        });
        set_file_filter(cx, view.clone(), "");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.file_map.as_slice(), &[0, 1]);
            assert_eq!(loaded.file_list.item_count(), 2);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn file_filter_clears_on_disconnect(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-filter-reset-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        set_file_filter(cx, view.clone(), "b");
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.loaded.as_ref().unwrap().file_map.as_slice(), &[1]);
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.disconnect(window, cx)));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.phase, Phase::Link);
            assert!(view.loaded.is_none());
            assert!(view.file_query.is_empty());
            assert!(view.file_filter.read(cx).value().is_empty());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn deletion_range_survives_layout_switch_and_copies(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(selection_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-selection-layout-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        draw_window(cx);
        let old = |line| Position {
            file: 0,
            hunk: 0,
            line,
            side: AnchorSide::Old,
        };
        let new = |line| Position {
            file: 0,
            hunk: 0,
            line,
            side: AnchorSide::New,
        };
        let expected = format!("café\t \n{}", selection_long_line());
        click_selector(cx, "diff-row-3-old", gpui::Modifiers::none());
        click_selector(
            cx,
            "diff-row-4-old",
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.selection_text().as_deref(), Some(expected.as_str()));
            let selection = view.selection.expect("selection");
            assert_eq!(selection.anchor(), old(1));
            assert_eq!(selection.focus(), old(2));
            assert!(selection.contains(old(1)));
            assert!(selection.contains(old(2)));
            assert!(!selection.contains(new(3)));
        });

        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.selection_text().as_deref(), Some(expected.as_str()));
            let selection = view.selection.expect("selection");
            assert_eq!(selection.anchor(), old(1));
            assert_eq!(selection.focus(), old(2));
        });
        click_selector(cx, "copy-selection", gpui::Modifiers::none());
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(expected.as_str()));
        });

        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        draw_window(cx);
        click_selector(cx, "diff-row-5-old", gpui::Modifiers::none());
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.selection_text().as_deref(), Some("end"));
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            let selection = view.selection.expect("selection");
            assert_eq!(selection.anchor(), old(4));
            assert!(selection.contains(old(4)));
            assert!(!selection.contains(new(4)));
            assert_eq!(view.selection_text().as_deref(), Some("end"));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    /// Unified → split → unified must keep the anchored line and its pixel
    /// offset, including on the deleted side of an uneven replacement, across
    /// a hunk gap, and while a selection is active.
    #[gpui::test]
    fn layout_round_trip_keeps_top_line_and_selection_across_gap(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(anchor_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-scroll-gap-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);

        let scroll = |ix: usize, offset: f32, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |view, _| {
                    if let Some(loaded) = view.loaded.as_mut() {
                        loaded.list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(offset),
                        });
                    }
                });
            });
            draw_window(cx);
        };
        let toggle = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
            cx.run_until_parked();
            draw_window(cx);
        };
        let read_top = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let view = view.read(cx);
                let loaded = view.loaded.as_ref().unwrap();
                (
                    loaded.list.logical_scroll_top(),
                    loaded.rows[loaded.list.logical_scroll_top().item_ix],
                )
            })
        };
        let expected = "old one\nold two";
        let old = |line| Position {
            file: 0,
            hunk: 0,
            line,
            side: AnchorSide::Old,
        };

        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_at(old(1), false, cx);
                view.select_at(old(2), true, cx);
                assert_eq!(view.selection_text().as_deref(), Some(expected));
            })
        });

        // Anchor the first deleted line of the uneven replacement.
        scroll(3, 6., cx);
        toggle(cx);
        let (top, row) = read_top(cx);
        assert_eq!(top.item_ix, 3);
        assert_eq!(top.offset_in_item, px(6.));
        // The pair old 2 / new 2 keeps the anchor in the split view.
        assert_eq!(
            row,
            Row::Line {
                file: 0,
                hunk: 0,
                left: Some(1),
                right: Some(3),
            }
        );
        toggle(cx);
        let (top, row) = read_top(cx);
        // The same deleted line keeps the anchor, not the paired addition.
        assert_eq!(top.item_ix, 3);
        assert_eq!(top.offset_in_item, px(6.));
        assert_eq!(
            row,
            Row::Line {
                file: 0,
                hunk: 0,
                left: Some(1),
                right: None,
            }
        );
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).selection_text().as_deref(), Some(expected));
        });

        // The added line of the same pair returns to itself as well.
        scroll(5, 4., cx);
        toggle(cx);
        let (top, _) = read_top(cx);
        assert_eq!(top.item_ix, 3);
        assert_eq!(top.offset_in_item, px(4.));
        toggle(cx);
        let (top, row) = read_top(cx);
        assert_eq!(top.item_ix, 5);
        assert_eq!(top.offset_in_item, px(4.));
        assert_eq!(
            row,
            Row::Line {
                file: 0,
                hunk: 0,
                left: None,
                right: Some(3),
            }
        );

        // Meta rows and the pure deletion run after the hunk gap are
        // unambiguous and keep their offsets.
        for ix in [6, 9, 10] {
            scroll(ix, 7., cx);
            toggle(cx);
            toggle(cx);
            let (top, _) = read_top(cx);
            assert_eq!(top.item_ix, ix);
            assert_eq!(top.offset_in_item, px(7.));
        }

        // A nonzero file index across the gap: the second file's rows keep
        // the anchor too. The 16-row list can scroll to the last file, but
        // only with no offset left in the item.
        scroll(14, 0., cx);
        toggle(cx);
        toggle(cx);
        let (top, row) = read_top(cx);
        assert_eq!(top.item_ix, 14);
        assert_eq!(top.offset_in_item, px(0.));
        assert_eq!(row.file(), 1);

        // The deleted range after the gap also copies identically.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_at(
                    Position {
                        file: 0,
                        hunk: 1,
                        line: 0,
                        side: AnchorSide::Old,
                    },
                    false,
                    cx,
                );
                view.select_at(
                    Position {
                        file: 0,
                        hunk: 1,
                        line: 1,
                        side: AnchorSide::Old,
                    },
                    true,
                    cx,
                );
                assert_eq!(view.selection_text().as_deref(), Some("gone a\ngone b"));
            })
        });
        toggle(cx);
        toggle(cx);
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).selection_text().as_deref(),
                Some("gone a\ngone b")
            );
        });
        let _ = std::fs::remove_file(&state_path);
    }

    /// Single-file review of a later file keeps its anchors through layout
    /// switches, and switching the reviewed file keeps the original indexes.
    #[gpui::test]
    fn dbg_scroll_after_goto(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-dbg-scroll-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.goto_file(1, cx));
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            eprintln!(
                "DBG after goto_file(1): top={:?} sel={}",
                loaded.list.logical_scroll_top(),
                loaded.selected_file
            );
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.set_single_file(true, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            eprintln!(
                "DBG after single: top={:?} sel={} rows0={:?}",
                loaded.list.logical_scroll_top(),
                loaded.selected_file,
                loaded.rows.first()
            );
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn single_file_layout_round_trip_keeps_anchor_on_a_later_file(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(anchor_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-scroll-single-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);

        let scroll = |ix: usize, offset: f32, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |view, _| {
                    if let Some(loaded) = view.loaded.as_mut() {
                        loaded.list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(offset),
                        });
                    }
                });
            });
            draw_window(cx);
        };
        let toggle = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
            cx.run_until_parked();
            draw_window(cx);
        };

        // Jump to the second file, then review only that file.
        cx.update(|_, cx| view.update(cx, |view, cx| view.goto_file(1, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_single_file(true, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert!(view.single_file);
            assert_eq!(loaded.selected_file, 1);
            assert_eq!(loaded.rows[0], Row::File { file: 1 });
            assert!(loaded.rows.iter().all(|row| row.file() == 1));
        });

        // The later file's view survives unified → split → unified. The
        // four-row pane here barely scrolls, so anchor from the top.
        toggle(cx);
        toggle(cx);
        assert_top(cx, &view, 0, 0.);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 1);
            assert_eq!(loaded.rows[0], Row::File { file: 1 });
            assert!(loaded.rows.iter().all(|row| row.file() == 1));
        });

        // Back to the first file with its uneven replacement, meta line and
        // hunk gap: the same side rules hold in single-file mode.
        cx.update(|_, cx| view.update(cx, |view, cx| view.goto_file(0, cx)));
        cx.run_until_parked();
        let expected = "old one\nold two";
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_at(
                    Position {
                        file: 0,
                        hunk: 0,
                        line: 1,
                        side: AnchorSide::Old,
                    },
                    false,
                    cx,
                );
                view.select_at(
                    Position {
                        file: 0,
                        hunk: 0,
                        line: 2,
                        side: AnchorSide::Old,
                    },
                    true,
                    cx,
                );
                assert_eq!(view.selection_text().as_deref(), Some(expected));
            })
        });
        scroll(3, 6., cx);
        toggle(cx);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            let top = loaded.list.logical_scroll_top();
            assert_eq!(top.item_ix, 3);
            assert_eq!(top.offset_in_item, px(6.));
            assert!(loaded.rows.iter().all(|row| row.file() == 0));
        });
        toggle(cx);
        assert_top(cx, &view, 3, 6.);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).selection_text().as_deref(), Some(expected));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn unicode_selection_copies_exact_utf8_from_keyboard(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(selection_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-selection-unicode-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        click_selector(cx, "diff-row-3", gpui::Modifiers::none());
        click_selector(
            cx,
            "diff-row-4",
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        let expected = format!("café\t \n{}", selection_long_line());
        cx.simulate_keystrokes(platform_copy_keystroke());
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(expected.as_str()));
            assert!(expected.contains("e\u{301}"));
            assert_eq!(
                expected.len(),
                "café\t ".len() + 1 + selection_long_line().len()
            );
            assert!(view.read(cx).selection.is_some());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn selection_clears_on_source_switch_file_change_and_disconnect(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-selection-clear-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        click_selector(cx, "diff-row-2", gpui::Modifiers::none());
        cx.update(|_, cx| assert!(view.read(cx).selection.is_some()));
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.loaded.as_ref().unwrap().diff.source,
                DiffSource::Commit
            );
            assert!(view.selection.is_none());
            assert!(view.selection_text().is_none());
        });

        click_selector(cx, "diff-row-2", gpui::Modifiers::none());
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(view.selection.is_some());
                view.goto_file(1, cx);
                assert!(view.selection.is_none());
            });
        });
        draw_window(cx);
        click_selector(cx, "diff-row-8", gpui::Modifiers::none());
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.selection.expect("selection").anchor().file, 1);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.disconnect(window, cx);
                assert!(view.selection.is_none());
                assert!(!view.copy_selection(cx));
            });
        });
        draw_window(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.phase, Phase::Link);
            assert!(view.selection.is_none());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn input_field_copy_is_not_intercepted_by_diff_selection(cx: &mut gpui::TestAppContext) {
        use gpui_kit::component::input::SelectAll;

        cx.update(gpui_kit::init);
        let url = service_with_gate(selection_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-selection-input-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        click_selector(cx, "diff-row-3", gpui::Modifiers::none());
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).selection_text().as_deref(), Some("café\t "));
        });
        let input = cx.update(|_, cx| view.read(cx).target_input.clone());
        // Worktree comparisons only show the base. Branch also shows the target.
        click_selector(cx, "compare-picker", gpui::Modifiers::none());
        click_selector(cx, "compare-Branch", gpui::Modifiers::none());
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("hello from input", window, cx);
            });
            input.focus_handle(cx).focus(window, cx);
        });
        draw_window(cx);
        draw_window(cx);
        cx.dispatch_action(SelectAll);
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        });
        let keystroke = platform_copy_keystroke();
        cx.simulate_keystrokes(keystroke);
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some("hello from input"), "{keystroke}");
            assert!(view.read(cx).selection.is_some());
        });
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).selection_text().as_deref(), Some("café\t "));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn search_diff_lines_and_restore_hidden_answers(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let path =
            std::env::temp_dir().join(format!("diff-search-clear-{}.json", std::process::id()));
        connect_review_with(cx, view.clone(), &stage_c_service(), &path);
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(v.visible_answers().len(), 2);
                v.step_answer(false, cx);
                v.set_answers_hidden(true, cx);
                assert!(v.answer_id.is_none());
                assert!(v.visible_answers().is_empty());
                assert_eq!(v.notes.len(), 3);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.store = state::try_load_from(&path).unwrap();
                assert!(v.visible_answers().is_empty());
                let loaded = v.loaded.as_ref().unwrap();
                let layout = notes_ui::place_visible_notes(
                    &v.notes,
                    &loaded.diff,
                    &loaded.rows,
                    loaded.hidden(&v.store),
                );
                assert!(layout.detached.is_empty());
                assert_eq!(layout.by_row.len(), 1);
                v.set_answers_hidden(false, cx);
                assert_eq!(v.visible_answers().len(), 2);
            })
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-shift-f"
        } else {
            "ctrl-shift-f"
        });
        draw_window(cx);
        cx.update(|window, cx| {
            let v = view.read(cx);
            assert!(v.search.open);
            assert!(v.search_input.read(cx).focus_handle(cx).is_focused(window));
        });
        cx.simulate_input("STARTPOLL");
        draw_window(cx);
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).search_input.read(cx).value().as_ref(),
                "STARTPOLL"
            )
        });
        for side in [AnchorSide::Old, AnchorSide::New, AnchorSide::Old] {
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            cx.update(|_, cx| assert_eq!(view.read(cx).selection.unwrap().focus().side, side));
        }
        cx.simulate_input("unmatched");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).selection.is_none()));
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.set_single_file(true, cx);
                v.search_input
                    .update(cx, |input, cx| input.set_value("find_match", window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = view.read(cx);
            assert_eq!(v.selection.unwrap().focus().file, 1);
            assert_eq!(v.loaded.as_ref().unwrap().selected_file, 1);
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(!v.search.open);
                let pos = v.selection.unwrap().focus();
                v.on_comment_click(pos, false, window, cx);
                assert!(v.composer.is_some());
                v.open_search(&keys::SearchDiff, window, cx);
                v.search_input
                    .update(cx, |input, cx| input.set_value("}", window, cx));
                v.step_search(false, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                for previous in [false, true] {
                    assert_eq!(v.selection.unwrap().focus().file, 1);
                    assert_eq!(v.selection.unwrap().focus().line, 3);
                    v.step_search(previous, cx);
                }
                assert!(v.composer.is_some());
            })
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn search_keystroke_focuses_filter_and_escape_returns(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-search-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        draw_window(cx);
        // A loaded diff starts keyboard-only review with no pointer.
        cx.update(|window, cx| assert!(view.read(cx).diff_focus.is_focused(window)));

        cx.simulate_keystrokes(keys::SEARCH_KEYSTROKE);
        cx.update(|window, cx| {
            let filter = view.read(cx).file_filter.clone();
            assert!(filter.read(cx).focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("b.");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).file_query, "b."));

        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            assert!(view.read(cx).diff_focus.is_focused(window));
            assert_eq!(view.read(cx).file_query, "b.");
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn command_palette_setup_works_without_review(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        draw_window(cx);
        cx.simulate_keystrokes(keys::PALETTE_KEYSTROKE);
        draw_window(cx);
        cx.update(|_, cx| assert!(view.read(cx).palette_open));
        cx.simulate_input("SSH");
        draw_window(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|window, cx| {
            let review = view.read(cx);
            assert!(!review.palette_open);
            assert!(review.setup_open, "SSH search runs server setup");
            assert_eq!(review.phase, Phase::Link);
            assert!(
                review.setup.read(cx).target_is_focused(window, cx),
                "setup command focuses the install target on the link screen"
            );
        });
    }

    #[gpui::test]
    fn command_palette_escape_dismisses_with_a_query(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        draw_window(cx);
        cx.simulate_keystrokes(keys::PALETTE_KEYSTROKE);
        draw_window(cx);
        cx.simulate_input("wrap");
        draw_window(cx);
        cx.update(|_, cx| assert!(view.read(cx).palette_open));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(!view.read(cx).palette_open));
    }

    #[gpui::test]
    fn welcome_screen_exposes_persistent_labels_and_hint(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let _view = view.unwrap();
        cx.simulate_accessibility_activation();
        draw_window(cx);
        cx.update(|window, _| {
            let tree = window.debug_a11y_tree_json().expect("accessible window");
            assert!(tree.contains("Review link"));
            assert!(tree.contains("SSH target (alias or user@host)"));
            assert!(tree.contains("diff-tool"));
        });
    }

    #[gpui::test]
    fn rail_toggle_exposes_accessibility_labels(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-rail-a11y-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view, &url, &state_path);
        cx.simulate_accessibility_activation();
        draw_window(cx);
        cx.update(|window, _| {
            let tree = window.debug_a11y_tree_json().expect("accessible window");
            assert!(tree.contains("Collapse file list"));
        });
        click_selector(cx, "rail-collapse", gpui::Modifiers::none());
        draw_window(cx);
        cx.update(|window, _| {
            let tree = window.debug_a11y_tree_json().expect("accessible window");
            assert!(tree.contains("Expand file list"));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn command_palette_searches_and_runs_commands_from_the_keyboard(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-palette-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        click_selector(cx, "view-picker", gpui::Modifiers::none());
        draw_window(cx);
        assert!(cx.debug_bounds("view-context").is_some());
        assert!(cx.debug_bounds("server-setup").is_none());
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        cx.simulate_keystrokes(keys::PALETTE_KEYSTROKE);
        draw_window(cx);
        cx.simulate_input("file");
        draw_window(cx);
        cx.simulate_keystrokes("down");
        draw_window(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert!(!review.palette_open);
            assert_eq!(review.loaded.as_ref().unwrap().selected_file, 1);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn symbol_focus_is_scoped_to_live_lines_and_escape(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = format!(
            "{}?source=worktree",
            service_with_gate(selection_diff, None)
        );
        let state_path =
            std::env::temp_dir().join(format!("diff-symbol-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.update(|_, cx| {
            view.update(cx, |review, cx| {
                review.docs = hover::Docs::fixture();
                cx.notify();
            })
        });
        draw_window(cx);
        let hit = cx.debug_bounds("symbol-hit-0-0-0").unwrap();
        let pointer = gpui::point(hit.left() + px(3.), hit.center().y);
        cx.simulate_mouse_move(pointer, None, Default::default());
        cx.update(|_, cx| view.update(cx, |review, _| assert!(review.docs.clear())));
        cx.simulate_mouse_move(pointer, None, Default::default());
        cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Default::default());
        cx.update(|_, cx| view.update(cx, |review, _| assert!(!review.docs.clear())));
        cx.simulate_keystrokes("f1");
        draw_window(cx);
        assert!(cx.debug_bounds("symbol-docs").is_some());
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        assert!(cx.debug_bounds("symbol-docs").is_none());
        cx.simulate_keystrokes("down f1");
        draw_window(cx);
        assert!(cx.debug_bounds("symbol-docs").is_none(), "deleted line");
        cx.simulate_keystrokes("down down shift-f1");
        draw_window(cx);
        assert!(cx.debug_bounds("symbol-docs").is_some());
        let _ = std::fs::remove_file(state_path);
    }

    #[gpui::test]
    fn keyboard_selects_lines_and_extends_same_side(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(selection_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-keys-selection-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        draw_window(cx);

        // Rows: file, hunk, context, delete (old 2), delete (old 3), add,
        // context, meta. The first down starts the cursor at the top line,
        // the second moves onto the first delete.
        cx.simulate_keystrokes("down");
        cx.update(|_, cx| {
            assert!(view.read(cx).selection.is_none());
            assert_eq!(
                view.read(cx).keyboard_cursor,
                Some(Position {
                    file: 0,
                    hunk: 0,
                    line: 1,
                    side: AnchorSide::Old,
                })
            );
        });

        // Shift+down selects the cursor line and the next old line.
        cx.simulate_keystrokes("shift-down");
        let expected = format!("café\t \n{}", selection_long_line());
        cx.simulate_keystrokes(platform_copy_keystroke());
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(expected.as_str()));
        });

        // Extending again skips the addition and keeps the old side.
        cx.simulate_keystrokes("shift-down");
        let with_end = format!("{expected}\nend");
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).selection_text().as_deref(),
                Some(with_end.as_str())
            );
            let selection = view.read(cx).selection.expect("selection");
            assert_eq!(selection.anchor().side, AnchorSide::Old);
            assert_eq!(selection.focus().side, AnchorSide::Old);
        });

        // Shift+up shrinks the range back to the first two old lines.
        cx.simulate_keystrokes("shift-up");
        cx.simulate_keystrokes(platform_copy_keystroke());
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some(expected.as_str()));
        });

        // Shift+up once more collapses to the cursor line.
        cx.simulate_keystrokes("shift-up");
        cx.simulate_keystrokes(platform_copy_keystroke());
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some("café\t "));
        });

        // A plain move clears the selection but keeps the cursor going.
        cx.simulate_keystrokes("down");
        cx.update(|_, cx| {
            assert!(view.read(cx).selection.is_none());
            assert_eq!(
                view.read(cx).keyboard_cursor,
                Some(Position {
                    file: 0,
                    hunk: 0,
                    line: 2,
                    side: AnchorSide::Old,
                })
            );
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn keyboard_keys_jump_files_and_hunks(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-keys-nav-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        shrink_for_scroll(cx);

        cx.simulate_keystrokes("alt-down");
        draw_window(cx);
        cx.update(|_, cx| {
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.list.logical_scroll_top().item_ix, 1);
            assert_eq!(loaded.selected_file, 0);
            assert_eq!(
                view.read(cx).keyboard_cursor,
                Some(Position {
                    file: 0,
                    hunk: 0,
                    line: 0,
                    side: AnchorSide::Old,
                })
            );
        });

        cx.simulate_keystrokes("shift-alt-down");
        draw_window(cx);
        cx.update(|_, cx| {
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 1);
            assert!(view.read(cx).selection.is_none());
            assert_eq!(
                view.read(cx).keyboard_cursor,
                Some(Position {
                    file: 1,
                    hunk: 0,
                    line: 0,
                    side: AnchorSide::New,
                })
            );
        });

        cx.simulate_keystrokes("alt-up");
        draw_window(cx);
        cx.update(|_, cx| {
            let loaded = view.read(cx).loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 0);
            assert_eq!(loaded.list.logical_scroll_top().item_ix, 4);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn text_field_keeps_its_editing_and_focus_keys(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(selection_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-keys-input-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        let input = cx.update(|_, cx| view.read(cx).target_input.clone());
        cx.update(|window, cx| {
            input.update(cx, |state, cx| {
                state.set_value("keep me", window, cx);
            });
            input.focus_handle(cx).focus(window, cx);
        });
        draw_window(cx);

        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("shift-down");
        cx.simulate_keystrokes("alt-down");
        cx.simulate_keystrokes("alt-up");
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            assert_eq!(input.read(cx).value(), "keep me");
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert!(view.read(cx).selection.is_none());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    impl Review {
        /// Approximate heap + inline footprint of the currently retained
        /// revision data (`diff`, `highlights`, `rows`, `file_map`, `reviewed`,
        /// `bootstrap`, and `ref_results`).
        fn retained_bytes(&self) -> usize {
            let refs_bytes: usize = self
                .ref_results
                .iter()
                .map(|r| {
                    std::mem::size_of::<RefSuggestion>()
                        + r.name.len()
                        + r.detail.as_deref().map_or(0, str::len)
                })
                .sum();
            let Some(loaded) = &self.loaded else {
                return refs_bytes;
            };
            let diff = &loaded.diff;
            let mut diff_bytes = std::mem::size_of::<DiffResponse>()
                + diff.id.len()
                + diff.revision.len()
                + diff.label.len()
                + diff.base.len()
                + diff.target.len();
            let mut highlight_bytes = 0usize;
            for (file_ix, file) in diff.files.iter().enumerate() {
                diff_bytes += std::mem::size_of::<diff_tool_native::wire::DiffFile>()
                    + file.id.len()
                    + file.submodule_path.as_deref().map_or(0, str::len)
                    + file.old_path.len()
                    + file.new_path.len();
                for (hunk_ix, hunk) in file.hunks.iter().enumerate() {
                    diff_bytes +=
                        std::mem::size_of::<diff_tool_native::wire::DiffHunk>() + hunk.header.len();
                    for (line_ix, line) in hunk.lines.iter().enumerate() {
                        diff_bytes += std::mem::size_of::<diff_tool_native::wire::DiffLine>()
                            + line.text.len();
                        for side in [highlight::Side::Old, highlight::Side::New] {
                            highlight_bytes += std::mem::size_of::<Option<Vec<highlight::Span>>>();
                            if let Some(spans) =
                                loaded.highlights.get(file_ix, hunk_ix, side, line_ix)
                            {
                                highlight_bytes += std::mem::size_of_val(spans);
                            }
                        }
                    }
                }
            }
            let bootstrap_bytes = std::mem::size_of::<BootstrapResponse>()
                + loaded.bootstrap.repo.name.len()
                + loaded.bootstrap.repo.path.len()
                + loaded.bootstrap.repo.branch.len()
                + loaded.bootstrap.repo.head.as_deref().map_or(0, str::len)
                + loaded
                    .bootstrap
                    .turns
                    .iter()
                    .map(|t| {
                        std::mem::size_of::<Turn>()
                            + t.id.len()
                            + t.session_id.len()
                            + t.started_at.len()
                            + t.ready_at.as_deref().map_or(0, str::len)
                            + t.before_tree.len()
                            + t.after_tree.as_deref().map_or(0, str::len)
                            + t.label.as_deref().map_or(0, str::len)
                    })
                    .sum::<usize>()
                + loaded
                    .bootstrap
                    .sessions
                    .iter()
                    .map(|s| {
                        std::mem::size_of::<diff_tool_native::wire::Session>()
                            + s.id.len()
                            + s.name.as_deref().map_or(0, str::len)
                            + s.status.as_deref().map_or(0, str::len)
                            + s.cwd.as_deref().map_or(0, str::len)
                    })
                    .sum::<usize>();
            let rows_bytes = loaded.rows.len() * std::mem::size_of::<Row>();
            let file_map_bytes = loaded.file_map.len() * std::mem::size_of::<usize>();
            let reviewed_bytes: usize = loaded
                .reviewed
                .iter()
                .map(|id| std::mem::size_of::<String>() + id.len())
                .sum();
            refs_bytes
                + diff_bytes
                + highlight_bytes
                + bootstrap_bytes
                + rows_bytes
                + file_map_bytes
                + reviewed_bytes
        }
    }

    #[gpui::test]
    fn switching_and_disconnect_drop_prior_revision_data(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = fake_service();
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-drop-revision-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);

        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.search_refs(window, cx));
        });
        cx.run_until_parked();
        click_selector(cx, "diff-row-2", gpui::Modifiers::none());

        let (weak_diff_1, weak_rows_1, weak_hl_1, bytes_1) = cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.ref_results.len(), 1);
            assert!(view.selection.is_some());
            let loaded = view.loaded.as_ref().unwrap();
            let bytes = view.retained_bytes();
            assert!(bytes > 0);
            (
                Arc::downgrade(&loaded.diff),
                Rc::downgrade(&loaded.rows),
                Rc::downgrade(&loaded.highlights),
                bytes,
            )
        });

        // Switching diff drops the previous revision's Arc/Rc allocations and selection.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);

        let (weak_diff_2, weak_rows_2, weak_hl_2, bytes_2) = cx.update(|_, cx| {
            assert_eq!(weak_diff_1.strong_count(), 0);
            assert_eq!(weak_rows_1.strong_count(), 0);
            assert_eq!(weak_hl_1.strong_count(), 0);
            let view = view.read(cx);
            assert!(view.selection.is_none());
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.source, DiffSource::Commit);
            let bytes = view.retained_bytes();
            assert_eq!(bytes, bytes_1);
            (
                Arc::downgrade(&loaded.diff),
                Rc::downgrade(&loaded.rows),
                Rc::downgrade(&loaded.highlights),
                bytes,
            )
        });
        eprintln!(
            "MEASURED retained_bytes: rev1={bytes_1} B, rev2={bytes_2} B, after_disconnect=0 B"
        );

        // Disconnecting drops the active revision, ref results, selection, and timeline.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.disconnect(window, cx));
        });
        draw_window(cx);
        cx.update(|_, cx| {
            assert_eq!(weak_diff_2.strong_count(), 0);
            assert_eq!(weak_rows_2.strong_count(), 0);
            assert_eq!(weak_hl_2.strong_count(), 0);
            let view = view.read(cx);
            assert!(view.loaded.is_none());
            assert!(view.connection.is_none());
            assert!(view.selection.is_none());
            assert!(view.ref_results.is_empty());
            assert!(view.worktrees.is_none());
            assert_eq!(view.retained_bytes(), 0);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn layout_and_mode_switches_mid_build_discard_stale_rows(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let url = service_with_gate(multi_diff, None);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-layout-gen-test-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);

        // Trigger multiple rapid layout/mode/file changes without pumping in between.
        let expected_rows = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let start_gen = view.layout_generation;
                view.toggle_layout(cx); // split=true (gen + 1)
                view.set_single_file(true, cx); // single_file=true (gen + 2)
                view.goto_file(1, cx); // file=1 (gen + 3)
                view.toggle_layout(cx); // split=false (gen + 4)
                assert_eq!(view.layout_generation, start_gen + 4);
                assert!(view.layout_task.is_some());
                rows::index_view(&view.loaded.as_ref().unwrap().diff, false, Some(1))
            })
        });

        cx.run_until_parked();
        draw_window(cx);

        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view.layout_task.is_none());
            assert!(!view.split);
            assert!(view.single_file);
            let loaded = view.loaded.as_ref().unwrap();
            assert_eq!(loaded.selected_file, 1);
            assert!(!loaded.rows_split);
            assert_eq!(loaded.rows.as_slice(), expected_rows.as_slice());
        });

        // A layout build cancelled by disconnect must never resurrect loaded state.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.toggle_layout(cx);
                assert!(view.layout_task.is_some());
                view.disconnect(window, cx);
                assert!(view.layout_task.is_none());
            });
        });
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.phase, Phase::Link);
            assert!(view.loaded.is_none());
            assert_eq!(view.retained_bytes(), 0);
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[derive(Default)]
    struct MockNotesState {
        notes: Vec<Note>,
        sends: Vec<serde_json::Value>,
        send_paths: Vec<String>,
        preview_requests: Vec<serde_json::Value>,
        stale_once: bool,
        deny_send: bool,
        created_requests: Vec<serde_json::Value>,
        fail_next_post: Option<(u16, String)>,
        drop_next_post: bool,
        reconcile_post_on_drop: bool,
        next_id: usize,
        fail_next_notes_get: Option<(u16, String)>,
        preview_destination: Option<String>,
        omit_batch_note: bool,
        complete_single_send: bool,
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_length = 0usize;
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let end = pos + 4;
                header_end = Some(end);
                let headers = String::from_utf8_lossy(&buf[..end]);
                for line in headers.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && buf.len() >= end + content_length
            {
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let body = buf[end..end + content_length].to_vec();
                return (head, body);
            }
        }
        (String::from_utf8_lossy(&buf).to_string(), Vec::new())
    }

    fn notes_service(
        sessions: Vec<diff_tool_native::wire::Session>,
        initial_notes: Vec<Note>,
    ) -> (String, Arc<Mutex<MockNotesState>>) {
        let state = Arc::new(Mutex::new(MockNotesState {
            notes: initial_notes,
            ..Default::default()
        }));
        let shared = Arc::clone(&state);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..80 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let (head, body_bytes) = read_http_request(&mut stream);
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let target = parts.next().unwrap_or("/");
                let path = target.split('?').next().unwrap_or(target);

                let (status, reason, response_body) = if path == "/api/bootstrap" {
                    let bootstrap = BootstrapResponse {
                        repo: diff_tool_native::wire::RepoInfo {
                            name: "repo".into(),
                            path: "/tmp/repo".into(),
                            branch: "main".into(),
                            head: None,
                        },
                        turns: Vec::new(),
                        sessions: sessions.clone(),
                        herdr_available: false,
                    };
                    (200, "OK", serde_json::to_string(&bootstrap).unwrap())
                } else if path == "/api/diff" {
                    let source = if target.contains("source=commit") {
                        "commit"
                    } else if target.contains("source=branch") {
                        "branch"
                    } else {
                        "worktree"
                    };
                    (200, "OK", selection_diff(source))
                } else if path == "/api/worktrees" {
                    (200, "OK", worktree_list_body())
                } else if path == "/api/notes" && method == "GET" {
                    let review_id = target
                        .split("reviewId=")
                        .nth(1)
                        .and_then(|s| s.split('&').next())
                        .unwrap_or("");
                    let mut guard = shared.lock().unwrap();
                    if let Some((code, msg)) = guard.fail_next_notes_get.take() {
                        (code, "Error", format!(r#"{{"error":"{msg}"}}"#))
                    } else {
                        let filtered: Vec<Note> = guard
                            .notes
                            .iter()
                            .filter(|n| n.review_id == review_id)
                            .cloned()
                            .collect();
                        (
                            200,
                            "OK",
                            serde_json::to_string(&diff_tool_native::wire::NotesResponse {
                                notes: filtered,
                            })
                            .unwrap(),
                        )
                    }
                } else if path == "/api/notes/preview" {
                    let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
                    let ids = body["ids"].as_array().unwrap();
                    let mut guard = shared.lock().unwrap();
                    guard.preview_requests.push(body.clone());
                    let notes: Vec<_> = guard
                        .notes
                        .iter()
                        .filter(|n| ids.contains(&serde_json::json!(n.id)))
                        .collect();
                    let versions: std::collections::BTreeMap<_, _> =
                        notes.iter().map(|n| (&n.id, &n.updated_at)).collect();
                    let destination = guard
                        .preview_destination
                        .clone()
                        .unwrap_or_else(|| "pi".into());
                    let session_id = if destination == "herdr" {
                        "herdr:a"
                    } else {
                        "pi:a"
                    };
                    let can_send = matches!(destination.as_str(), "pi" | "herdr");
                    (
                        200,
                        "OK",
                        serde_json::json!({
                            "notes": notes,
                            "versions": versions,
                            "sessionId": session_id,
                            "canSend": can_send,
                            "destination": destination,
                            "payload": format!("  code β\n{}\n", notes[0].body),
                        })
                        .to_string(),
                    )
                } else if path == "/api/notes/send-batch" || path.ends_with("/send") {
                    let mut guard = shared.lock().unwrap();
                    let request_json: serde_json::Value =
                        serde_json::from_slice(&body_bytes).unwrap();
                    guard.sends.push(request_json.clone());
                    guard.send_paths.push(path.to_string());
                    if guard.deny_send {
                        // Misleading prose must not override the HTTP status.
                        (403, "Forbidden", r#"{"error":"Preview is stale"}"#.into())
                    } else {
                        let single_id = path
                            .strip_prefix("/api/notes/")
                            .and_then(|rest| rest.strip_suffix("/send"));
                        let ids: Vec<String> = if let Some(id) = single_id {
                            vec![id.to_string()]
                        } else {
                            request_json["ids"]
                                .as_array()
                                .map(|ids| {
                                    ids.iter()
                                        .filter_map(|id| id.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        let notes: Vec<Note> = guard
                            .notes
                            .iter()
                            .filter(|n| ids.contains(&n.id))
                            .cloned()
                            .collect();
                        let versions: std::collections::BTreeMap<String, String> = notes
                            .iter()
                            .map(|n| (n.id.clone(), n.updated_at.clone()))
                            .collect();
                        let destination = guard
                            .preview_destination
                            .clone()
                            .unwrap_or_else(|| "pi".into());
                        let expected_session = if destination == "herdr" {
                            "herdr:a"
                        } else {
                            "pi:a"
                        };
                        let expected_payload = notes
                            .first()
                            .map(|n| format!("  code β\n{}\n", n.body))
                            .unwrap_or_default();
                        let session_ok = request_json
                            .get("expectedSessionId")
                            .is_none_or(|v| v.as_str() == Some(expected_session));
                        let payload_ok = request_json
                            .get("expectedPayload")
                            .is_none_or(|v| v.as_str() == Some(expected_payload.as_str()));
                        let versions_ok = if single_id.is_some() {
                            request_json.get("expectedVersion").is_none_or(|v| {
                                notes.len() == 1 && v.as_str() == Some(notes[0].updated_at.as_str())
                            })
                        } else {
                            request_json.get("expectedVersions").is_none_or(|v| {
                                v.as_object().is_some_and(|obj| {
                                    obj.len() == versions.len()
                                        && versions.iter().all(|(id, version)| {
                                            obj.get(id).and_then(|v| v.as_str())
                                                == Some(version.as_str())
                                        })
                                })
                            })
                        };
                        if !(session_ok && payload_ok && versions_ok) {
                            (
                                409,
                                "Conflict",
                                r#"{"stale":true,"error":"Preview is stale; refresh preview before sending"}"#.into(),
                            )
                        } else if guard.stale_once {
                            guard.stale_once = false;
                            guard.notes[0].body = "changed".into();
                            guard.notes[0].updated_at = "v2".into();
                            (
                                409,
                                "Conflict",
                                r#"{"stale":true,"error":"Preview is stale; refresh preview before sending"}"#.into(),
                            )
                        } else if let Some(note_id) = single_id {
                            let complete = guard.complete_single_send;
                            if let Some(note) = guard.notes.iter_mut().find(|n| n.id == note_id) {
                                note.status = NoteStatus::Sent;
                                if complete {
                                    let note = note.clone();
                                    let payload = format!("  code β\n{}\n", note.body);
                                    (
                                        200,
                                        "OK",
                                        serde_json::to_string(
                                            &diff_tool_native::wire::SendResponse {
                                                note,
                                                payload,
                                                delivered: true,
                                                error: None,
                                            },
                                        )
                                        .unwrap(),
                                    )
                                } else {
                                    drop(stream);
                                    continue;
                                }
                            } else {
                                (404, "Not Found", r#"{"error":"Note not found"}"#.into())
                            }
                        } else {
                            guard.notes[0].status = NoteStatus::Answered;
                            guard.notes[0].answer = Some("first".into());
                            guard.notes[1].status = NoteStatus::Error;
                            let notes = if guard.omit_batch_note {
                                vec![guard.notes[1].clone()]
                            } else {
                                vec![guard.notes[1].clone(), guard.notes[0].clone()]
                            };
                            (
                                200,
                                "OK",
                                serde_json::json!({"notes":notes,"delivered":false,"error":"partial", "payload":"batch"}).to_string(),
                            )
                        }
                    }
                } else if path == "/api/notes" && method == "POST" {
                    let mut guard = shared.lock().unwrap();
                    if guard.drop_next_post {
                        guard.drop_next_post = false;
                        if guard.reconcile_post_on_drop {
                            guard.reconcile_post_on_drop = false;
                            let req: CreateNoteRequest =
                                serde_json::from_slice(&body_bytes).unwrap();
                            guard.next_id += 1;
                            let note = Note {
                                id: format!("note-{}", guard.next_id),
                                review_id: req.review_id,
                                mode: req.mode,
                                body: req.body,
                                anchor: req.anchor,
                                session_id: req.session_id,
                                status: NoteStatus::Draft,
                                answer: None,
                                reply: None,
                                created_at: "2026-01-01T00:00:00Z".into(),
                                updated_at: "2026-01-01T00:00:00Z".into(),
                            };
                            guard.notes.push(note);
                        }
                        drop(stream);
                        continue;
                    }
                    if let Some((code, msg)) = guard.fail_next_post.take() {
                        (code, "Error", format!(r#"{{"error":"{msg}"}}"#))
                    } else {
                        let raw_json: serde_json::Value =
                            serde_json::from_slice(&body_bytes).unwrap();
                        guard.created_requests.push(raw_json);
                        let req: CreateNoteRequest = serde_json::from_slice(&body_bytes).unwrap();
                        guard.next_id += 1;
                        let note = Note {
                            id: format!("note-{}", guard.next_id),
                            review_id: req.review_id,
                            mode: req.mode,
                            body: req.body,
                            anchor: req.anchor,
                            session_id: req.session_id,
                            status: NoteStatus::Draft,
                            answer: None,
                            reply: None,
                            created_at: "2026-01-01T00:00:00Z".into(),
                            updated_at: "2026-01-01T00:00:00Z".into(),
                        };
                        guard.notes.push(note.clone());
                        (
                            201,
                            "Created",
                            serde_json::to_string(&diff_tool_native::wire::NoteResponse { note })
                                .unwrap(),
                        )
                    }
                } else if let Some(rest) = path.strip_prefix("/api/notes/") {
                    if let Some(id) = rest.strip_suffix("/cancel") {
                        let mut guard = shared.lock().unwrap();
                        let mut updated = Vec::new();
                        if let Some(note) = guard.notes.iter_mut().find(|n| n.id == id) {
                            note.status = NoteStatus::Draft;
                            updated.push(Some(note.clone()));
                        }
                        (
                            200,
                            "OK",
                            serde_json::to_string(&diff_tool_native::wire::CancelResponse {
                                notes: updated,
                            })
                            .unwrap(),
                        )
                    } else if method == "PATCH" {
                        let req: UpdateNoteRequest = serde_json::from_slice(&body_bytes).unwrap();
                        let mut guard = shared.lock().unwrap();
                        if let Some(note) = guard.notes.iter_mut().find(|n| n.id == rest) {
                            if let Some(body) = req.body {
                                note.body = body;
                            }
                            if let Some(mode) = req.mode {
                                note.mode = mode;
                            }
                            note.updated_at = format!("{}:edit", note.updated_at);
                            (
                                200,
                                "OK",
                                serde_json::to_string(&diff_tool_native::wire::NoteResponse {
                                    note: note.clone(),
                                })
                                .unwrap(),
                            )
                        } else {
                            (
                                404,
                                "Not Found",
                                r#"{"error":"Unsent draft not found"}"#.into(),
                            )
                        }
                    } else if method == "DELETE" {
                        let mut guard = shared.lock().unwrap();
                        let before = guard.notes.len();
                        guard.notes.retain(|n| n.id != rest);
                        (
                            200,
                            "OK",
                            serde_json::to_string(&diff_tool_native::wire::DeleteResponse {
                                deleted: guard.notes.len() < before,
                            })
                            .unwrap(),
                        )
                    } else {
                        (404, "Not Found", r#"{"error":"Not found"}"#.into())
                    }
                } else {
                    (200, "OK", r#"{"refs":[]}"#.into())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
            }
        });
        (format!("http://127.0.0.1:{port}/"), state)
    }

    #[gpui::test]
    fn inline_composer_open_toggle_mode_and_escape_clean_vs_dirty(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (url, _) = notes_service(vec![], vec![]);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-composer-escape-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        draw_window(cx);

        // Press `c` with diff focused -> opens inline composer on first line.
        cx.simulate_keystrokes("c");
        draw_window(cx);
        cx.update(|window, cx| {
            let r = view.read(cx);
            let session = r.composer.as_ref().expect("composer opened via c");
            assert_eq!(session.entity.read(cx).note_mode(), NoteMode::Change);
            assert!(session.entity.read(cx).has_focus(window, cx));
        });

        // Dedicated mode-toggle shortcut switches mode without losing focus.
        cx.simulate_keystrokes(composer::TOGGLE_MODE_KEYSTROKE);
        draw_window(cx);
        cx.update(|window, cx| {
            let r = view.read(cx);
            let session = r.composer.as_ref().unwrap();
            assert_eq!(session.entity.read(cx).note_mode(), NoteMode::Ask);
            assert!(session.entity.read(cx).has_focus(window, cx));
        });

        // Reset mode back to Change so composer is clean, then Escape closes immediately.
        cx.simulate_keystrokes(composer::TOGGLE_MODE_KEYSTROKE);
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        cx.update(|window, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert!(r.diff_focus.is_focused(window));
        });

        // Open via `+` button on row 2, type text, Escape prompts instead of losing text.
        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_keystrokes("c");
        cx.simulate_input("Keep this draft");
        draw_window(cx);
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            let session = r.composer.as_ref().expect("composer stayed open");
            assert!(session.entity.read(cx).confirm_discard());
            assert_eq!(session.entity.read(cx).text(cx), "cKeep this draft");
        });

        // Keep editing preserves text; Confirm Discard closes and restores diff focus.
        click_selector(cx, "composer-keep-editing", gpui::Modifiers::none());
        cx.update(|_, cx| {
            let r = view.read(cx);
            let session = r.composer.as_ref().unwrap();
            assert!(!session.entity.read(cx).confirm_discard());
            assert_eq!(session.entity.read(cx).text(cx), "cKeep this draft");
        });
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        click_selector(cx, "composer-discard", gpui::Modifiers::none());
        draw_window(cx);
        cx.update(|window, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert!(r.draft_model.content().is_none());
            assert!(r.diff_focus.is_focused(window));
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn agent_responses_render_markdown_in_inline_cards_review_pane_and_answers(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let answer = "## Summary\n\n- **Bold** item with `inline_code`\n- [Docs](https://example.com)\n\n```rust\nfn demo() {}\n```";
        let note: Note = serde_json::from_value(serde_json::json!({
            "id": "md-ask",
            "reviewId": "d-Worktree",
            "mode": "ask",
            "body": "Explain the change.",
            "anchor": {"path": "a.ts", "newLine": 2},
            "status": "answered",
            "answer": answer,
            "createdAt": "t",
            "updatedAt": "v"
        }))
        .unwrap();
        let (url, _) = notes_service(vec![], vec![note]);
        let path = std::env::temp_dir().join(format!("diff-md-render-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        cx.simulate_resize(size(px(1360.), px(980.)));
        cx.simulate_accessibility_activation();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        cx.update(|window, _| {
            let tree = window.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("Summary"), "{tree}");
            assert!(tree.contains("Bold"), "{tree}");
            assert!(tree.contains("inline_code"), "{tree}");
            assert!(tree.contains("fn demo() {}"), "{tree}");
            assert!(!tree.contains("**Bold**"), "{tree}");
            assert!(!tree.contains("## Summary"), "{tree}");
            assert!(!tree.contains("```rust"), "{tree}");
        });
        assert!(cx.debug_bounds("note-reply-md-ask").is_some());

        click_selector(cx, "review-toggle", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("review-pane").is_some());
        assert!(cx.debug_bounds("reply-md-ask").is_some());

        cx.update(|_, cx| {
            view.update(cx, |v, cx| v.step_answer(false, cx));
        });
        draw_window(cx);
        assert!(cx.debug_bounds("answer-response-md-ask").is_some());
        cx.update(|window, _| {
            let tree = window.debug_a11y_tree_json().unwrap();
            assert!(!tree.contains("**Bold**"), "{tree}");
            assert!(!tree.contains("```rust"), "{tree}");
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn review_pane_resizes_and_tracks_individual_replies(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let path =
            std::env::temp_dir().join(format!("diff-reply-pane-{}.json", std::process::id()));
        cx.simulate_resize(size(px(1360.), px(980.)));
        cx.simulate_accessibility_activation();
        connect_review_with(cx, view.clone(), &stage_c_service(), &path);
        draw_window(cx);
        cx.update(|window, cx| {
            let tree = window.debug_a11y_tree_json().unwrap();
            assert!(tree.contains("export function startPoll(scope"));
            assert!(tree.contains("Does scheduler.schedule"));
            assert!(tree.contains("PollScheduler marks"));
            let v = view.read(cx);
            assert_eq!(v.notes.iter().filter(|n| v.is_unread(n)).count(), 2);
        });
        let click =
            |cx: &mut gpui::VisualTestContext, id| click_selector(cx, id, gpui::Modifiers::none());
        click(cx, "open-review-draft-1");
        cx.update(|_, cx| assert_eq!(view.read(cx).pane.selected.as_deref(), Some("draft-1")));
        let start = cx.debug_bounds("review-divider").unwrap().center();
        let end = gpui::point(px(950.), start.y);
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(start, left, Default::default());
        draw_window(cx);
        cx.simulate_mouse_move(end, left, Default::default());
        cx.simulate_mouse_up(end, left, Default::default());
        draw_window(cx);
        assert_eq!(cx.debug_bounds("review-pane").unwrap().size.width, px(410.));
        click(cx, "read-ask-answered");
        assert!(cx.debug_bounds("read-ask-answered").is_none());
        assert!(cx.debug_bounds("read-earlier-1").is_some());
        click(cx, "read-earlier-1");
        assert!(cx.debug_bounds("earlier-earlier-1").is_some());
        click(cx, "earlier-earlier-1");
        assert!(cx.debug_bounds("hide-earlier-1").is_some());
        click(cx, "hide-ask-answered");
        assert!(cx.debug_bounds("hide-ask-answered").is_none());
        click(cx, "restore-hidden");
        assert!(cx.debug_bounds("hide-ask-answered").is_some());
        click(cx, "hide-ask-answered");
        cx.run_until_parked();
        let saved = state::try_load_from(&path).unwrap();
        assert_eq!(saved.review_width, Some(410));
        assert!(saved.read_replies.contains_key("ask-answered"));
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.store = saved;
                let note = v.notes.iter_mut().find(|n| n.id == "ask-answered").unwrap();
                note.updated_at = "newer".into();
                v.reveal_changed_replies(cx);
                v.sync_list_for_notes();
                cx.notify();
            })
        });
        draw_window(cx);
        assert!(cx.debug_bounds("read-ask-answered").is_some());
        cx.run_until_parked();
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn review_pane_links_drafts_and_previews_only_the_selected_note(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let drafts = ["a", "b", "stale"].map(|id| {
            serde_json::from_value(serde_json::json!({
                "id":id,"reviewId":"d-Worktree","mode":"ask","body":id,
                "anchor":{"path":if id=="stale" {"missing.ts"} else {"a.ts"},"newLine":2},
                "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
            }))
            .unwrap()
        });
        let (url, state) = notes_service(vec![], drafts.into());
        let path =
            std::env::temp_dir().join(format!("diff-review-pane-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "review-toggle");
        click(cx, "review-jump-b");
        cx.update(|_, cx| {
            let v = view.read(cx);
            assert_eq!(v.pane.selected.as_deref(), Some("b"));
            assert!(v.selection.is_some());
        });
        assert!(cx.debug_bounds("review-jump-stale").is_none());
        click(cx, "review-delete-a");
        assert_eq!(state.lock().unwrap().notes.len(), 2);
        click(cx, "undo-delete");
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.notes.len(), 3);
            let restored = guard.notes.iter().find(|n| n.body == "a").unwrap();
            assert_ne!(restored.id, "a");
            assert_eq!(restored.session_id.as_deref(), Some("pi:a"));
            assert_eq!(restored.status, NoteStatus::Draft);
        }
        click(cx, "review-copy-b");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "  code β\nb\n"
            );
            assert!(view.read(cx).delivery.is_none());
        });
        click(cx, "copy-all-drafts");
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).notes_notice.as_deref(),
                Some("Copied 2 drafts to the clipboard.")
            )
        });
        click(cx, "review-preview-b");
        cx.update(|_, cx| {
            let p = view
                .read(cx)
                .delivery
                .as_ref()
                .unwrap()
                .preview
                .as_ref()
                .unwrap();
            assert_eq!(p.notes.len(), 1);
            assert_eq!(p.notes[0].id, "b");
        });
        assert!(state.lock().unwrap().sends.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn narrow_review_pane_returns_to_code_and_preserves_edit_target(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        let path =
            std::env::temp_dir().join(format!("diff-narrow-pane-{}.json", std::process::id()));
        connect_review_with(cx, view.clone(), &stage_c_service(), &path);
        cx.simulate_resize(size(px(640.), px(440.)));
        let click =
            |cx: &mut gpui::VisualTestContext, id| click_selector(cx, id, gpui::Modifiers::none());
        click(cx, "review-toggle");
        assert!(cx.debug_bounds("review-pane").unwrap().right() <= px(640.));
        click(cx, "review-jump-draft-1");
        assert!(cx.debug_bounds("review-pane").is_none());
        click(cx, "review-toggle");
        click(cx, "review-edit-draft-1");
        assert!(cx.debug_bounds("review-pane").is_none());
        cx.update(|_, cx| {
            let v = view.read(cx);
            assert!(v.pane.open);
            assert_eq!(
                v.composer.as_ref().unwrap().editing.as_ref().unwrap().id,
                "draft-1"
            );
        });
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        assert!(cx.debug_bounds("review-pane").is_some());
        cx.simulate_keystrokes("escape");
        draw_window(cx);
        assert!(cx.debug_bounds("review-pane").is_none());
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn delivery_refreshes_then_reconciles_by_id_without_retry(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let drafts = ["a", "b", "excluded"].map(|id| serde_json::from_value(serde_json::json!({
            "id":id,"reviewId":"d-Worktree","mode":"ask","body":id,"anchor":{"path":"a.ts","newLine":2},
            "sessionId":if id == "excluded" {"pi:b"} else {"pi:a"},"status":"draft","createdAt":"t","updatedAt":"v"
        })).unwrap());
        let (url, state) = notes_service(vec![], drafts.into());
        state.lock().unwrap().stale_once = true;
        let path = std::env::temp_dir().join(format!("diff-delivery-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "copy-all-drafts");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "  code β\na\n"
            );
            assert_eq!(
                view.read(cx).notes_notice.as_deref(),
                Some("Copied 3 drafts to the clipboard.")
            );
            assert!(view.read(cx).delivery.is_none());
        });
        click(cx, "batch");
        click(cx, "include-0");
        click(cx, "delivery-copy-selected");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "  code β\nb\n"
            );
            assert!(
                view.read(cx)
                    .notes
                    .iter()
                    .all(|n| n.status == NoteStatus::Draft)
            );
        });
        assert!(state.lock().unwrap().sends.is_empty());
        click(cx, "include-0");
        click(cx, "delivery-preview");
        assert!(cx.debug_bounds("delivery-send").is_none());
        click(cx, "delivery-copy");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "  code β\na\n"
            )
        });
        click(cx, "delivery-close");
        click(cx, "batch");
        click(cx, "include-2");
        click(cx, "delivery-preview");
        click(cx, "delivery-send");
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        click(cx, "delivery-send");
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.sends.len(), 2);
            assert_eq!(guard.sends[1]["ids"], serde_json::json!(["a", "b"]));
            assert_eq!(guard.sends[1]["expectedPayload"], "  code β\nchanged\n");
        }
        cx.update(|_, cx| {
            let notes = &view.read(cx).notes;
            assert_eq!(notes[0].answer.as_deref(), Some("first"));
            assert_eq!(notes[1].status, NoteStatus::Error);
            assert_eq!(notes[2].status, NoteStatus::Draft);
        });
        click(cx, "delivery-close");
        {
            let mut guard = state.lock().unwrap();
            guard.notes[0].status = NoteStatus::Draft;
            guard.notes[0].answer = None;
        }
        cx.update(|_, cx| view.update(cx, |v, cx| v.reload_notes_and_reconcile(cx)));
        cx.run_until_parked();
        click(cx, "batch");
        click(cx, "include-1");
        click(cx, "delivery-preview");
        click(cx, "delivery-send");
        assert_eq!(state.lock().unwrap().sends.len(), 3);
        cx.update(|_, cx| assert_eq!(view.read(cx).notes[0].status, NoteStatus::Sent));
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn delivery_reports_http_denial_and_only_rechecks_status(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        })).unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        state.lock().unwrap().deny_send = true;
        let path =
            std::env::temp_dir().join(format!("diff-delivery-denied-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "batch");
        click(cx, "delivery-preview");
        click(cx, "delivery-send");
        assert!(cx.debug_bounds("delivery-send").is_none());
        cx.update(|_, cx| {
            let review = view.read(cx);
            let tray = review.delivery.as_ref().unwrap();
            assert!(tray.finished);
            assert!(tray.message.starts_with("Send denied (HTTP 403)"));
            assert!(tray.message.contains("a: Draft"));
            assert_eq!(review.notes[0].status, NoteStatus::Draft);
        });
        click(cx, "delivery-recheck");
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn delivery_rechecks_saved_status_without_resending_after_outage(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        })).unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        let path =
            std::env::temp_dir().join(format!("diff-delivery-recheck-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "batch");
        click(cx, "delivery-preview");
        assert!(cx.debug_bounds("delivery-send").is_some());

        // Double outage: the single-note send drops its response (uncertain),
        // and the status read that follows also fails. The tray must stay open
        // for a manual recheck and must not re-send.
        state.lock().unwrap().fail_next_notes_get = Some((500, "status down".into()));
        click(cx, "delivery-send");
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        assert!(cx.debug_bounds("delivery-recheck").is_some());
        assert!(cx.debug_bounds("delivery-send").is_none());
        cx.update(|_, cx| {
            let r = view.read(cx);
            let tray = r.delivery.as_ref().unwrap();
            assert!(tray.finished);
            assert!(tray.message.contains("could not be loaded"));
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
        });

        // Recovery: recheck re-reads saved status without sending again.
        click(cx, "delivery-recheck");
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            let message = &r.delivery.as_ref().unwrap().message;
            assert!(message.contains("Saved status"));
            assert!(message.contains("a: Sent"));
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn delivery_reconciles_missing_batch_result_then_rechecks(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let drafts = ["a", "b"].map(|id| {
            serde_json::from_value(serde_json::json!({
                "id":id,"reviewId":"d-Worktree","mode":"ask","body":id,"anchor":{"path":"a.ts","newLine":2},
                "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
            })).unwrap()
        });
        let (url, state) = notes_service(vec![], drafts.into());
        // The batch response drops the first note, simulating a missing result.
        state.lock().unwrap().omit_batch_note = true;
        let path =
            std::env::temp_dir().join(format!("diff-delivery-missing-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "batch");
        click(cx, "delivery-preview");
        click(cx, "delivery-send");
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
            assert_eq!(r.notes[1].status, NoteStatus::Error);
            let message = &r.delivery.as_ref().unwrap().message;
            assert!(message.contains("a: unknown"));
            assert!(message.contains("b: Error"));
        });

        // Recheck recovers the note missing from the partial batch response.
        click(cx, "delivery-recheck");
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Answered);
            assert_eq!(r.notes[1].status, NoteStatus::Error);
        });
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn delivery_herdr_destination_allows_direct_send(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"herdr:a","status":"draft","createdAt":"t","updatedAt":"v"
        })).unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        state.lock().unwrap().preview_destination = Some("herdr".into());
        let path =
            std::env::temp_dir().join(format!("diff-delivery-herdr-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        let click = |cx: &mut gpui::VisualTestContext, id| {
            click_selector(cx, id, gpui::Modifiers::none());
            cx.run_until_parked();
            draw_window(cx);
        };
        click(cx, "batch");
        click(cx, "delivery-preview");
        assert!(cx.debug_bounds("delivery-send").is_some());
        assert!(cx.debug_bounds("delivery-copy").is_some());
        click(cx, "delivery-send");
        let sends = state.lock().unwrap().sends.clone();
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0]["expectedSessionId"], "herdr:a");
        assert_eq!(sends[0]["expectedVersion"], "v");
        assert_eq!(sends[0]["expectedPayload"], "  code β\na\n");
        cx.update(|_, cx| {
            let review = view.read(cx);
            assert_eq!(review.notes[0].status, NoteStatus::Sent);
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn composer_send_saves_and_sends_one_draft_without_batch(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let sessions = vec![diff_tool_native::wire::Session {
            id: "herdr:a".into(),
            name: Some("Agent A".into()),
            status: Some("idle".into()),
            cwd: None,
        }];
        let (url, state) = notes_service(sessions, vec![]);
        state.lock().unwrap().complete_single_send = true;
        state.lock().unwrap().preview_destination = Some("herdr".into());
        let path = std::env::temp_dir().join(format!(
            "diff-direct-send-composer-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);

        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_input("Send this question directly");
        draw_window(cx);
        assert!(cx.debug_bounds("composer-send").is_some());

        click_selector(cx, "composer-send", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert!(r.delivery.is_none());
            assert_eq!(r.notes.len(), 1);
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            assert_eq!(r.notes_notice.as_deref(), Some("Sent"));
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.created_requests.len(), 1);
        assert_eq!(guard.sends.len(), 1);
        assert_eq!(guard.sends[0]["expectedSessionId"], "herdr:a");
        assert!(guard.sends[0]["expectedVersion"].is_string());
        assert!(
            guard.sends[0]["expectedPayload"]
                .as_str()
                .unwrap()
                .contains("Send this question directly")
        );
        drop(guard);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn note_card_send_sends_one_draft_without_opening_batch(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        }))
        .unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        state.lock().unwrap().complete_single_send = true;
        let path =
            std::env::temp_dir().join(format!("diff-direct-send-card-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);

        assert!(cx.debug_bounds("note-send-a").is_some());
        assert!(cx.debug_bounds("note-preview-a").is_some());
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.delivery.is_none());
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            assert_eq!(r.notes_notice.as_deref(), Some("Sent"));
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.sends.len(), 1);
        assert_eq!(guard.sends[0]["expectedSessionId"], "pi:a");
        assert_eq!(guard.sends[0]["expectedVersion"], "v");
        assert_eq!(guard.sends[0]["expectedPayload"], "  code β\na\n");
        drop(guard);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn direct_send_unknown_status_opens_recheck_without_offering_resend(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        }))
        .unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        let path = std::env::temp_dir().join(format!(
            "diff-direct-send-unknown-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        state.lock().unwrap().fail_next_notes_get = Some((500, "status down".into()));

        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
            assert!(r.notes_notice.is_none());
            let tray = r.delivery.as_ref().expect("status tray opens");
            assert!(tray.finished);
            assert!(tray.message.contains("could not be loaded"));
        });
        assert!(cx.debug_bounds("delivery-recheck").is_some());
        assert!(cx.debug_bounds("delivery-send").is_none());
        assert_eq!(state.lock().unwrap().sends.len(), 1);

        click_selector(cx, "delivery-recheck", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            let tray = r.delivery.as_ref().expect("status tray stays open");
            assert!(tray.message.contains("Saved status"));
        });
        assert_eq!(state.lock().unwrap().sends.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn editing_draft_uses_its_own_session_for_hint_and_save_and_send(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let sessions = vec![
            diff_tool_native::wire::Session {
                id: "herdr:a".into(),
                name: Some("Agent A".into()),
                status: Some("idle".into()),
                cwd: None,
            },
            diff_tool_native::wire::Session {
                id: "herdr:b".into(),
                name: Some("Agent B".into()),
                status: Some("idle".into()),
                cwd: None,
            },
        ];
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"herdr:a","status":"draft","createdAt":"t","updatedAt":"v"
        }))
        .unwrap();
        let (url, state) = notes_service(sessions, vec![draft]);
        state.lock().unwrap().complete_single_send = true;
        state.lock().unwrap().preview_destination = Some("herdr".into());
        let path =
            std::env::temp_dir().join(format!("diff-direct-send-edit-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_session(SelectedSession::Manual, false, cx)
            });
        });
        draw_window(cx);
        click_selector(cx, "note-edit-a", gpui::Modifiers::none());
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            let composer = r.composer.as_ref().unwrap().entity.read(cx);
            assert_eq!(composer.target_hint(), Some("Target: Agent A"));
        });
        assert!(cx.debug_bounds("composer-send").is_some());
        cx.update(|window, cx| {
            let composer = view.read(cx).composer.as_ref().unwrap().entity.clone();
            composer.update(cx, |composer, cx| {
                composer.set_text("Edited question", window, cx);
                composer.set_mode(ComposerMode::Change, window, cx);
            });
        });
        draw_window(cx);

        click_selector(cx, "composer-send", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert!(r.delivery.is_none());
            let note = &r.notes[0];
            assert_eq!(note.status, NoteStatus::Sent);
            assert_eq!(note.body, "Edited question");
            assert_eq!(note.mode, NoteMode::Change);
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.sends.len(), 1);
        assert_eq!(guard.sends[0]["expectedSessionId"], "herdr:a");
        assert!(
            guard.sends[0]["expectedVersion"]
                .as_str()
                .unwrap()
                .ends_with(":edit")
        );
        assert!(
            guard.sends[0]["expectedPayload"]
                .as_str()
                .unwrap()
                .contains("Edited question")
        );
        assert_eq!(
            guard.preview_requests.last().unwrap()["ids"],
            serde_json::json!(["a"])
        );
        drop(guard);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn direct_send_only_sends_the_selected_draft(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let drafts = ["a", "b"].map(|id| {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "reviewId": "d-Worktree",
                "mode": "ask",
                "body": id,
                "anchor": {"path": "a.ts", "newLine": if id == "a" { 2 } else { 3 }},
                "sessionId": "pi:a",
                "status": "draft",
                "createdAt": "t",
                "updatedAt": "v"
            }))
            .unwrap()
        });
        let (url, state) = notes_service(vec![], drafts.to_vec());
        state.lock().unwrap().complete_single_send = true;
        let path = std::env::temp_dir().join(format!(
            "diff-direct-send-selective-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);

        assert!(cx.debug_bounds("note-send-a").is_some());
        assert!(cx.debug_bounds("note-send-b").is_some());
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.delivery.is_none());
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            assert_eq!(r.notes[1].status, NoteStatus::Draft);
            assert_eq!(r.note_action_busy, None);
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.send_paths, vec!["/api/notes/a/send"]);
        assert_eq!(guard.sends.len(), 1);
        assert_eq!(
            guard.preview_requests.last().unwrap()["ids"],
            serde_json::json!(["a"])
        );
        assert_eq!(guard.sends[0]["expectedPayload"], "  code β\na\n");
        drop(guard);
        assert!(cx.debug_bounds("note-send-b").is_some());
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn review_pane_send_uses_single_draft_endpoint(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        }))
        .unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        state.lock().unwrap().complete_single_send = true;
        let path =
            std::env::temp_dir().join(format!("diff-review-pane-send-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);

        click_selector(cx, "review-toggle", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("review-send-a").is_some());
        click_selector(cx, "review-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.delivery.is_none());
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            assert_eq!(r.notes_notice.as_deref(), Some("Sent"));
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.send_paths, vec!["/api/notes/a/send"]);
        assert_eq!(
            guard.preview_requests.last().unwrap()["ids"],
            serde_json::json!(["a"])
        );
        drop(guard);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn direct_send_denial_stale_and_unsendable_paths_are_reported(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let make_draft = || {
            serde_json::from_value(serde_json::json!({
                "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"a.ts","newLine":2},
                "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
            }))
            .unwrap()
        };
        let (url, state) = notes_service(vec![], vec![make_draft()]);
        state.lock().unwrap().deny_send = true;
        let path = std::env::temp_dir().join(format!(
            "diff-direct-send-denied-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
            assert!(r.delivery.is_none());
            let error = r.notes_error.as_deref().expect("denial error");
            assert!(error.starts_with("Send denied (HTTP 403)"));
            assert!(error.ends_with("Not sent"));
            assert!(r.notes_notice.is_none());
        });
        assert_eq!(state.lock().unwrap().sends.len(), 1);

        // Stale send refreshes the draft and sends again on a second click.
        {
            let mut guard = state.lock().unwrap();
            guard.deny_send = false;
            guard.stale_once = true;
            guard.complete_single_send = true;
        }
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].body, "changed");
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
            assert!(r.delivery.is_none());
            assert!(r.notes_notice.as_deref().unwrap().contains("Draft changed"));
        });
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
        });
        assert_eq!(state.lock().unwrap().sends.len(), 3);

        // A preview whose destination cannot send reports no send attempt.
        let (url, state) = notes_service(vec![], vec![make_draft()]);
        state.lock().unwrap().preview_destination = Some("copy".into());
        let path = std::env::temp_dir().join(format!(
            "diff-direct-send-unsendable-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        click_selector(cx, "note-send-a", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.notes_error.as_deref().unwrap().contains("cannot be sent"));
            assert_eq!(r.notes[0].status, NoteStatus::Draft);
            assert!(r.delivery.is_none());
        });
        assert!(state.lock().unwrap().sends.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn ambiguous_send_reconcile_keeps_send_intent(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let sessions = vec![diff_tool_native::wire::Session {
            id: "herdr:a".into(),
            name: Some("Agent A".into()),
            status: Some("idle".into()),
            cwd: None,
        }];
        let (url, state) = notes_service(sessions, vec![]);
        {
            let mut guard = state.lock().unwrap();
            guard.complete_single_send = true;
            guard.preview_destination = Some("herdr".into());
        }
        let path =
            std::env::temp_dir().join(format!("diff-ambiguous-send-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_input("Reconciled send");
        draw_window(cx);
        {
            let mut guard = state.lock().unwrap();
            guard.drop_next_post = true;
            guard.reconcile_post_on_drop = true;
        }
        click_selector(cx, "composer-send", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.composer.as_ref().unwrap().entity.read(cx).ambiguous());
            assert!(r.notes.is_empty());
        });
        click_selector(cx, "composer-reload-notes", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.run_until_parked();
        draw_window(cx);
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert_eq!(r.notes.len(), 1);
            assert_eq!(r.notes[0].status, NoteStatus::Sent);
            assert_eq!(r.notes[0].body, "Reconciled send");
            assert!(r.delivery.is_none());
        });
        let guard = state.lock().unwrap();
        assert_eq!(guard.sends.len(), 1);
        assert_eq!(guard.send_paths, vec!["/api/notes/note-1/send"]);
        drop(guard);
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn detached_draft_edit_has_no_send_action(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let draft = serde_json::from_value(serde_json::json!({
            "id":"a","reviewId":"d-Worktree","mode":"ask","body":"a","anchor":{"path":"missing.ts","newLine":2},
            "sessionId":"pi:a","status":"draft","createdAt":"t","updatedAt":"v"
        }))
        .unwrap();
        let (url, state) = notes_service(vec![], vec![draft]);
        state.lock().unwrap().complete_single_send = true;
        let path =
            std::env::temp_dir().join(format!("diff-detached-edit-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        draw_window(cx);
        assert!(cx.debug_bounds("note-send-a").is_none());
        cx.update(|window, cx| {
            let note = view.read(cx).notes[0].clone();
            view.update(cx, |view, cx| view.open_composer_for_edit(note, window, cx));
        });
        draw_window(cx);
        assert!(cx.debug_bounds("composer-save").is_some());
        assert!(cx.debug_bounds("composer-send").is_none());
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn switching_is_blocked_while_a_note_action_is_busy(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (url, _) = notes_service(vec![], vec![]);
        let path =
            std::env::temp_dir().join(format!("diff-switch-blocked-{}.json", std::process::id()));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &path);
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.note_action_busy = Some(("a".into(), NoteActionKind::Sending));
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
                assert!(!view.switching);
                assert!(
                    !view
                        .loaded
                        .as_ref()
                        .unwrap()
                        .diff
                        .source
                        .eq(&DiffSource::Commit)
                );
                assert!(
                    view.switch_error
                        .as_deref()
                        .unwrap()
                        .contains("Wait for the note operation")
                );
            });
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn creates_edits_deletes_and_handles_sessions_errors_and_switching(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let sessions = vec![
            diff_tool_native::wire::Session {
                id: "herdr:a".into(),
                name: Some("Session A".into()),
                status: Some("idle".into()),
                cwd: None,
            },
            diff_tool_native::wire::Session {
                id: "herdr:b".into(),
                name: Some("Session B".into()),
                status: Some("idle".into()),
                cwd: None,
            },
        ];
        let detached_sent = Note {
            id: "sent-1".into(),
            review_id: "d-Worktree".into(),
            mode: NoteMode::Ask,
            body: "Already sent".into(),
            anchor: diff_tool_native::wire::Anchor {
                path: "src/deleted.ts".into(),
                old_line: Some(4),
                new_line: None,
                end_old_line: None,
                end_new_line: None,
                side: Some(AnchorSide::Old),
                revision: Some("r0".into()),
                original_text: Some("old snippet".into()),
                extra: Default::default(),
            },
            session_id: Some("herdr:a".into()),
            status: NoteStatus::Sent,
            answer: Some("Done".into()),
            reply: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let (url, mock_state) = notes_service(sessions, vec![detached_sent]);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-draft-crud-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.run_until_parked();
        draw_window(cx);

        // Multiple sessions -> Unselected (target_required), detached sent note has no Edit/Delete.
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.selected_session, SelectedSession::Unselected);
            assert!(r.target_required());
            assert_eq!(r.notes.len(), 1);
        });
        assert!(cx.debug_bounds("detached-notes-section").is_some());
        assert!(cx.debug_bounds("note-card-sent-1").is_some());
        assert!(cx.debug_bounds("note-edit-sent-1").is_none());
        assert!(cx.debug_bounds("note-delete-sent-1").is_none());

        // Select a two-line Old range (lines 2..=3) via keyboard, open composer with `c`.
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("shift-down");
        cx.simulate_keystrokes("c");
        cx.simulate_input("Split this helper");
        draw_window(cx);
        assert!(cx.debug_bounds("composer-send").is_none());

        // Trying to save while target_required keeps typed text and shows hint.
        click_selector(cx, "composer-save", gpui::Modifiers::none());
        cx.update(|_, cx| {
            let r = view.read(cx);
            let c = r.composer.as_ref().unwrap().entity.read(cx);
            assert_eq!(c.text(cx), "Split this helper");
            assert!(c.error().is_some());
        });

        // Pick Session A, then simulate a server error -> text stays preserved.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.select_session(SelectedSession::Session("herdr:a".into()), dark, cx);
            });
        });
        mock_state.lock().unwrap().fail_next_post = Some((500, "db busy".into()));
        click_selector(cx, "composer-save", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            let c = r
                .composer
                .as_ref()
                .expect("composer stays open")
                .entity
                .read(cx);
            assert_eq!(c.text(cx), "Split this helper");
            assert_eq!(c.error(), Some("db busy"));
        });

        // Retry save -> succeeds, sends exact anchor + sessionId, renders draft card, restores diff focus.
        click_selector(cx, "composer-save", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|window, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert!(r.diff_focus.is_focused(window));
            assert_eq!(r.notes.len(), 2);
        });
        {
            let guard = mock_state.lock().unwrap();
            assert_eq!(guard.created_requests.len(), 1);
            let req = &guard.created_requests[0];
            assert_eq!(req["reviewId"], "d-Worktree");
            assert_eq!(req["mode"], "change");
            assert_eq!(req["body"], "Split this helper");
            assert_eq!(req["sessionId"], "herdr:a");
            assert_eq!(req["anchor"]["path"], "a.ts");
            assert_eq!(req["anchor"]["oldLine"], 2);
            assert_eq!(req["anchor"]["endOldLine"], 3);
            assert_eq!(req["anchor"]["side"], "old");
            assert_eq!(req["anchor"]["revision"], "r1");
            assert!(
                req["anchor"]["originalText"]
                    .as_str()
                    .unwrap()
                    .starts_with("café\t \n")
            );
        }
        assert!(cx.debug_bounds("note-card-note-1").is_some());
        assert!(cx.debug_bounds("note-edit-note-1").is_some());
        assert!(cx.debug_bounds("note-delete-note-1").is_some());

        // Edit the draft (PATCH /api/notes/note-1).
        click_selector(cx, "note-edit-note-1", gpui::Modifiers::none());
        draw_window(cx);
        cx.update(|window, cx| {
            let c = view.read(cx).composer.as_ref().unwrap().entity.clone();
            c.update(cx, |c, cx| c.set_text("Updated draft", window, cx));
        });
        cx.simulate_keystrokes(composer::TOGGLE_MODE_KEYSTROKE);
        draw_window(cx);
        click_selector(cx, "composer-save", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let note = view
                .read(cx)
                .notes
                .iter()
                .find(|n| n.id == "note-1")
                .unwrap();
            assert_eq!(note.body, "Updated draft");
            assert_eq!(note.mode, NoteMode::Ask);
        });

        // Delete the draft (DELETE /api/notes/note-1).
        click_selector(cx, "note-delete-note-1", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            assert!(!view.read(cx).notes.iter().any(|n| n.id == "note-1"));
        });
        assert!(cx.debug_bounds("note-card-note-1").is_none());

        // Linked worktree attaches `anchor.worktree` and Ambiguous save reconciles via Reload notes.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_worktree(Some("/tmp/linked".into()), dark, cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);
        click_selector(cx, "diff-add-2", gpui::Modifiers::none());
        cx.simulate_input("Worktree note");
        draw_window(cx);
        {
            let mut guard = mock_state.lock().unwrap();
            guard.drop_next_post = true;
            guard.reconcile_post_on_drop = true;
        }
        click_selector(cx, "composer-save", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(matches!(
                r.draft_model.save_state(),
                SaveState::Ambiguous(_)
            ));
            assert!(r.composer.as_ref().unwrap().entity.read(cx).ambiguous());
        });
        click_selector(cx, "composer-reload-notes", gpui::Modifiers::none());
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.composer.is_none());
            assert_eq!(r.draft_model.save_state(), SaveState::Idle);
            let saved = r.notes.iter().find(|n| n.body == "Worktree note").unwrap();
            assert_eq!(
                saved.anchor.extra.get("worktree").and_then(|v| v.as_str()),
                Some("/tmp/linked")
            );
        });

        // Switching diff and disconnecting clears notes and draft state.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.notes.is_empty());
            assert!(r.draft_model.content().is_none());
        });

        cx.update(|window, cx| view.update(cx, |view, cx| view.disconnect(window, cx)));
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert!(r.notes.is_empty());
            assert!(r.draft_model.content().is_none());
            assert!(r.composer.is_none());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    struct PollMockState {
        worktree_diff: DiffResponse,
        commit_diff: DiffResponse,
        notes: Vec<Note>,
        fail_notes: bool,
        notes_get_count: usize,
        notes_gate: Option<std::sync::mpsc::Receiver<()>>,
    }

    fn spawn_poll_mock_service(
        worktree_diff: DiffResponse,
        commit_diff: DiffResponse,
        notes: Vec<Note>,
    ) -> (String, Arc<Mutex<PollMockState>>) {
        let state = Arc::new(Mutex::new(PollMockState {
            worktree_diff,
            commit_diff,
            notes,
            fail_notes: false,
            notes_get_count: 0,
            notes_gate: None,
        }));
        let shared = Arc::clone(&state);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..120 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || {
                    let (head, _) = read_http_request(&mut stream);
                    let first_line = head.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let _method = parts.next().unwrap_or("GET");
                    let target = parts.next().unwrap_or("/");
                    let path = target.split('?').next().unwrap_or(target);

                    let (status, reason, response_body) = if path == "/api/bootstrap" {
                        let bootstrap = BootstrapResponse {
                            repo: diff_tool_native::wire::RepoInfo {
                                name: "diff-tool".into(),
                                path: "/tmp/diff-tool".into(),
                                branch: "main".into(),
                                head: Some("abc1234".into()),
                            },
                            turns: Vec::new(),
                            sessions: vec![diff_tool_native::wire::Session {
                                id: "pi:main".into(),
                                name: Some("Main Agent".into()),
                                status: Some("idle".into()),
                                cwd: None,
                            }],
                            herdr_available: false,
                        };
                        (200, "OK", serde_json::to_string(&bootstrap).unwrap())
                    } else if path == "/api/diff" {
                        let guard = shared.lock().unwrap();
                        let diff = if target.contains("source=commit") {
                            &guard.commit_diff
                        } else {
                            &guard.worktree_diff
                        };
                        (200, "OK", serde_json::to_string(diff).unwrap())
                    } else if path == "/api/notes" {
                        let gate = {
                            let mut guard = shared.lock().unwrap();
                            guard.notes_get_count += 1;
                            guard.notes_gate.take()
                        };
                        if let Some(rx) = gate {
                            let _ = rx.recv();
                        }
                        let review_id = target
                            .split("reviewId=")
                            .nth(1)
                            .and_then(|s| s.split('&').next())
                            .unwrap_or("");
                        let guard = shared.lock().unwrap();
                        if guard.fail_notes {
                            (503, "Service Unavailable", r#"{"error":"offline"}"#.into())
                        } else {
                            let filtered: Vec<Note> = guard
                                .notes
                                .iter()
                                .filter(|n| n.review_id == review_id)
                                .cloned()
                                .collect();
                            (
                                200,
                                "OK",
                                serde_json::to_string(&diff_tool_native::wire::NotesResponse {
                                    notes: filtered,
                                })
                                .unwrap(),
                            )
                        }
                    } else {
                        (200, "OK", r#"{"refs":[]}"#.into())
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                });
            }
        });
        (format!("http://127.0.0.1:{port}/"), state)
    }

    pub(super) fn stage_c_service() -> String {
        use diff_tool_native::wire::{
            Anchor, DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus,
        };
        let line = |kind, text: &str, old_line, new_line| DiffLine {
            kind,
            text: text.into(),
            old_line,
            new_line,
        };
        let ts_lines = vec![
            line(
                DiffLineType::Context,
                "import { PollScheduler } from './poll';",
                Some(1),
                Some(1),
            ),
            line(DiffLineType::Add, "const NOTES_MS = 4_000;", None, Some(2)),
            line(DiffLineType::Add, "const DIFF_MS = 5_000;", None, Some(3)),
            line(
                DiffLineType::Delete,
                "export function startPoll(id: string) {",
                Some(2),
                None,
            ),
            line(
                DiffLineType::Add,
                "export function startPoll(scope: Scope) {",
                None,
                Some(4),
            ),
            line(
                DiffLineType::Context,
                "  return scheduler.schedule(scope);",
                Some(3),
                Some(5),
            ),
            line(
                DiffLineType::Add,
                "  // Keep draft text and scroll offset.",
                None,
                Some(6),
            ),
            line(DiffLineType::Context, "}", Some(4), Some(7)),
        ];
        let rs_lines = vec![
            line(
                DiffLineType::Context,
                "pub fn resolve(anchor: &Anchor) -> Option<Marker> {",
                Some(1),
                Some(1),
            ),
            line(
                DiffLineType::Add,
                "    let side = anchor.side.unwrap_or(New);",
                None,
                Some(2),
            ),
            line(
                DiffLineType::Context,
                "    find_match(anchor, side)",
                Some(2),
                Some(3),
            ),
            line(DiffLineType::Context, "}", Some(3), Some(4)),
        ];
        let diff = DiffResponse {
            previews: Default::default(),
            id: "rev-stage-c".into(),
            revision: "r2".into(),
            source: DiffSource::Worktree,
            label: "Worktree".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![
                DiffFile {
                    id: "f-ts".into(),
                    submodule_path: None,
                    old_path: "src/review/livePoll.ts".into(),
                    new_path: "src/review/livePoll.ts".into(),
                    status: FileStatus::Modified,
                    additions: 4,
                    deletions: 1,
                    hunks: vec![DiffHunk {
                        header: "@@ -1,4 +1,7 @@".into(),
                        old_start: 1,
                        new_start: 1,
                        lines: ts_lines,
                    }],
                },
                DiffFile {
                    id: "f-rs".into(),
                    submodule_path: None,
                    old_path: "native/src/review/markers.rs".into(),
                    new_path: "native/src/review/markers.rs".into(),
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 0,
                    hunks: vec![DiffHunk {
                        header: "@@ -1,3 +1,4 @@".into(),
                        old_start: 1,
                        new_start: 1,
                        lines: rs_lines,
                    }],
                },
            ],
            summary: DiffSummary {
                files: 2,
                additions: 5,
                deletions: 1,
            },
        };
        let notes = vec![
            Note {
                id: "draft-1".into(),
                review_id: "rev-stage-c".into(),
                mode: NoteMode::Change,
                body: "Cap backoff at 30s and expose poll_tick for deterministic tests.".into(),
                anchor: Anchor {
                    path: "src/review/livePoll.ts".into(),
                    old_line: None,
                    new_line: Some(4),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r2".into()),
                    original_text: Some("export function startPoll(scope: Scope) {".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Draft,
                answer: None,
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
            Note {
                id: "ask-answered".into(),
                review_id: "rev-stage-c".into(),
                mode: NoteMode::Ask,
                body: "Does scheduler.schedule drop stale completions after a review switch?".into(),
                anchor: Anchor {
                    path: "src/review/livePoll.ts".into(),
                    old_line: None,
                    new_line: Some(2),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r1".into()),
                    original_text: Some("  return scheduler.schedule(scope);".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Answered,
                answer: Some(
                    "Yes. PollScheduler marks in-flight reads cancelled on scope change and returns Completion::Stale."
                        .into(),
                ),
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
            Note {
                id: "earlier-1".into(),
                review_id: "rev-stage-c".into(),
                mode: NoteMode::Change,
                body: "Remove legacy timer interval wrapper once PollScheduler lands.".into(),
                anchor: Anchor {
                    path: "src/legacy/poller.ts".into(),
                    old_line: Some(14),
                    new_line: None,
                    end_old_line: Some(15),
                    end_new_line: None,
                    side: Some(AnchorSide::Old),
                    revision: Some("r0".into()),
                    original_text: Some("const timer = setInterval(poll, 4000);".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Sent,
                answer: None,
                reply: Some("Removed src/legacy/poller.ts in the latest worktree pass.".into()),
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
        ];
        let commit_diff = DiffResponse {
            id: "rev-commit".into(),
            source: DiffSource::Commit,
            ..diff.clone()
        };
        let (url, _) = spawn_poll_mock_service(diff, commit_diff, notes);
        url
    }

    #[gpui::test]
    fn live_notes_polling_answers_preserves_scroll_focus_and_handles_stale_and_failures(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        use diff_tool_native::wire::{
            Anchor, DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus,
        };
        let lines: Vec<DiffLine> = (1..=120)
            .map(|n| DiffLine {
                kind: if n == 2 {
                    DiffLineType::Add
                } else {
                    DiffLineType::Context
                },
                text: format!("const line_{n} = {n};"),
                old_line: (n != 2).then_some(n),
                new_line: Some(n),
            })
            .collect();
        let worktree_diff = DiffResponse {
            previews: Default::default(),
            id: "rev-live".into(),
            revision: "r1".into(),
            source: DiffSource::Worktree,
            label: "Worktree".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![DiffFile {
                id: "f1".into(),
                submodule_path: None,
                old_path: "src/app.ts".into(),
                new_path: "src/app.ts".into(),
                status: FileStatus::Modified,
                additions: 1,
                deletions: 0,
                hunks: vec![DiffHunk {
                    header: "@@ -1,119 +1,120 @@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines,
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 1,
                deletions: 0,
            },
        };
        let commit_diff = DiffResponse {
            id: "rev-commit".into(),
            source: DiffSource::Commit,
            files: vec![],
            summary: DiffSummary {
                files: 0,
                additions: 0,
                deletions: 0,
            },
            ..worktree_diff.clone()
        };
        let initial_notes = vec![
            Note {
                id: "ask-top".into(),
                review_id: "rev-live".into(),
                mode: NoteMode::Ask,
                body: "Why initialize line_2 here?".into(),
                anchor: Anchor {
                    path: "src/app.ts".into(),
                    old_line: None,
                    new_line: Some(2),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r1".into()),
                    original_text: Some("const line_2 = 2;".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Sent,
                answer: None,
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
            Note {
                id: "chg-top".into(),
                review_id: "rev-live".into(),
                mode: NoteMode::Change,
                body: "Rename line_3.".into(),
                anchor: Anchor {
                    path: "src/app.ts".into(),
                    old_line: None,
                    new_line: Some(3),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r1".into()),
                    original_text: Some("const line_3 = 3;".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Sent,
                answer: None,
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
        ];
        let (url, state) = spawn_poll_mock_service(worktree_diff, commit_diff, initial_notes);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-poll-notes-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.run_until_parked();
        draw_window(cx);

        // Scroll far below the early notes, open composer on row 45, and keep focus there.
        let expected_top = ListOffset {
            item_ix: 40,
            offset_in_item: px(7.),
        };
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.loaded.as_mut().unwrap().list.scroll_to(expected_top);
            });
        });
        draw_window(cx);
        click_selector(cx, "diff-add-45", gpui::Modifiers::none());
        cx.simulate_input("Draft still typing");
        draw_window(cx);
        let top_before = cx.update(|window, cx| {
            let r = view.read(cx);
            let session = r.composer.as_ref().unwrap();
            assert!(session.entity.read(cx).has_focus(window, cx));
            r.loaded.as_ref().unwrap().list.logical_scroll_top()
        });
        assert_eq!(top_before, expected_top);

        // Deliver an agent answer + change reply on the notes ABOVE the viewport.
        {
            let mut guard = state.lock().unwrap();
            guard.notes[0].status = NoteStatus::Answered;
            guard.notes[0].answer = Some("Line 2 seeds the counter.\nSecond line.".into());
            guard.notes[1].reply = Some("Renamed to seed_value.".into());
        }
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(4));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);

        cx.update(|window, cx| {
            let r = view.read(cx);
            assert_eq!(
                r.notes[0].answer.as_deref(),
                Some("Line 2 seeds the counter.\nSecond line.")
            );
            assert_eq!(notes_ui::status_badge_label(&r.notes[1]), "Answered");
            assert_eq!(
                r.loaded.as_ref().unwrap().list.logical_scroll_top(),
                top_before
            );
            let session = r.composer.as_ref().expect("composer stays open");
            assert_eq!(session.entity.read(cx).text(cx), "Draft still typing");
            assert!(session.entity.read(cx).has_focus(window, cx));
        });

        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.step_answer(false, cx);
                assert_eq!(view.answer_id.as_deref(), Some("ask-top"));
                assert_eq!(view.keyboard_cursor.unwrap().line, 1);
                view.step_answer(true, cx);
                assert_eq!(view.answer_id.as_deref(), Some("chg-top"));
                assert_eq!(view.keyboard_cursor.unwrap().line, 2);
                view.step_answer(false, cx);
                assert_eq!(view.answer_id.as_deref(), Some("ask-top"));
            })
        });

        // Failed poll shows quiet status banner while keeping diff, notes, and dirty composer intact;
        // exponential backoff prevents retry at +4s and succeeds at +8s.
        {
            let mut guard = state.lock().unwrap();
            guard.fail_notes = true;
            guard.notes_get_count = 0;
        }
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(4));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("poll-status-banner").is_some());
        assert_eq!(state.lock().unwrap().notes_get_count, 1);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.phase, Phase::Loaded);
            assert_eq!(r.notes.len(), 2);
            assert_eq!(
                r.composer.as_ref().unwrap().entity.read(cx).text(cx),
                "Draft still typing"
            );
        });

        // Only 4s elapsed -> backed off to 8s, so poll_tick does not hit server yet.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(4));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(state.lock().unwrap().notes_get_count, 1);

        // At +8s total, recovery clears banner.
        state.lock().unwrap().fail_notes = false;
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(4));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);
        assert_eq!(state.lock().unwrap().notes_get_count, 2);
        assert!(cx.debug_bounds("poll-status-banner").is_none());

        // Stale completion from an old PollScope is rejected after switching reviews.
        let (tx, rx) = std::sync::mpsc::channel();
        state.lock().unwrap().notes_gate = Some(rx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(4));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        // Discard composer and switch to Commit while old Worktree notes poll is in flight.
        cx.update(|window, cx| {
            let dark = is_dark(window.appearance());
            view.update(cx, |view, cx| {
                view.confirm_discard_composer(window, cx);
                view.perform_switch_to(DiffSource::Commit, None, None, None, dark, cx);
            });
        });
        cx.run_until_parked();
        {
            let mut stale = state.lock().unwrap().notes[0].clone();
            stale.id = "stale-from-old-scope".into();
            state.lock().unwrap().notes.push(stale);
        }
        tx.send(()).unwrap();
        cx.run_until_parked();
        draw_window(cx);
        cx.update(|_, cx| {
            let r = view.read(cx);
            assert_eq!(r.loaded.as_ref().unwrap().diff.id, "rev-commit");
            assert!(r.notes.is_empty());
        });
        let _ = std::fs::remove_file(&state_path);
    }

    #[gpui::test]
    fn worktree_poll_refresh_relocates_markers_moves_removed_notes_and_preserves_state(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        use diff_tool_native::wire::{
            Anchor, DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSummary, FileStatus,
        };
        let line = |kind, text: &str, old_line, new_line| DiffLine {
            kind,
            text: text.into(),
            old_line,
            new_line,
        };
        let diff_r1 = DiffResponse {
            previews: Default::default(),
            id: "rev-wt".into(),
            revision: "r1".into(),
            source: DiffSource::Worktree,
            label: "Worktree".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![
                DiffFile {
                    id: "f-a".into(),
                    submodule_path: None,
                    old_path: "src/a.ts".into(),
                    new_path: "src/a.ts".into(),
                    status: FileStatus::Modified,
                    additions: 2,
                    deletions: 0,
                    hunks: vec![DiffHunk {
                        header: "@@ -1,2 +1,4 @@".into(),
                        old_start: 1,
                        new_start: 1,
                        lines: vec![
                            line(DiffLineType::Context, "const top = 0;", Some(1), Some(1)),
                            line(DiffLineType::Add, "const keepMe = true;", None, Some(2)),
                            line(DiffLineType::Add, "const after = 1;", None, Some(3)),
                            line(DiffLineType::Context, "const tail = 9;", Some(2), Some(4)),
                        ],
                    }],
                },
                DiffFile {
                    id: "f-gone".into(),
                    submodule_path: None,
                    old_path: "src/removed.ts".into(),
                    new_path: "src/removed.ts".into(),
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 0,
                    hunks: vec![DiffHunk {
                        header: "@@ -1,1 +1,2 @@".into(),
                        old_start: 1,
                        new_start: 1,
                        lines: vec![
                            line(DiffLineType::Context, "export {};", Some(1), Some(1)),
                            line(DiffLineType::Add, "export const legacy = 1;", None, Some(2)),
                        ],
                    }],
                },
            ],
            summary: DiffSummary {
                files: 2,
                additions: 3,
                deletions: 0,
            },
        };
        let diff_r2 = DiffResponse {
            revision: "r2".into(),
            files: vec![DiffFile {
                id: "f-a".into(),
                submodule_path: None,
                old_path: "src/a.ts".into(),
                new_path: "src/a.ts".into(),
                status: FileStatus::Modified,
                additions: 5,
                deletions: 0,
                hunks: vec![DiffHunk {
                    header: "@@ -1,2 +1,7 @@".into(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![
                        line(DiffLineType::Context, "const top = 0;", Some(1), Some(1)),
                        line(DiffLineType::Add, "const inserted1 = 1;", None, Some(2)),
                        line(DiffLineType::Add, "const inserted2 = 2;", None, Some(3)),
                        line(DiffLineType::Add, "const inserted3 = 3;", None, Some(4)),
                        line(DiffLineType::Add, "const keepMe = true;", None, Some(5)),
                        line(DiffLineType::Add, "const after = 1;", None, Some(6)),
                        line(DiffLineType::Context, "const tail = 9;", Some(2), Some(7)),
                    ],
                }],
            }],
            summary: DiffSummary {
                files: 1,
                additions: 5,
                deletions: 0,
            },
            ..diff_r1.clone()
        };
        let notes = vec![
            Note {
                id: "n-moved".into(),
                review_id: "rev-wt".into(),
                mode: NoteMode::Change,
                body: "Keep this helper typed".into(),
                anchor: Anchor {
                    path: "src/a.ts".into(),
                    old_line: None,
                    new_line: Some(2),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r1".into()),
                    original_text: Some("const keepMe = true;".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Draft,
                answer: None,
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
            Note {
                id: "n-gone".into(),
                review_id: "rev-wt".into(),
                mode: NoteMode::Ask,
                body: "Why keep legacy export?".into(),
                anchor: Anchor {
                    path: "src/removed.ts".into(),
                    old_line: None,
                    new_line: Some(2),
                    end_old_line: None,
                    end_new_line: None,
                    side: Some(AnchorSide::New),
                    revision: Some("r1".into()),
                    original_text: Some("export const legacy = 1;".into()),
                    extra: Default::default(),
                },
                session_id: Some("pi:main".into()),
                status: NoteStatus::Sent,
                answer: Some("Removed it now.".into()),
                reply: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
            },
        ];
        let (url, state) = spawn_poll_mock_service(diff_r1, diff_r2.clone(), notes);
        let state_path = std::env::temp_dir().join(format!(
            "diff-tool-native-poll-diff-{}.json",
            std::process::id()
        ));
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let review = cx.new(|cx| Review::new(window, cx, None));
            view = Some(review.clone());
            Root::new(review, window, cx)
        });
        let view = view.unwrap();
        connect_review_with(cx, view.clone(), &url, &state_path);
        cx.run_until_parked();
        draw_window(cx);

        // Open a dirty composer on line 4 ("const tail = 9;", row 5) before the worktree changes.
        click_selector(cx, "diff-add-5", gpui::Modifiers::none());
        cx.simulate_input("Unsaved worktree draft");
        draw_window(cx);
        assert!(cx.debug_bounds("detached-notes-section").is_none());

        // Publish r2 on the server and run a 5s poll tick.
        state.lock().unwrap().worktree_diff = diff_r2;
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.advance_poll_clock(Duration::from_secs(5));
                view.poll_tick(cx);
            });
        });
        cx.run_until_parked();
        draw_window(cx);

        cx.update(|window, cx| {
            let r = view.read(cx);
            let loaded = r.loaded.as_ref().unwrap();
            assert_eq!(loaded.diff.revision, "r2");
            // Saved anchor was never mutated.
            assert_eq!(r.notes[0].anchor.new_line, Some(2));
            // Composer text & focus survived the worktree refresh.
            let session = r.composer.as_ref().expect("composer stays open");
            assert_eq!(session.entity.read(cx).text(cx), "Unsaved worktree draft");
            assert!(session.entity.read(cx).has_focus(window, cx));
            let layout = notes_ui::place_notes(&r.notes, &loaded.diff, &loaded.rows);
            // keepMe moved to line 5 (hunk line index 4 => row 6 after File(0), Hunk(1)).
            assert_eq!(layout.by_row.get(&6), Some(&vec![0]));
            assert_eq!(
                layout.relocated_hints.get(&0).map(String::as_str),
                Some("Moved from line 2")
            );
            assert_eq!(layout.detached, vec![1]);
        });
        assert!(cx.debug_bounds("note-card-n-moved").is_some());
        assert!(cx.debug_bounds("note-relocated-n-moved").is_some());
        assert!(cx.debug_bounds("detached-notes-section").is_some());
        assert!(cx.debug_bounds("note-card-n-gone").is_some());

        // Toggle to Split layout and verify relocated + detached cards render in Split slots cleanly.
        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_layout(cx)));
        cx.run_until_parked();
        draw_window(cx);
        assert!(cx.debug_bounds("note-card-n-moved").is_some());
        assert!(cx.debug_bounds("note-slot-6-new").is_some());
        assert!(cx.debug_bounds("detached-notes-section").is_some());
        let _ = std::fs::remove_file(&state_path);
    }
}
