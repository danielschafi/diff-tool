//! Read-only polling for one active review. The caller owns I/O and timers.
//! Call [`PollScheduler::complete`] only after the worker has stopped, even on cancellation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::wire::DiffSource;

/// An opaque local connection identity. Allocate a new ID on reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionId(pub u64);

/// The review identity shared by both poll resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollScope {
    /// An identity, not a URL or credential.
    pub connection: ConnectionId,
    /// The selected worktree identity.
    pub worktree: String,
    /// The selected session, if any.
    pub session: Option<String>,
    /// The active diff source.
    pub source: DiffSource,
    /// The stable comparison identity, not the changing diff revision.
    pub comparison: String,
    /// The caller's generation for the active review.
    pub generation: u64,
}

/// The only operations the scheduler can issue or retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadResource {
    /// Notes for the current comparison, including fixed comparisons.
    Notes,
    /// Changes to the live worktree diff.
    WorktreeDiff,
}

/// The full key captured when a read starts.
#[derive(Debug, PartialEq, Eq)]
pub struct ReadKey {
    /// The review identity at dispatch.
    pub scope: Arc<PollScope>,
    /// The resource being read.
    pub resource: ReadResource,
}

/// A dispatch token. Clones identify the same read, not just the same key.
#[derive(Clone, Debug)]
pub struct ReadRequest(Arc<ReadKey>);

impl ReadRequest {
    /// Returns the key to use for this read.
    pub fn key(&self) -> &ReadKey {
        &self.0
    }

    fn is_same_read(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The outcome of a read that has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    /// Reset the resource to its regular interval.
    Success,
    /// Back off this resource only.
    Failure,
}

/// Controls whether the caller may use a completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "apply only current completions"]
pub enum Completion {
    /// The result belongs to the active review and may be applied.
    Current,
    /// Discard the result, including errors.
    Stale,
}

/// Regular interval and maximum retry delay for one resource.
#[derive(Clone, Copy, Debug)]
pub struct PollCadence {
    interval: Duration,
    max_backoff: Duration,
}

impl PollCadence {
    /// Returns `None` for a zero interval or a cap below the interval.
    pub fn new(interval: Duration, max_backoff: Duration) -> Option<Self> {
        (!interval.is_zero() && max_backoff >= interval).then_some(Self {
            interval,
            max_backoff,
        })
    }
}

struct Flight {
    request: ReadRequest,
    cancel_requested: bool,
}

struct Lane {
    cadence: PollCadence,
    delay: Duration,
    due_at: Option<Instant>,
    flight: Option<Flight>,
}

impl Lane {
    fn new(cadence: PollCadence) -> Self {
        Self {
            cadence,
            delay: cadence.interval,
            due_at: None,
            flight: None,
        }
    }

    fn reschedule(&mut self, due_at: Option<Instant>) -> Option<ReadRequest> {
        self.delay = self.cadence.interval;
        self.due_at = due_at;
        let flight = self.flight.as_mut()?;
        if flight.cancel_requested {
            return None;
        }
        flight.cancel_requested = true;
        Some(flight.request.clone())
    }

    fn next_due(&self) -> Option<Instant> {
        if self.flight.is_some() {
            return None;
        }
        self.due_at
    }
}

/// Schedules at most one outstanding read per resource, even through review switches.
pub struct PollScheduler<C> {
    clock: C,
    scope: Option<Arc<PollScope>>,
    notes: Lane,
    worktree_diff: Lane,
}

impl<C: Fn() -> Instant> PollScheduler<C> {
    /// Creates an inactive scheduler with an injected monotonic clock.
    pub fn new(clock: C, notes: PollCadence, worktree_diff: PollCadence) -> Self {
        Self {
            clock,
            scope: None,
            notes: Lane::new(notes),
            worktree_diff: Lane::new(worktree_diff),
        }
    }

    /// Activates a review immediately, or disconnects with `None`.
    ///
    /// Cancel the returned reads. Report a confirmed abort as [`ReadOutcome::Failure`].
    /// Until a read stops, its resource stays occupied. Setting an equal scope does nothing.
    #[must_use = "cancel the returned reads"]
    pub fn set_scope(&mut self, scope: Option<PollScope>) -> Vec<ReadRequest> {
        if self.scope.as_deref() == scope.as_ref() {
            return Vec::new();
        }
        self.scope = scope.map(Arc::new);
        let now = (self.clock)();
        let notes_due = self.scope.as_ref().map(|_| now);
        let diff_due = self
            .scope
            .as_ref()
            .filter(|scope| matches!(scope.source, DiffSource::Worktree))
            .map(|_| now);

        [
            self.notes.reschedule(notes_due),
            self.worktree_diff.reschedule(diff_due),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Returns the next deadline, or `None` when disabled or occupied.
    pub fn next_due(&self, resource: ReadResource) -> Option<Instant> {
        match resource {
            ReadResource::Notes => self.notes.next_due(),
            ReadResource::WorktreeDiff => self.worktree_diff.next_due(),
        }
    }

    /// Reserves a read if its resource is due and idle.
    pub fn start_due(&mut self, resource: ReadResource) -> Option<ReadRequest> {
        if self.next_due(resource)? > (self.clock)() {
            return None;
        }
        let request = ReadRequest(Arc::new(ReadKey {
            scope: Arc::clone(self.scope.as_ref()?),
            resource,
        }));
        self.lane_mut(resource).flight = Some(Flight {
            request: request.clone(),
            cancel_requested: false,
        });
        Some(request)
    }

    /// Releases the slot for a stopped read and checks whether its result is current.
    ///
    /// A cancelled read never updates the new review's deadline or backoff.
    /// Current reads schedule from completion. Each failure doubles the delay up to
    /// the cap. An unrepresentable deadline leaves the resource unscheduled.
    pub fn complete(&mut self, request: &ReadRequest, outcome: ReadOutcome) -> Completion {
        let now = (self.clock)();
        let lane = self.lane_mut(request.key().resource);
        let Some(flight) = &lane.flight else {
            return Completion::Stale;
        };
        if !flight.request.is_same_read(request) {
            return Completion::Stale;
        }
        let cancelled = flight.cancel_requested;
        lane.flight = None;
        if cancelled {
            return Completion::Stale;
        }

        lane.delay = match outcome {
            ReadOutcome::Success => lane.cadence.interval,
            ReadOutcome::Failure => lane.delay.saturating_mul(2).min(lane.cadence.max_backoff),
        };
        lane.due_at = now.checked_add(lane.delay);
        Completion::Current
    }

    fn lane_mut(&mut self, resource: ReadResource) -> &mut Lane {
        match resource {
            ReadResource::Notes => &mut self.notes,
            ReadResource::WorktreeDiff => &mut self.worktree_diff,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ReadResource::{Notes, WorktreeDiff};
    use std::cell::Cell;

    fn seconds(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    fn scheduler(clock: &Cell<Instant>) -> PollScheduler<impl Fn() -> Instant + '_> {
        PollScheduler::new(
            || clock.get(),
            PollCadence::new(seconds(4), seconds(20)).unwrap(),
            PollCadence::new(seconds(5), seconds(30)).unwrap(),
        )
    }

    fn scope(source: DiffSource) -> PollScope {
        PollScope {
            connection: ConnectionId(1),
            worktree: "tree".into(),
            session: Some("pi:session".into()),
            source,
            comparison: "comparison".into(),
            generation: 1,
        }
    }

    #[test]
    fn cadence_rejects_zero_interval_and_cap_below_interval() {
        assert!(PollCadence::new(Duration::ZERO, seconds(1)).is_none());
        assert!(PollCadence::new(seconds(4), seconds(3)).is_none());
        assert!(PollCadence::new(seconds(4), seconds(4)).is_some());
    }

    #[test]
    fn stalled_worktree_does_not_block_notes_or_overlap_with_itself() {
        let start = Instant::now();
        let clock = Cell::new(start);
        let mut polls = scheduler(&clock);
        let active = scope(DiffSource::Worktree);
        assert!(polls.start_due(Notes).is_none());
        assert!(polls.set_scope(Some(active.clone())).is_empty());
        let diff = polls.start_due(WorktreeDiff).unwrap();
        let notes = polls.start_due(Notes).unwrap();
        assert_eq!(diff.key().scope.as_ref(), &active);
        assert_eq!(diff.key().resource, WorktreeDiff);
        assert_eq!(notes.key().resource, Notes);
        assert!(polls.start_due(Notes).is_none());
        assert_eq!(
            polls.complete(&notes, ReadOutcome::Success),
            Completion::Current
        );

        clock.set(start + seconds(3));
        assert!(polls.start_due(Notes).is_none());
        clock.set(start + seconds(4));
        assert!(polls.start_due(Notes).is_some());
        clock.set(start + seconds(60));
        assert!(polls.start_due(WorktreeDiff).is_none());
        assert!(polls.start_due(Notes).is_none());
        assert_eq!(
            polls.complete(&diff, ReadOutcome::Success),
            Completion::Current
        );
        assert_eq!(polls.next_due(WorktreeDiff), Some(start + seconds(65)));
    }

    #[test]
    fn notes_backoff_is_capped_and_success_restores_its_interval() {
        let start = Instant::now();
        let clock = Cell::new(start);
        let mut polls = scheduler(&clock);
        assert!(
            polls
                .set_scope(Some(scope(DiffSource::Worktree)))
                .is_empty()
        );

        for (at, due) in [(0, 8), (8, 24), (24, 44), (44, 64)] {
            clock.set(start + seconds(at));
            let notes = polls.start_due(Notes).unwrap();
            assert_eq!(
                polls.complete(&notes, ReadOutcome::Failure),
                Completion::Current
            );
            assert_eq!(polls.next_due(Notes), Some(start + seconds(due)));
            clock.set(start + seconds(due - 1));
            assert!(polls.start_due(Notes).is_none());
            let diff = polls.start_due(WorktreeDiff).unwrap();
            assert_eq!(
                polls.complete(&diff, ReadOutcome::Success),
                Completion::Current
            );
            assert_eq!(polls.next_due(WorktreeDiff), Some(start + seconds(due + 4)));
        }

        clock.set(start + seconds(64));
        let notes = polls.start_due(Notes).unwrap();
        assert_eq!(
            polls.complete(&notes, ReadOutcome::Success),
            Completion::Current
        );
        assert_eq!(polls.next_due(Notes), Some(start + seconds(68)));
        clock.set(start + seconds(68));
        let notes = polls.start_due(Notes).unwrap();
        assert_eq!(
            polls.complete(&notes, ReadOutcome::Failure),
            Completion::Current
        );
        assert_eq!(polls.next_due(Notes), Some(start + seconds(76)));
    }

    #[test]
    fn worktree_backoff_and_recovery_do_not_delay_notes() {
        let start = Instant::now();
        let clock = Cell::new(start);
        let mut polls = scheduler(&clock);
        assert!(
            polls
                .set_scope(Some(scope(DiffSource::Worktree)))
                .is_empty()
        );
        let diff = polls.start_due(WorktreeDiff).unwrap();
        let notes = polls.start_due(Notes).unwrap();
        assert_eq!(
            polls.complete(&diff, ReadOutcome::Failure),
            Completion::Current
        );
        assert_eq!(
            polls.complete(&notes, ReadOutcome::Success),
            Completion::Current
        );

        clock.set(start + seconds(4));
        assert!(polls.start_due(Notes).is_some());
        assert!(polls.start_due(WorktreeDiff).is_none());
        assert_eq!(polls.next_due(WorktreeDiff), Some(start + seconds(10)));

        for (at, due) in [(10, 30), (30, 60), (60, 90)] {
            clock.set(start + seconds(at));
            let diff = polls.start_due(WorktreeDiff).unwrap();
            assert_eq!(
                polls.complete(&diff, ReadOutcome::Failure),
                Completion::Current
            );
            assert_eq!(polls.next_due(WorktreeDiff), Some(start + seconds(due)));
        }
        clock.set(start + seconds(90));
        let diff = polls.start_due(WorktreeDiff).unwrap();
        assert_eq!(
            polls.complete(&diff, ReadOutcome::Success),
            Completion::Current
        );
        assert_eq!(polls.next_due(WorktreeDiff), Some(start + seconds(95)));
    }

    #[test]
    fn fixed_refs_and_turns_keep_polling_notes_but_never_poll_the_diff() {
        let start = Instant::now();
        let clock = Cell::new(start);
        for source in [DiffSource::Commit, DiffSource::Branch, DiffSource::Turn] {
            let mut polls = scheduler(&clock);
            assert!(polls.set_scope(Some(scope(source))).is_empty());
            assert!(polls.start_due(Notes).is_some());
            assert_eq!(polls.next_due(WorktreeDiff), None);
            assert!(polls.start_due(WorktreeDiff).is_none());
        }
    }

    #[test]
    fn changing_any_scope_field_invalidates_outstanding_reads() {
        let original = scope(DiffSource::Worktree);
        let changed = [
            PollScope {
                connection: ConnectionId(2),
                ..original.clone()
            },
            PollScope {
                worktree: "other".into(),
                ..original.clone()
            },
            PollScope {
                session: None,
                ..original.clone()
            },
            PollScope {
                source: DiffSource::Turn,
                ..original.clone()
            },
            PollScope {
                comparison: "other".into(),
                ..original.clone()
            },
            PollScope {
                generation: 2,
                ..original.clone()
            },
        ];
        let start = Instant::now();
        let clock = Cell::new(start);
        for next in changed {
            let mut polls = scheduler(&clock);
            assert!(polls.set_scope(Some(original.clone())).is_empty());
            let old_notes = polls.start_due(Notes).unwrap();
            let old_diff = polls.start_due(WorktreeDiff).unwrap();
            assert!(polls.set_scope(Some(original.clone())).is_empty());

            let cancelled = polls.set_scope(Some(next.clone()));
            assert_eq!(cancelled.len(), 2);
            assert!(cancelled[0].is_same_read(&old_notes));
            assert!(cancelled[1].is_same_read(&old_diff));
            assert!(polls.start_due(Notes).is_none());
            assert!(polls.start_due(WorktreeDiff).is_none());
            assert_eq!(
                polls.complete(&old_notes, ReadOutcome::Failure),
                Completion::Stale
            );

            let notes = polls.start_due(Notes).unwrap();
            assert_eq!(notes.key().scope.as_ref(), &next);
            assert_eq!(
                polls.complete(&old_notes, ReadOutcome::Success),
                Completion::Stale
            );
            assert!(polls.start_due(Notes).is_none());
            assert_eq!(
                polls.complete(&notes, ReadOutcome::Failure),
                Completion::Current
            );
            assert_eq!(polls.next_due(Notes), Some(start + seconds(8)));
            assert_eq!(
                polls.complete(&old_diff, ReadOutcome::Success),
                Completion::Stale
            );
            assert_eq!(
                polls.start_due(WorktreeDiff).is_some(),
                next.source == DiffSource::Worktree
            );
        }
    }

    #[test]
    fn disconnect_then_reopen_does_not_accept_an_old_read_with_the_same_key() {
        let clock = Cell::new(Instant::now());
        let mut polls = scheduler(&clock);
        let active = scope(DiffSource::Worktree);
        assert!(polls.set_scope(Some(active.clone())).is_empty());
        let old = polls.start_due(Notes).unwrap();
        let cancelled = polls.set_scope(None);
        assert_eq!(cancelled.len(), 1);
        assert!(cancelled[0].is_same_read(&old));
        assert!(polls.start_due(WorktreeDiff).is_none());
        assert!(polls.set_scope(Some(active)).is_empty());
        assert!(polls.start_due(Notes).is_none());

        assert_eq!(
            polls.complete(&old, ReadOutcome::Success),
            Completion::Stale
        );
        let current = polls.start_due(Notes).unwrap();
        assert_eq!(old.key(), current.key());
        assert_eq!(
            polls.complete(&old, ReadOutcome::Success),
            Completion::Stale
        );
        assert_eq!(
            polls.complete(&current, ReadOutcome::Success),
            Completion::Current
        );
    }
}
