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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub previews: BTreeMap<String, ImagePreview>,
    pub files: Vec<DiffFile>,
    pub summary: DiffSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagePreview {
    pub before: Option<String>,
    pub after: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateNoteRequest {
    pub review_id: String,
    pub mode: NoteMode,
    pub body: String,
    pub anchor: Anchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNoteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<NoteMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResponse {
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelResponse {
    pub notes: Vec<Option<Note>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryDestination {
    Copy,
    Pi,
    Herdr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryPreviewResponse {
    pub notes: Vec<Note>,
    pub versions: BTreeMap<String, String>,
    pub payload: String,
    pub session_id: Option<String>,
    pub destination: DeliveryDestination,
    pub can_send: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleSendResponse {
    pub error: String,
    pub stale: bool,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendNoteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub expected_session_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_payload: Option<String>,
}

impl SendNoteRequest {
    /// Build stale-send expectations from a [`DeliveryPreviewResponse`] for `note_id`.
    pub fn from_preview(preview: &DeliveryPreviewResponse, note_id: &str) -> Self {
        Self {
            expected_version: preview.versions.get(note_id).cloned(),
            expected_session_id: Some(preview.session_id.clone()),
            expected_payload: Some(preview.payload.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSendResponse {
    pub notes: Vec<Note>,
    pub payload: String,
    pub delivered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendBatchRequest {
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_versions: Option<BTreeMap<String, String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub expected_session_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_payload: Option<String>,
}

impl SendBatchRequest {
    /// Build a batch send request with stale-send expectations from a [`DeliveryPreviewResponse`].
    pub fn from_preview(ids: Vec<String>, preview: &DeliveryPreviewResponse) -> Self {
        Self {
            ids,
            expected_versions: Some(preview.versions.clone()),
            expected_session_id: Some(preview.session_id.clone()),
            expected_payload: Some(preview.payload.clone()),
        }
    }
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
    const DRAFT_ANCHOR_FIELDS: &str =
        include_str!("../../scripts/gpui/contracts/drafts/anchor-fields.json");
    const DRAFT_CREATE_ASK: &str =
        include_str!("../../scripts/gpui/contracts/drafts/create-ask.json");
    const DRAFT_CREATE_LIST: &str =
        include_str!("../../scripts/gpui/contracts/drafts/create-list.json");
    const DRAFT_EDIT_DELETE: &str =
        include_str!("../../scripts/gpui/contracts/drafts/edit-delete.json");
    const DRAFT_SESSION_SCOPED: &str =
        include_str!("../../scripts/gpui/contracts/drafts/session-scoped.json");

    fn step<'a>(document: &'a Value, name: &str) -> &'a Value {
        document["steps"]
            .as_array()
            .expect("steps array")
            .iter()
            .find(|candidate| candidate["name"] == name)
            .unwrap_or_else(|| panic!("missing step {name}"))
    }

    fn request_body(contract: &str, name: &str) -> Value {
        let document: Value = serde_json::from_str(contract).expect("contract JSON");
        step(&document, name)["request"]["body"].clone()
    }

    fn body(contract: &str, step_name: &str) -> Value {
        let document: Value = serde_json::from_str(contract).expect("contract JSON");
        step(&document, step_name)["response"]["body"].clone()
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
            "793819a1aa20b6b869909da7981b5da57d4f8da191f8805630a55e0d2f11eb34"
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

    #[test]
    fn draft_contracts_match_crud_requests_responses_and_anchor_worktree() {
        // anchor-fields.json: unknown anchor fields (including worktree) survive create & list.
        let req_val = request_body(DRAFT_ANCHOR_FIELDS, "create-draft-with-extra-fields");
        let req: CreateNoteRequest =
            serde_json::from_value(req_val).expect("create request with extra anchor fields");
        assert!(req.session_id.is_none());
        assert_eq!(
            req.anchor.extra.get("worktree").and_then(Value::as_str),
            Some("$REPO")
        );
        assert_eq!(
            req.anchor.extra.get("column").and_then(Value::as_u64),
            Some(2)
        );

        let encoded_req = serde_json::to_value(&req).expect("serialize create request");
        assert!(encoded_req.get("sessionId").is_none());
        assert_eq!(encoded_req["anchor"]["worktree"], "$REPO");
        assert_eq!(encoded_req["anchor"]["column"], 2);

        let created: NoteResponse = parse(DRAFT_ANCHOR_FIELDS, "create-draft-with-extra-fields");
        let encoded_note = serde_json::to_value(&created.note).expect("serialize note");
        assert_eq!(encoded_note["anchor"]["worktree"], "$REPO");
        assert_eq!(encoded_note["anchor"]["column"], 2);

        let listed: NotesResponse = parse(DRAFT_ANCHOR_FIELDS, "list-drafts");
        assert_eq!(listed.notes, vec![created.note]);

        // create-ask.json and create-list.json.
        let ask_req: CreateNoteRequest =
            serde_json::from_value(request_body(DRAFT_CREATE_ASK, "create-ask-draft"))
                .expect("create ask request");
        assert_eq!(ask_req.mode, NoteMode::Ask);
        assert_eq!(ask_req.anchor.side, Some(AnchorSide::Old));
        assert_eq!(ask_req.anchor.old_line, Some(2));
        let ask_listed: NotesResponse = parse(DRAFT_CREATE_ASK, "list-drafts");
        assert_eq!(ask_listed.notes.len(), 1);
        assert_eq!(ask_listed.notes[0].mode, NoteMode::Ask);

        let list_req: CreateNoteRequest =
            serde_json::from_value(request_body(DRAFT_CREATE_LIST, "create-change-draft"))
                .expect("create list request");
        assert_eq!(list_req.mode, NoteMode::Change);
        let list_listed: NotesResponse = parse(DRAFT_CREATE_LIST, "list-drafts");
        assert_eq!(list_listed.notes.len(), 1);
        assert_eq!(list_listed.notes[0].mode, NoteMode::Change);

        // edit-delete.json: range anchor, updates, rejected errors, delete, empty list.
        let range_req: CreateNoteRequest =
            serde_json::from_value(request_body(DRAFT_EDIT_DELETE, "create-range-draft"))
                .expect("range draft request");
        assert_eq!(range_req.anchor.new_line, Some(2));
        assert_eq!(range_req.anchor.end_new_line, Some(3));
        assert_eq!(range_req.anchor.end_old_line, Some(3));

        let edit_body: UpdateNoteRequest =
            serde_json::from_value(request_body(DRAFT_EDIT_DELETE, "edit-body"))
                .expect("edit-body request");
        assert_eq!(edit_body.mode, Some(NoteMode::Change));
        let edited: NoteResponse = parse(DRAFT_EDIT_DELETE, "edit-mode");
        assert_eq!(edited.note.mode, NoteMode::Ask);

        let blank_err: ErrorResponse = parse(DRAFT_EDIT_DELETE, "rejected-edit-blank-body");
        assert_eq!(blank_err.error, "Invalid note update");
        let missing_err: ErrorResponse = parse(DRAFT_EDIT_DELETE, "rejected-edit-unknown-note");
        assert_eq!(missing_err.error, "Unsent draft not found");

        let deleted: DeleteResponse = parse(DRAFT_EDIT_DELETE, "delete-draft");
        assert!(deleted.deleted);
        let empty: NotesResponse = parse(DRAFT_EDIT_DELETE, "list-empty");
        assert!(empty.notes.is_empty());

        // session-scoped.json: scoped create and partial PATCH update.
        let scoped_req: CreateNoteRequest =
            serde_json::from_value(request_body(DRAFT_SESSION_SCOPED, "create-scoped-draft-a"))
                .expect("scoped create request");
        assert_eq!(scoped_req.session_id.as_deref(), Some("$SESSION_A"));
        let encoded_scoped = serde_json::to_value(&scoped_req).expect("serialize scoped request");
        assert_eq!(encoded_scoped["sessionId"], "$SESSION_A");

        let partial_patch: UpdateNoteRequest = serde_json::from_value(request_body(
            DRAFT_SESSION_SCOPED,
            "deny-edit-from-session-b",
        ))
        .expect("partial patch request");
        assert_eq!(
            partial_patch.body.as_deref(),
            Some("Edit from the wrong session.")
        );
        assert_eq!(partial_patch.mode, None);
        let encoded_patch = serde_json::to_value(&partial_patch).expect("serialize partial patch");
        assert!(encoded_patch.get("mode").is_none());
    }

    #[test]
    fn request_and_delivery_types_omit_none_fields_and_round_trip() {
        let null_session_req: CreateNoteRequest = serde_json::from_value(serde_json::json!({
            "reviewId": "rev-1",
            "mode": "ask",
            "body": "Why?",
            "anchor": { "path": "src/lib.rs", "worktree": "/tmp/wt" },
            "sessionId": null
        }))
        .expect("null sessionId decodes to None");
        assert!(null_session_req.session_id.is_none());
        let reencoded = serde_json::to_value(&null_session_req).expect("re-encode");
        assert!(reencoded.get("sessionId").is_none());
        assert_eq!(reencoded["anchor"]["worktree"], "/tmp/wt");

        let mode_only_patch = UpdateNoteRequest {
            body: None,
            mode: Some(NoteMode::Ask),
        };
        let encoded_patch = serde_json::to_value(&mode_only_patch).expect("serialize mode patch");
        assert!(encoded_patch.get("body").is_none());
        assert_eq!(encoded_patch["mode"], "ask");

        let batch_req = SendBatchRequest {
            ids: vec!["n1".to_string(), "n2".to_string()],
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&batch_req).expect("serialize send-batch"),
            serde_json::json!({ "ids": ["n1", "n2"] })
        );

        let cancel: CancelResponse = serde_json::from_value(serde_json::json!({
            "notes": [null]
        }))
        .expect("cancel response with null note");
        assert_eq!(cancel.notes, vec![None]);

        let batch_resp: BatchSendResponse = serde_json::from_value(serde_json::json!({
            "notes": [],
            "payload": "Diff Tool review feedback.",
            "delivered": false,
            "error": "No session"
        }))
        .expect("batch send response");
        assert!(!batch_resp.delivered);
        assert_eq!(batch_resp.error.as_deref(), Some("No session"));
    }

    #[test]
    fn delivery_preview_and_stale_guard_types_handle_null_vs_omitted_session_id() {
        let preview: DeliveryPreviewResponse = serde_json::from_value(serde_json::json!({
            "notes": [],
            "versions": { "n1": "0123456789abcdef" },
            "payload": "Diff Tool review feedback.",
            "sessionId": null,
            "destination": "copy",
            "canSend": false,
            "error": "Choose one agent session to send to"
        }))
        .expect("copy preview response");
        assert_eq!(preview.destination, DeliveryDestination::Copy);
        assert_eq!(preview.session_id, None);
        assert!(!preview.can_send);
        assert_eq!(
            preview.error.as_deref(),
            Some("Choose one agent session to send to")
        );

        let pi_preview: DeliveryPreviewResponse = serde_json::from_value(serde_json::json!({
            "notes": [],
            "versions": { "n1": "fedcba9876543210" },
            "payload": "Pi payload",
            "sessionId": "pi:abc",
            "destination": "pi",
            "canSend": true
        }))
        .expect("pi preview response");
        assert_eq!(pi_preview.destination, DeliveryDestination::Pi);
        assert_eq!(pi_preview.session_id.as_deref(), Some("pi:abc"));
        assert!(pi_preview.can_send);
        assert_eq!(pi_preview.error, None);
        let reencoded_pi = serde_json::to_value(&pi_preview).expect("re-encode preview");
        assert!(reencoded_pi.get("error").is_none());

        // `None` omits `expectedSessionId`; `Some(None)` encodes `null` and round-trips.
        let omitted = SendNoteRequest::default();
        assert_eq!(
            serde_json::to_value(&omitted).expect("serialize empty send note"),
            serde_json::json!({})
        );
        let decoded_omitted: SendNoteRequest =
            serde_json::from_value(serde_json::json!({})).expect("decode omitted");
        assert_eq!(decoded_omitted.expected_session_id, None);

        let copy_guard = SendNoteRequest::from_preview(&preview, "n1");
        let encoded_copy_guard = serde_json::to_value(&copy_guard).expect("serialize copy guard");
        assert_eq!(
            encoded_copy_guard,
            serde_json::json!({
                "expectedVersion": "0123456789abcdef",
                "expectedSessionId": null,
                "expectedPayload": "Diff Tool review feedback."
            })
        );
        let decoded_copy_guard: SendNoteRequest =
            serde_json::from_value(encoded_copy_guard).expect("decode copy guard");
        assert_eq!(decoded_copy_guard, copy_guard);
        assert_eq!(decoded_copy_guard.expected_session_id, Some(None));

        let batch_guard = SendBatchRequest::from_preview(vec!["n1".to_string()], &pi_preview);
        let encoded_batch_guard =
            serde_json::to_value(&batch_guard).expect("serialize batch guard");
        assert_eq!(
            encoded_batch_guard,
            serde_json::json!({
                "ids": ["n1"],
                "expectedVersions": { "n1": "fedcba9876543210" },
                "expectedSessionId": "pi:abc",
                "expectedPayload": "Pi payload"
            })
        );
        let decoded_batch_guard: SendBatchRequest =
            serde_json::from_value(encoded_batch_guard).expect("decode batch guard");
        assert_eq!(decoded_batch_guard, batch_guard);

        let stale: StaleSendResponse = serde_json::from_value(serde_json::json!({
            "error": "Preview is stale; refresh preview before sending",
            "stale": true
        }))
        .expect("stale response");
        assert!(stale.stale);
    }
}
