//! Reviewed-mark scope: marks are keyed by the server diff id, verbatim.
//!
//! The Node service derives that id per review (see `docs/gpui/marks.md`):
//! worktree, range and revision all feed it, so two scopes that must not
//! share marks have different ids, and the same review keeps one id across
//! a restart. These tests pin the native half of that contract through the
//! public `state` API only: a mark saved under one id comes back under
//! that id after a reload, never under another id, and older or malformed
//! state files degrade the way the window expects (see each test).
//!
//! The ids below are synthetic 24-hex stand-ins with the Node shape
//! (`stableId()` in `server/git.ts`); the mapping from a real selection
//! (two worktrees, ranges, revisions) to such an id is documented, with
//! disposable-repository evidence, in `docs/gpui/marks.md`.

use diff_tool_native::state::{UiState, load_from, save_to, try_load_from};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Original worktree, default (live) selection.
const WT_ORIGINAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";
/// Linked worktree of the same repository, default selection.
const WT_LINKED: &str = "bbbbbbbbbbbbbbbbbbbbbbbb";
/// Same worktree, different explicit base (another range).
const WT_ORIGINAL_OTHER_BASE: &str = "cccccccccccccccccccccccc";
/// Pinned commit range.
const COMMIT_RANGE: &str = "dddddddddddddddddddddddd";
/// Branch range.
const BRANCH_RANGE: &str = "eeeeeeeeeeeeeeeeeeeeeeee";
/// Captured agent turn.
const TURN: &str = "ffffffffffffffffffffffff";

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Disposable directory that removes itself on drop, pass or fail.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "diff-tool-reviewed-scope-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn state_path(&self) -> PathBuf {
        self.0.join("state.json")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The lookup the window performs for a loaded diff (`main.rs`):
/// exact diff-id key, no normalisation, empty when the scope is absent.
fn marks_for<'a>(state: &'a UiState, diff_id: &str) -> &'a [String] {
    state
        .reviewed
        .get(diff_id)
        .map_or(&[], std::vec::Vec::as_slice)
}

fn state_with(scopes: &[(&str, &[&str])]) -> UiState {
    let mut state = UiState::default();
    for &(id, files) in scopes {
        state.reviewed.insert(
            id.to_string(),
            files.iter().map(|f| f.to_string()).collect(),
        );
    }
    state
}

#[test]
fn marks_follow_the_same_review_after_restart_not_another_range_or_tree() {
    let dir = TempDir::new("restart");
    let path = dir.state_path();
    // One mark set per scope: two trees, three ranges of the original
    // tree, and a turn. File ids are path-based and identical across
    // scopes, so only the diff-id key can keep these apart.
    let saved = state_with(&[
        (WT_ORIGINAL, &["a.ts", "b.ts"]),
        (WT_LINKED, &["a.ts"]),
        (WT_ORIGINAL_OTHER_BASE, &["b.ts"]),
        (COMMIT_RANGE, &["a.ts", "b.ts", "c.ts"]),
        (BRANCH_RANGE, &[]),
        (TURN, &["a.ts"]),
    ]);
    save_to(&path, &saved).expect("save");

    // Restart: a fresh load from disk, as a new window would do.
    let loaded = load_from(&path);
    assert_eq!(marks_for(&loaded, WT_ORIGINAL), ["a.ts", "b.ts"]);
    assert_eq!(marks_for(&loaded, WT_LINKED), ["a.ts"]);
    assert_eq!(marks_for(&loaded, WT_ORIGINAL_OTHER_BASE), ["b.ts"]);
    assert_eq!(marks_for(&loaded, COMMIT_RANGE), ["a.ts", "b.ts", "c.ts"]);
    assert!(marks_for(&loaded, BRANCH_RANGE).is_empty());
    assert_eq!(marks_for(&loaded, TURN), ["a.ts"]);
    // A scope that was never saved has no marks, even with a familiar file.
    assert!(marks_for(&loaded, "000000000000000000000000").is_empty());

    // Second session edits only the linked-worktree scope; saving again
    // must leave every other scope byte-for-byte the same after reload.
    let mut second = loaded;
    second
        .reviewed
        .insert(WT_LINKED.to_string(), vec!["z.ts".to_string()]);
    save_to(&path, &second).expect("save again");
    let reloaded = load_from(&path);
    assert_eq!(marks_for(&reloaded, WT_LINKED), ["z.ts"]);
    assert_eq!(marks_for(&reloaded, WT_ORIGINAL), ["a.ts", "b.ts"]);
    assert_eq!(marks_for(&reloaded, WT_ORIGINAL_OTHER_BASE), ["b.ts"]);
    assert_eq!(marks_for(&reloaded, COMMIT_RANGE), ["a.ts", "b.ts", "c.ts"]);
    assert_eq!(marks_for(&reloaded, TURN), ["a.ts"]);
}

#[test]
fn round_trip_preserves_order_duplicates_and_empty_scopes() {
    let dir = TempDir::new("fidelity");
    let path = dir.state_path();
    // The state layer stores the list as given: it does not sort, dedupe
    // or drop an emptied scope (unmarking the last file leaves `[]`).
    // The window only tests membership, so duplicates are inert there.
    let state = UiState {
        split: true,
        single_file: true,
        ..state_with(&[(WT_ORIGINAL, &["f2", "f1", "f2"]), (WT_LINKED, &[])])
    };
    save_to(&path, &state).expect("save");

    let loaded = load_from(&path);
    assert!(loaded.split && loaded.single_file);
    assert_eq!(marks_for(&loaded, WT_ORIGINAL), ["f2", "f1", "f2"]);
    assert_eq!(loaded.reviewed.get(WT_LINKED), Some(&Vec::new()));
    assert_eq!(loaded.reviewed.len(), 2);
}

#[test]
fn scope_keys_are_opaque_and_exact() {
    let dir = TempDir::new("opaque-keys");
    let path = dir.state_path();
    // Native never trims, folds case or validates the key: whatever id
    // the server sent is the storage key. Node ids are lowercase hex,
    // so in practice only the exact id matches; these near-miss keys
    // prove the layer adds no equivalence of its own.
    let state = state_with(&[
        ("abcdef0123456789abcdef01", &["hit"]),
        ("ABCDEF0123456789ABCDEF01", &["upper"]),
        (" abcdef0123456789abcdef01", &["space"]),
        ("", &["empty-key"]),
        ("révision-🔍", &["unicode"]),
    ]);
    save_to(&path, &state).expect("save");

    let loaded = load_from(&path);
    assert_eq!(marks_for(&loaded, "abcdef0123456789abcdef01"), ["hit"]);
    assert_eq!(marks_for(&loaded, "ABCDEF0123456789ABCDEF01"), ["upper"]);
    assert_eq!(marks_for(&loaded, " abcdef0123456789abcdef01"), ["space"]);
    assert_eq!(marks_for(&loaded, ""), ["empty-key"]);
    assert_eq!(marks_for(&loaded, "révision-🔍"), ["unicode"]);
    assert!(marks_for(&loaded, "abcdef0123456789abcdef01 ").is_empty());
    assert_eq!(loaded.reviewed.len(), 5);
}

#[test]
fn older_state_files_load_with_defaults_for_newer_fields() {
    let dir = TempDir::new("older-state");
    let cases: &[(&str, &str, bool, bool)] = &[
        // (file name, contents, split, single_file)
        (
            "only-reviewed.json",
            r#"{"reviewed":{"d1":["f1"]}}"#,
            false,
            false,
        ),
        // Before the navigation mode existed.
        (
            "pre-single-file.json",
            r#"{"split":true,"reviewed":{"d1":["f1"]}}"#,
            true,
            false,
        ),
        ("empty-object.json", "{}", false, false),
        // Modes only, no marks yet.
        (
            "only-modes.json",
            r#"{"split":true,"single_file":true}"#,
            true,
            true,
        ),
        // A newer build wrote an extra field; an older build ignores it
        // and keeps the fields it knows.
        (
            "unknown-field.json",
            r#"{"split":true,"reviewed":{"d1":["f1"]},"future":42}"#,
            true,
            false,
        ),
    ];
    for &(name, contents, split, single_file) in cases {
        let path = dir.0.join(name);
        std::fs::write(&path, contents).expect("write fixture");
        let loaded = try_load_from(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(loaded.split, split, "{name}");
        assert_eq!(loaded.single_file, single_file, "{name}");
        if contents.contains("\"d1\"") {
            assert_eq!(marks_for(&loaded, "d1"), ["f1"], "{name}");
        } else {
            assert!(loaded.reviewed.is_empty(), "{name}");
        }
    }
}

#[test]
fn malformed_state_is_an_error_for_try_load_and_default_for_load() {
    let dir = TempDir::new("malformed");
    let cases: &[(&str, &[u8])] = &[
        ("garbage.json", b"not json"),
        ("empty.json", b""),
        ("null.json", b"null"),
        ("trailing.json", b"{} trailing"),
        ("non-utf8.json", &[0xff, 0xfe]),
        ("split-wrong-type.json", br#"{"split":"yes"}"#),
        ("reviewed-wrong-type.json", br#"{"reviewed":[]}"#),
        ("marks-not-array.json", br#"{"reviewed":{"d1":"f1"}}"#),
        ("marks-not-strings.json", br#"{"reviewed":{"d1":[1,2]}}"#),
        ("truncated.json", br#"{"reviewed":{"d1":["f1"]"#),
    ];
    for &(name, contents) in cases {
        let path = dir.0.join(name);
        std::fs::write(&path, contents).expect("write fixture");

        // The strict load reports InvalidData so the window can warn…
        match try_load_from(&path) {
            Ok(_) => panic!("{name}: malformed state loaded"),
            Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{name}"),
        }

        // …while the tolerant load falls back to defaults, marks included.
        let loaded = load_from(&path);
        assert!(
            !loaded.split && !loaded.single_file && loaded.reviewed.is_empty(),
            "{name}"
        );

        // Loading never rewrites the file: the evidence stays on disk
        // until an explicit save replaces it.
        assert_eq!(std::fs::read(&path).expect("read back"), contents, "{name}");
    }
}

#[test]
fn empty_array_decodes_as_default_fields() {
    // serde's derived struct form also accepts a JSON array in field
    // order, and every field defaults — so `[]` is tolerated as an
    // all-defaults state instead of reported malformed. Pinned here so
    // a future strict-shape change is a deliberate, visible decision.
    let dir = TempDir::new("empty-array");
    let path = dir.0.join("array.json");
    std::fs::write(&path, b"[]").expect("write fixture");
    let loaded = try_load_from(&path).expect("array loads as defaults");
    assert!(!loaded.split && !loaded.single_file && loaded.reviewed.is_empty());
}

#[test]
fn missing_state_file_or_directory_is_default_not_error() {
    let dir = TempDir::new("missing");
    let missing = dir.state_path();
    let loaded = try_load_from(&missing).expect("missing file");
    assert!(!loaded.split && !loaded.single_file && loaded.reviewed.is_empty());
    assert!(load_from(&missing).reviewed.is_empty());

    let in_missing_dir: PathBuf = dir.0.join("no-such-dir").join("state.json");
    let loaded = try_load_from(&in_missing_dir).expect("missing dir");
    assert!(loaded.reviewed.is_empty());
    assert!(!Path::new(&in_missing_dir).exists());
}
