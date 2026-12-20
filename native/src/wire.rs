//! Typed Rust view of the local Diff Tool HTTP wire contract.
//!
//! Shapes and spellings mirror `shared/types.ts`, the responses served by
//! `server/index.ts`, and the checked-in `scripts/gpui/contracts/*.json`
//! corpus. Unknown fields on review anchors are preserved in `extra` so a
//! round trip through these types never drops client metadata.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffSource {
    Worktree,
    Commit,
    Branch,
    Turn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineType {
    Context,
    Add,
    Delete,
    Meta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteMode {
    Change,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteStatus {
    Draft,
    Queued,
    Sent,
    Answered,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnStatus {
    Capturing,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorSide {
    Old,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    Branch,
    Tag,
    Commit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    #[serde(rename = "type")]
    pub kind: DiffLineType,
    pub text: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub id: String,
    pub submodule_path: Option<String>,
    pub old_path: String,
    pub new_path: String,
    pub status: FileStatus,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSummary {
    pub files: u32,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffResponse {
    pub id: String,
    pub revision: String,
    pub source: DiffSource,
    pub label: String,
    pub base: String,
    pub target: String,
    pub files: Vec<DiffFile>,
    pub summary: DiffSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    pub name: String,
    pub path: String,
    pub branch: String,
    pub head: Option<String>,
}

/// Review anchor. Fields beyond the known shape stay available in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub path: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub end_old_line: Option<u32>,
    pub end_new_line: Option<u32>,
    pub side: Option<AnchorSide>,
    pub revision: Option<String>,
    pub original_text: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub review_id: String,
    pub mode: NoteMode,
    pub body: String,
    pub anchor: Anchor,
    pub session_id: Option<String>,
    pub status: NoteStatus,
    pub answer: Option<String>,
    pub reply: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub session_id: String,
    pub status: TurnStatus,
    pub started_at: String,
    pub ready_at: Option<String>,
    pub before_tree: String,
    pub after_tree: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub name: Option<String>,
    pub status: Option<String>,
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapResponse {
    pub repo: RepoInfo,
    pub turns: Vec<Turn>,
    pub sessions: Vec<Session>,
    pub herdr_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefSuggestion {
    pub name: String,
    pub kind: RefKind,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefsResponse {
    pub refs: Vec<RefSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteResponse {
    pub note: Note,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotesResponse {
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResponse {
    pub note: Note,
    pub payload: String,
    pub delivered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    pub error: String,
}

/// Registered git worktree listed by `GET /api/worktrees`. Shapes mirror the
/// entries produced by `listWorktrees` in `server/git.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub name: String,
    pub branch: String,
    pub current: bool,
    /// Number of changed paths, or `None` when the status could not be read.
    pub changes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreesResponse {
    pub worktrees: Vec<Worktree>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    const BOOTSTRAP: &str = include_str!("../../scripts/gpui/contracts/bootstrap.json");
    const COPY_SEND: &str = include_str!("../../scripts/gpui/contracts/copy-send.json");
    const ERRORS: &str = include_str!("../../scripts/gpui/contracts/errors.json");
    const NOTES: &str = include_str!("../../scripts/gpui/contracts/notes.json");
    const REFS: &str = include_str!("../../scripts/gpui/contracts/refs.json");
    const WORKTREE_DIFF: &str = include_str!("../../scripts/gpui/contracts/worktree-diff.json");

    fn body(contract: &str, step: &str) -> Value {
        let document: Value = serde_json::from_str(contract).expect("contract JSON");
        document["steps"]
            .as_array()
            .expect("steps array")
            .iter()
            .find(|candidate| candidate["name"] == step)
            .unwrap_or_else(|| panic!("missing step {step}"))["response"]["body"]
            .clone()
    }

    fn parse<T: DeserializeOwned>(contract: &str, step: &str) -> T {
        serde_json::from_value(body(contract, step)).expect("contract body shape")
    }

    #[test]
    fn bootstrap_contract_matches_repo_and_empty_activity() {
        let bootstrap: BootstrapResponse = parse(BOOTSTRAP, "bootstrap");
        assert_eq!(bootstrap.repo.name, "contract-repo");
        assert_eq!(bootstrap.repo.path, "$REPO");
        assert_eq!(bootstrap.repo.branch, "main");
        assert_eq!(
            bootstrap.repo.head.as_deref(),
            Some("3f16f60c8e5ad0d2f2fe94d12e51d02dfc5b95bd")
        );
        assert!(bootstrap.turns.is_empty());
        assert!(bootstrap.sessions.is_empty());
        assert!(!bootstrap.herdr_available);
    }

    #[test]
    fn worktree_diff_contract_preserves_lines_and_nulls() {
        let diff: DiffResponse = parse(WORKTREE_DIFF, "worktree-diff");
        assert_eq!(diff.id, "$DIFF_ID");
        assert_eq!(
            diff.revision,
            "adad8b56051ca36a3334f49e39fb4d5761dee57d095884cb1cb010cd53430c78"
        );
        assert_eq!(diff.source, DiffSource::Worktree);
        assert_eq!(diff.label, "Current worktree");
        assert_eq!(diff.base, "6033540b97d185862295d492be012a2b07e713e3");
        assert_eq!(diff.target, "38caac007ab0cb92020124f30291619b85699e53");
        assert_eq!(diff.files.len(), 1);

        let file = &diff.files[0];
        assert_eq!(file.id, "578edc436c74769b");
        assert_eq!(file.old_path, "src/greeting.ts");
        assert_eq!(file.new_path, "src/greeting.ts");
        assert_eq!(file.status, FileStatus::Modified);
        assert_eq!((file.additions, file.deletions), (1, 1));
        assert!(file.submodule_path.is_none());

        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(hunk.header, "@@ -1,3 +1,3 @@");
        assert_eq!((hunk.old_start, hunk.new_start), (1, 1));
        assert_eq!(hunk.lines.len(), 4);
        assert_eq!(hunk.lines[0].kind, DiffLineType::Context);
        assert_eq!(
            (hunk.lines[0].old_line, hunk.lines[0].new_line),
            (Some(1), Some(1))
        );
        assert_eq!(hunk.lines[1].kind, DiffLineType::Delete);
        assert_eq!(hunk.lines[1].text, "  return `Hello, ${name}.`;");
        assert_eq!(
            (hunk.lines[1].old_line, hunk.lines[1].new_line),
            (Some(2), None)
        );
        assert_eq!(hunk.lines[2].kind, DiffLineType::Add);
        assert_eq!(hunk.lines[2].text, "  return `Hello, ${name.trim()}.`;");
        assert_eq!(
            (hunk.lines[2].old_line, hunk.lines[2].new_line),
            (None, Some(2))
        );
        assert_eq!(hunk.lines[3].kind, DiffLineType::Context);
        assert_eq!(hunk.lines[3].text, "}");
        assert_eq!(
            (hunk.lines[3].old_line, hunk.lines[3].new_line),
            (Some(3), Some(3))
        );

        assert_eq!(
            diff.summary,
            DiffSummary {
                files: 1,
                additions: 1,
                deletions: 1
            }
        );

        let encoded = serde_json::to_value(&diff).expect("serialize diff");
        assert!(encoded["files"][0]["hunks"][0]["lines"][1]["newLine"].is_null());
        assert!(encoded["files"][0]["hunks"][0]["lines"][2]["oldLine"].is_null());
    }

    #[test]
    fn refs_contract_keeps_kinds_and_details() {
        let all: RefsResponse = parse(REFS, "refs-all");
        assert_eq!(all.refs.len(), 2);
        assert_eq!(all.refs[0].name, "main");
        assert_eq!(all.refs[0].kind, RefKind::Branch);
        assert_eq!(
            all.refs[0].detail.as_deref(),
            Some("Local branch · Contract fixture base")
        );
        assert_eq!(all.refs[1].name, "3f16f60");
        assert_eq!(all.refs[1].kind, RefKind::Commit);
        assert_eq!(all.refs[1].detail.as_deref(), Some("Contract fixture base"));

        let filtered: RefsResponse = parse(REFS, "refs-filtered");
        assert_eq!(filtered.refs.len(), 1);
        assert_eq!(filtered.refs[0].name, "main");
    }

    #[test]
    fn notes_contract_preserves_draft_nulls_and_anchor() {
        let created: NoteResponse = parse(NOTES, "create-note");
        let note = &created.note;
        assert_eq!(note.id, "$NOTE_ID");
        assert_eq!(note.review_id, "$DIFF_ID");
        assert_eq!(note.mode, NoteMode::Change);
        assert_eq!(note.body, "Trim the name before formatting.");
        assert_eq!(note.status, NoteStatus::Draft);
        assert!(note.session_id.is_none());
        assert!(note.answer.is_none());
        assert!(note.reply.is_none());
        assert_eq!(note.created_at, "$TIMESTAMP");
        assert_eq!(note.updated_at, "$TIMESTAMP");
        assert_eq!(note.anchor.path, "src/greeting.ts");
        assert_eq!(note.anchor.new_line, Some(2));
        assert_eq!(note.anchor.side, Some(AnchorSide::New));
        assert!(note.anchor.old_line.is_none());
        assert_eq!(
            note.anchor.original_text.as_deref(),
            Some("  return `Hello, ${name.trim()}.`;")
        );
        assert!(note.anchor.extra.is_empty());

        let encoded = serde_json::to_value(&created).expect("serialize note");
        assert!(encoded["note"]["sessionId"].is_null());
        assert!(encoded["note"]["answer"].is_null());
        assert!(encoded["note"]["reply"].is_null());

        let listed: NotesResponse = parse(NOTES, "list-notes");
        assert_eq!(listed.notes.len(), 1);
        assert_eq!(listed.notes[0], created.note);
    }

    #[test]
    fn copy_send_contract_keeps_prompt_delivery_state_and_error() {
        let created: NoteResponse = parse(COPY_SEND, "create-question");
        assert_eq!(created.note.mode, NoteMode::Ask);
        assert_eq!(created.note.body, "Why trim only the name?");
        assert_eq!(created.note.status, NoteStatus::Draft);

        let sent: SendResponse = parse(COPY_SEND, "send-copy");
        assert_eq!(sent.note, created.note);
        assert!(!sent.delivered);
        assert_eq!(
            sent.error.as_deref(),
            Some("Choose one agent session to send to")
        );
        assert!(sent.payload.starts_with("Diff Tool review feedback."));
        assert!(sent.payload.contains("Question: Why trim only the name?"));
        assert!(
            sent.payload
                .contains("Selected code:\n  return `Hello, ${name.trim()}.`;")
        );
        assert!(sent.payload.contains("Answer with question ID $NOTE_ID:"));

        let listed: NotesResponse = parse(COPY_SEND, "list-after-copy");
        assert_eq!(listed.notes.len(), 1);
        assert_eq!(listed.notes[0], created.note);
    }

    #[test]
    fn error_contract_decodes_every_payload() {
        let document: Value = serde_json::from_str(ERRORS).expect("errors contract JSON");
        let steps = document["steps"].as_array().expect("steps array");
        let mut errors = Vec::new();
        for step in steps {
            let name = step["name"].as_str().expect("step name");
            let response: ErrorResponse =
                serde_json::from_value(step["response"]["body"].clone()).expect(name);
            assert!(!response.error.is_empty(), "{name}");
            errors.push(response.error);
        }
        assert_eq!(
            errors,
            vec![
                "Unknown diff source",
                "Search must be at most 120 characters",
                "reviewId, mode, body and anchor.path are required",
                "Invalid Diff Tool token",
                "Cross-origin mutations are not allowed",
                "Note not found",
            ]
        );
    }

    #[test]
    fn anchor_keeps_unknown_fields_and_round_trips_them() {
        let raw = r#"{
            "path": "src/greeting.ts",
            "oldLine": null,
            "newLine": 2,
            "side": "old",
            "customTag": "review-1",
            "extraData": { "nested": [1, 2, 3] },
            "nullableExtra": null
        }"#;
        let anchor: Anchor = serde_json::from_str(raw).expect("anchor with extras");
        assert_eq!(anchor.path, "src/greeting.ts");
        assert_eq!(anchor.old_line, None);
        assert_eq!(anchor.new_line, Some(2));
        assert_eq!(anchor.side, Some(AnchorSide::Old));
        assert_eq!(
            anchor.extra.get("customTag").and_then(Value::as_str),
            Some("review-1")
        );
        assert_eq!(anchor.extra.get("extraData").unwrap()["nested"][2], 3);
        assert!(anchor.extra.get("nullableExtra").unwrap().is_null());

        let encoded = serde_json::to_value(&anchor).expect("serialize anchor");
        assert_eq!(encoded["newLine"], 2);
        assert_eq!(encoded["customTag"], "review-1");
        assert!(encoded["nullableExtra"].is_null());
    }

    #[test]
    fn turn_and_session_nullable_fields_decode() {
        let turn: Turn = serde_json::from_value(serde_json::json!({
            "id": "turn-1",
            "sessionId": "local",
            "status": "capturing",
            "startedAt": "2025-01-01T00:00:00.000Z",
            "readyAt": null,
            "beforeTree": "1111111111111111111111111111111111111111",
            "afterTree": null,
            "label": null
        }))
        .expect("capturing turn");
        assert_eq!(turn.status, TurnStatus::Capturing);
        assert!(turn.ready_at.is_none());
        assert!(turn.after_tree.is_none());
        assert!(turn.label.is_none());

        let session: Session = serde_json::from_value(serde_json::json!({
            "id": "herdr:1",
            "name": "Agent",
            "status": "idle",
            "cwd": "/tmp/repo"
        }))
        .expect("session");
        assert_eq!(session.id, "herdr:1");
        assert_eq!(session.cwd.as_deref(), Some("/tmp/repo"));
    }
}
