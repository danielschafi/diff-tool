use diff_tool_native::api::{Connection, SelectedSession};
use diff_tool_native::wire::{DiffResponse, DiffSource};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    url: String,
    repo: String,
    worktree: String,
    session: String,
    turn_id: Option<String>,
    switch_to: Option<String>,
    picker: Option<Picker>,
    native_error: Option<String>,
    diff: Option<DiffResponse>,
}

#[derive(Deserialize)]
struct Picker {
    source: DiffSource,
    target: String,
    base: Option<String>,
}

// Node owns the disposable server lifetime. The normal Rust suite does not need Node.
#[test]
#[ignore = "run the Node range parity test with DIFF_TOOL_RANGE_PARITY_NATIVE=1"]
fn replays_validated_node_responses() {
    let path = std::env::var_os("DIFF_TOOL_RANGE_PARITY_CORPUS").expect("Node replay corpus path");
    let corpus = std::fs::read(path).expect("read Node replay corpus");
    let cases: Vec<Case> = serde_json::from_slice(&corpus).expect("decode Node replay corpus");
    assert!(!cases.is_empty());
    for case in cases {
        replay(case);
    }
}

fn replay(case: Case) {
    let name = &case.name;
    let link = Connection::parse(&case.url).unwrap_or_else(|error| panic!("{name}: {error}"));
    let connection = match case.switch_to.as_deref() {
        Some(path) => link.with_worktree(Some(path)),
        None => link,
    };
    if let Some(expected) = case.native_error {
        assert_eq!(connection.load().unwrap_err(), expected, "{name}");
        println!("{name}: native rejected the selection");
        return;
    }

    let (bootstrap, initial) = connection
        .load()
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(bootstrap.repo.path, case.repo, "{name}");
    let trees = connection.worktrees().expect("list worktrees");
    let selected = match connection.selected_worktree() {
        Some(path) => trees.worktrees.iter().find(|tree| tree.path == path),
        None => trees.worktrees.iter().find(|tree| tree.current),
    }
    .unwrap_or_else(|| panic!("{name}: worktree selection is not registered"));
    assert_eq!(selected.path, case.worktree, "{name}");

    let session = connection.default_session(&bootstrap);
    let expected_session = if case.session == "local" {
        SelectedSession::Manual
    } else {
        SelectedSession::Session(case.session.clone())
    };
    assert_eq!(session, expected_session, "{name}");
    let timeline = connection.timeline(&bootstrap, session.scope());
    if case.worktree != case.repo {
        assert!(timeline.is_empty(), "{name}: linked timeline is not empty");
    }

    let actual = if let Some(picker) = case.picker {
        connection
            .load_diff(
                picker.source,
                Some(&picker.target),
                picker.base.as_deref(),
                None,
            )
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    } else {
        initial
    };
    if let Some(id) = case.turn_id {
        let turn = timeline
            .iter()
            .find(|turn| turn.id == id)
            .unwrap_or_else(|| panic!("{name}: selected capture is not in scope"));
        assert_eq!(turn.session_id, case.session, "{name}");
        assert_eq!(turn.before_tree, actual.base, "{name}");
        assert_eq!(
            turn.after_tree.as_deref(),
            Some(actual.target.as_str()),
            "{name}"
        );
    }
    assert_eq!(
        actual,
        case.diff.expect("Node diff for successful case"),
        "{name}"
    );
    println!("{name}: native matched the Node diff and revision");
}
