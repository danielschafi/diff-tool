//! In-memory state for one inline draft. The caller owns I/O and reconciliation.

use crate::wire::{Anchor, NoteMode};

/// The captured review, range, text, and optional destination session.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftContent {
    pub review_id: String,
    pub anchor: Anchor,
    pub mode: NoteMode,
    pub body: String,
    pub session_id: Option<String>,
}

/// Identifies an attempt within one `DraftModel` instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveId(u64);

/// An owned snapshot for the caller to save without borrowing the model.
#[derive(Debug, PartialEq)]
pub struct SaveRequest {
    pub id: SaveId,
    pub content: DraftContent,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SaveState {
    #[default]
    Idle,
    Pending(SaveId),
    Ambiguous(SaveId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    /// The caller has confirmed that no write occurred.
    NotSaved,
    /// The write may have succeeded. A timeout is not evidence of failure.
    Ambiguous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftError {
    NoDraft,
    Hidden,
    MissingRevision,
    DiscardRequired,
    WrongReview,
    RevisionChanged,
    EmptyBody,
    SavePending,
    SaveAmbiguous,
    StaleSaveResult,
    SaveIdExhausted,
}

#[derive(Debug)]
struct Draft {
    content: DraftContent,
    visible: bool,
    save: SaveState,
}

impl Draft {
    fn is_dirty(&self) -> bool {
        !self.content.body.is_empty()
            || self.content.mode != NoteMode::Change
            || self.content.session_id.is_some()
    }

    fn require_idle(&self) -> Result<(), DraftError> {
        match self.save {
            SaveState::Idle => Ok(()),
            SaveState::Pending(_) => Err(DraftError::SavePending),
            SaveState::Ambiguous(_) => Err(DraftError::SaveAmbiguous),
        }
    }
}

/// Keep this model across source changes so an old result cannot match a new attempt.
#[derive(Debug, Default)]
pub struct DraftModel {
    draft: Option<Draft>,
    last_save_id: u64,
}

impl DraftModel {
    pub fn content(&self) -> Option<&DraftContent> {
        self.draft.as_ref().map(|draft| &draft.content)
    }

    pub fn is_visible(&self) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.visible)
    }

    pub fn is_dirty(&self) -> bool {
        self.draft.as_ref().is_some_and(Draft::is_dirty)
    }

    pub fn save_state(&self) -> SaveState {
        self.draft
            .as_ref()
            .map_or(SaveState::Idle, |draft| draft.save)
    }

    /// Open a selection, or reveal the existing draft for the same selection.
    /// The anchor must come from the selected revision and is never rewritten.
    pub fn open(&mut self, review_id: &str, anchor: Anchor) -> Result<(), DraftError> {
        if anchor.revision.as_deref().is_none_or(str::is_empty) {
            return Err(DraftError::MissingRevision);
        }
        if let Some(draft) = &mut self.draft
            && draft.content.review_id == review_id
            && draft.content.anchor == anchor
        {
            draft.visible = true;
            return Ok(());
        }
        self.leave_source()?;
        self.draft = Some(Draft {
            content: DraftContent {
                review_id: review_id.to_owned(),
                anchor,
                mode: NoteMode::Change,
                body: String::new(),
                session_id: None,
            },
            visible: true,
            save: SaveState::Idle,
        });
        Ok(())
    }

    /// Escape hides the composer without changing the draft or save state.
    pub fn hide(&mut self) {
        if let Some(draft) = &mut self.draft {
            draft.visible = false;
        }
    }

    /// Leave the current source only if no edits or unresolved save would be lost.
    pub fn leave_source(&mut self) -> Result<(), DraftError> {
        if let Some(draft) = &self.draft {
            draft.require_idle()?;
            if draft.is_dirty() {
                return Err(DraftError::DiscardRequired);
            }
        }
        self.draft = None;
        Ok(())
    }

    /// Call only after explicit discard. An unresolved save still needs reconciliation.
    pub fn discard(&mut self) -> Result<(), DraftError> {
        if let Some(draft) = &self.draft {
            draft.require_idle()?;
        }
        self.draft = None;
        Ok(())
    }

    pub fn set_body(&mut self, body: String) -> Result<(), DraftError> {
        self.editable()?.content.body = body;
        Ok(())
    }

    pub fn set_mode(&mut self, mode: NoteMode) -> Result<(), DraftError> {
        self.editable()?.content.mode = mode;
        Ok(())
    }

    pub fn set_session_id(&mut self, session_id: Option<String>) -> Result<(), DraftError> {
        self.editable()?.content.session_id = session_id;
        Ok(())
    }

    /// Start one save against the active review and revision. Never rebase a draft.
    pub fn begin_save(
        &mut self,
        active_review_id: &str,
        active_revision: &str,
    ) -> Result<SaveRequest, DraftError> {
        let last_save_id = self.last_save_id;
        let draft = self.editable()?;
        if draft.content.review_id != active_review_id {
            return Err(DraftError::WrongReview);
        }
        if draft.content.anchor.revision.as_deref() != Some(active_revision) {
            return Err(DraftError::RevisionChanged);
        }
        if draft.content.body.trim().is_empty() {
            return Err(DraftError::EmptyBody);
        }
        let next_id = last_save_id
            .checked_add(1)
            .ok_or(DraftError::SaveIdExhausted)?;
        let id = SaveId(next_id);
        let content = draft.content.clone();
        draft.save = SaveState::Pending(id);
        self.last_save_id = next_id;
        Ok(SaveRequest { id, content })
    }

    /// Apply a result only to its attempt. After ambiguity, resolve the same attempt.
    pub fn finish_save(&mut self, id: SaveId, outcome: SaveOutcome) -> Result<(), DraftError> {
        let draft = self.draft.as_mut().ok_or(DraftError::StaleSaveResult)?;
        match draft.save {
            SaveState::Pending(current) | SaveState::Ambiguous(current) if id == current => {}
            _ => return Err(DraftError::StaleSaveResult),
        }
        match outcome {
            SaveOutcome::Saved => self.draft = None,
            SaveOutcome::NotSaved => draft.save = SaveState::Idle,
            SaveOutcome::Ambiguous => draft.save = SaveState::Ambiguous(id),
        }
        Ok(())
    }

    fn editable(&mut self) -> Result<&mut Draft, DraftError> {
        let draft = self.draft.as_mut().ok_or(DraftError::NoDraft)?;
        draft.require_idle()?;
        if !draft.visible {
            return Err(DraftError::Hidden);
        }
        Ok(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::AnchorSide;

    fn anchor(revision: &str) -> Anchor {
        Anchor {
            path: "src/lib.rs".into(),
            old_line: Some(3),
            new_line: None,
            end_old_line: Some(5),
            end_new_line: None,
            side: Some(AnchorSide::Old),
            revision: Some(revision.into()),
            original_text: Some("α\nβ\nγ".into()),
            extra: [("futureField".into(), true.into())].into(),
        }
    }

    fn opened() -> DraftModel {
        let mut model = DraftModel::default();
        model.open("worktree", anchor("rev-1")).unwrap();
        model
    }

    fn with_text() -> DraftModel {
        let mut model = opened();
        model.set_body("  explain this 🦀\n".into()).unwrap();
        model
    }

    #[test]
    fn defaults_to_change_and_ask_is_explicit_and_dirty() {
        let mut model = opened();
        assert_eq!(model.content().unwrap().mode, NoteMode::Change);
        assert!(!model.is_dirty());
        model.set_mode(NoteMode::Ask).unwrap();
        assert_eq!(model.content().unwrap().mode, NoteMode::Ask);
        assert!(model.is_dirty());
        model.set_mode(NoteMode::Change).unwrap();
        assert!(!model.is_dirty());
        model.set_session_id(Some("session-a".into())).unwrap();
        assert!(model.is_dirty());
    }

    #[test]
    fn escape_and_reopen_preserve_text_range_mode_and_destination() {
        let mut model = with_text();
        model.set_mode(NoteMode::Ask).unwrap();
        model.set_session_id(Some("session-a".into())).unwrap();
        let expected = model.content().unwrap().clone();
        model.hide();
        assert!(!model.is_visible());
        assert!(model.is_dirty());
        assert_eq!(
            model.begin_save("worktree", "rev-1"),
            Err(DraftError::Hidden)
        );
        model.open("worktree", anchor("rev-1")).unwrap();
        assert!(model.is_visible());
        assert_eq!(model.content(), Some(&expected));
        assert_eq!(
            model.begin_save("worktree", "rev-1").unwrap().content,
            expected
        );
    }

    #[test]
    fn switching_source_or_range_requires_explicit_discard_even_when_hidden() {
        let mut model = with_text();
        model.hide();
        let expected = model.content().unwrap().clone();
        assert_eq!(model.leave_source(), Err(DraftError::DiscardRequired));
        assert_eq!(
            model.open("commit", anchor("rev-1")),
            Err(DraftError::DiscardRequired)
        );
        let mut other_range = anchor("rev-1");
        other_range.end_old_line = Some(4);
        assert_eq!(
            model.open("worktree", other_range),
            Err(DraftError::DiscardRequired)
        );
        assert_eq!(model.content(), Some(&expected));
        assert!(!model.is_visible());
        model.discard().unwrap();
        model.open("commit", anchor("rev-1")).unwrap();
        assert!(!model.is_dirty());
        model.leave_source().unwrap();
        assert!(model.content().is_none());
    }

    #[test]
    fn changed_review_or_revision_cannot_submit_or_retarget_the_draft() {
        let mut model = with_text();
        let expected = model.content().unwrap().clone();
        assert_eq!(
            model.begin_save("commit", "rev-1"),
            Err(DraftError::WrongReview)
        );
        assert_eq!(
            model.begin_save("worktree", "rev-2"),
            Err(DraftError::RevisionChanged)
        );
        assert_eq!(
            model.open("worktree", anchor("rev-2")),
            Err(DraftError::DiscardRequired)
        );
        assert_eq!(model.content(), Some(&expected));
        assert_eq!(model.save_state(), SaveState::Idle);
    }

    #[test]
    fn confirmed_failure_keeps_the_draft_and_old_results_cannot_clear_a_retry() {
        let mut model = with_text();
        let first = model.begin_save("worktree", "rev-1").unwrap();
        model.finish_save(first.id, SaveOutcome::NotSaved).unwrap();
        assert!(model.is_dirty());
        assert_eq!(model.content(), Some(&first.content));
        let retry = model.begin_save("worktree", "rev-1").unwrap();
        assert_ne!(retry.id, first.id);
        assert_eq!(retry.content, first.content);
        assert_eq!(
            model.finish_save(first.id, SaveOutcome::Saved),
            Err(DraftError::StaleSaveResult)
        );
        assert_eq!(model.save_state(), SaveState::Pending(retry.id));
        model.finish_save(retry.id, SaveOutcome::Saved).unwrap();
        assert!(model.content().is_none());
        assert!(!model.is_dirty());
        assert!(!model.is_visible());
    }

    #[test]
    fn duplicate_submit_is_blocked_while_pending_ambiguous_and_after_success() {
        let mut model = with_text();
        let request = model.begin_save("worktree", "rev-1").unwrap();
        assert_eq!(
            model.begin_save("worktree", "rev-1"),
            Err(DraftError::SavePending)
        );
        assert_eq!(model.discard(), Err(DraftError::SavePending));
        model.hide();
        model
            .finish_save(request.id, SaveOutcome::Ambiguous)
            .unwrap();
        model.open("worktree", anchor("rev-1")).unwrap();
        assert_eq!(model.save_state(), SaveState::Ambiguous(request.id));
        assert_eq!(
            model.begin_save("worktree", "rev-1"),
            Err(DraftError::SaveAmbiguous)
        );
        assert_eq!(model.leave_source(), Err(DraftError::SaveAmbiguous));
        assert_eq!(model.discard(), Err(DraftError::SaveAmbiguous));
        assert_eq!(
            model.set_body("new text".into()),
            Err(DraftError::SaveAmbiguous)
        );
        assert_eq!(model.content(), Some(&request.content));
        model.finish_save(request.id, SaveOutcome::Saved).unwrap();
        assert_eq!(
            model.begin_save("worktree", "rev-1"),
            Err(DraftError::NoDraft)
        );
        assert_eq!(
            model.finish_save(request.id, SaveOutcome::Saved),
            Err(DraftError::StaleSaveResult)
        );
    }

    #[test]
    fn whitespace_is_unsaved_text_but_not_a_submittable_body() {
        let mut model = opened();
        model.set_body(" \n\t".into()).unwrap();
        assert!(model.is_dirty());
        assert_eq!(
            model.begin_save("worktree", "rev-1"),
            Err(DraftError::EmptyBody)
        );
        assert_eq!(model.leave_source(), Err(DraftError::DiscardRequired));
    }
}
