//! Hash-chained journal events, appended one per line to a run's journal
//! file under the state directory, so a checkpoint runner can later replay
//! what happened without trusting wall-clock time.

mod event;
mod hash;
mod index;
mod projection;
mod reader;
mod schema;

pub use event::{
    Actor, ActorKind, Attention, BlockedCause, Change, CheckResult, CheckpointComplete, Cost,
    DoctorRound, Event, EventDraft, EvidenceGrade, Finding, Payload, Review, ReviewAnswer,
    ReviewDecision, RunComplete, RunOutcome, RunStarted, Severity, StateChange, Verification,
    WorkItemState, SCHEMA_VERSION,
};
use hash::genesis_hash;
pub(crate) use hash::sha256_hex;
pub use hash::{event_hash, HashInput};
pub use index::{all_work_items, record_run, runs_for_work_item};
pub use projection::{
    attention, recap_text, recap_text_with_cause, run_events, run_lines, state_name, work_view,
    AttentionItem, JobView, RecapLine, WorkView,
};
pub use reader::{read_run, ReadError, RunJournal};
pub use schema::validate as validate_event;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Reads `OSF_STATE_DIR`; otherwise `<home>/.osf/state`, where home comes
/// from `USERPROFILE` on Windows and `HOME` elsewhere. Neither being set is
/// an error, never a silent default.
///
/// # Errors
/// Returns an error when `OSF_STATE_DIR` is unset and the platform's home
/// variable is also unset.
pub fn state_dir() -> Result<PathBuf, String> {
    if let Ok(dir) = std::env::var("OSF_STATE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var(home_var).map_err(|_| {
        format!("cannot find the state directory: neither OSF_STATE_DIR nor {home_var} is set")
    })?;
    Ok(PathBuf::from(home).join(".osf").join("state"))
}

// Windows device names that name a device rather than a file.
const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Refuses a run id that is not a safe single path component. Accepts only
/// the characters `A-Z`, `a-z`, `0-9`, `.`, `_` and `-`; refuses an empty id,
/// one carrying a path separator or `..`, one starting or ending with `.`,
/// and a Windows reserved device name such as `CON`.
pub(super) fn validate_run_id(run: &str) -> Result<(), String> {
    if run.is_empty() {
        return Err("run id must not be empty".to_string());
    }
    if run.contains('/') || run.contains('\\') {
        return Err(format!("run id '{run}' must not contain a path separator"));
    }
    if run.contains("..") {
        return Err(format!("run id '{run}' must not contain '..'"));
    }
    if let Some(c) = run
        .chars()
        .find(|c| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "run id '{run}' must not contain '{c}' (use only letters, digits, '.', '_' and '-')"
        ));
    }
    if run.starts_with('.') {
        return Err(format!("run id '{run}' must not start with '.'"));
    }
    if run.ends_with('.') {
        return Err(format!("run id '{run}' must not end with '.'"));
    }
    let stem = run.split('.').next().unwrap_or(run);
    if RESERVED_DEVICE_NAMES
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
    {
        return Err(format!(
            "run id '{run}' is a reserved device name on Windows"
        ));
    }
    Ok(())
}

/// A run's hash-chained event log, appended to
/// `<state_dir>/runs/<run>.jsonl`.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    state_dir: PathBuf,
    run: String,
    work_item: Option<String>,
    change: Option<Change>,
    last_hash: String,
    index_recorded: bool,
    run_complete: bool,
    _lock: Option<index::IndexLock>,
}

impl Journal {
    /// Opens the journal file for `run` under `state_dir`, creating the
    /// `runs` directory if needed. Each run is its own hash chain starting
    /// from genesis, so a run whose journal file already holds events is
    /// refused rather than resumed: resuming would let two processes
    /// interleave one chain, and a real caller only ever reuses a run id by
    /// mistake.
    ///
    /// # Errors
    /// Returns an error when `run` is not a safe single path component, when
    /// the `runs` directory cannot be created, or when the journal file
    /// cannot be inspected. Returns an error naming the file when it already
    /// holds events.
    pub fn open(state_dir: &Path, run: &str) -> Result<Journal, String> {
        validate_run_id(run)?;
        let runs_dir = state_dir.join("runs");
        std::fs::create_dir_all(&runs_dir).map_err(|e| {
            format!(
                "cannot create the journal runs directory {}: {e}",
                runs_dir.display()
            )
        })?;
        let path = runs_dir.join(format!("{run}.jsonl"));
        let locks_dir = state_dir.join("locks");
        std::fs::create_dir_all(&locks_dir).map_err(|e| {
            format!(
                "cannot create the journal locks directory {}: {e}",
                locks_dir.display()
            )
        })?;
        let lock = index::take_lock(&locks_dir.join(format!("{run}.jsonl")), index::LOCK_WAIT)?;
        let has_events = match std::fs::metadata(&path) {
            Ok(meta) => meta.len() > 0,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                return Err(format!(
                    "cannot check the journal file {}: {e}",
                    path.display()
                ))
            }
        };
        if has_events {
            return Err(format!(
                "cannot open run '{run}': {} already has events; each run must use a unique id",
                path.display()
            ));
        }
        Ok(Journal {
            path,
            state_dir: state_dir.to_path_buf(),
            run: run.to_string(),
            work_item: None,
            change: None,
            last_hash: genesis_hash(),
            index_recorded: false,
            run_complete: false,
            _lock: Some(lock),
        })
    }

    /// Opens an existing run's journal for one more append. Takes the same
    /// per-run lock as [`Journal::open`], reads and validates the chain, and
    /// refuses a missing run, an empty run, or a run that already completed.
    /// The events appended through this handle carry the last event's work
    /// item and change.
    ///
    /// # Errors
    /// Returns an error when `run` is not a safe single path component, when
    /// the lock cannot be taken, when the run is missing or empty, when the
    /// chain is invalid, or when the run is already complete.
    pub fn open_append(state_dir: &Path, run: &str) -> Result<Journal, String> {
        validate_run_id(run)?;
        let path = state_dir.join("runs").join(format!("{run}.jsonl"));
        if !path.is_file() {
            return Err(format!(
                "cannot open run '{run}': {} does not exist",
                path.display()
            ));
        }
        let locks_dir = state_dir.join("locks");
        std::fs::create_dir_all(&locks_dir).map_err(|e| {
            format!(
                "cannot create the journal locks directory {}: {e}",
                locks_dir.display()
            )
        })?;
        let lock = index::take_lock(&locks_dir.join(format!("{run}.jsonl")), index::LOCK_WAIT)?;
        let existing =
            read_run(state_dir, run).map_err(|e| format!("cannot open run '{run}': {e}"))?;
        if existing.complete {
            return Err(format!(
                "cannot open run '{run}': the run is already complete"
            ));
        }
        let Some(last) = existing.events.last() else {
            return Err(format!("cannot open run '{run}': the run has no events"));
        };
        Ok(Journal {
            path,
            state_dir: state_dir.to_path_buf(),
            run: run.to_string(),
            work_item: last.work_item.clone(),
            change: last.change.clone(),
            last_hash: existing.head_hash,
            index_recorded: false,
            run_complete: false,
            _lock: Some(lock),
        })
    }

    /// The hash of the last event in this run, which a run-complete event must
    /// name.
    #[must_use]
    pub fn head_hash(&self) -> &str {
        &self.last_hash
    }

    /// Sets the provider-qualified work item every appended event carries.
    #[must_use]
    pub fn with_work_item(mut self, work_item: String) -> Self {
        self.work_item = Some(work_item);
        self
    }

    /// Sets the change every appended event carries.
    #[must_use]
    pub fn with_change(mut self, change: Change) -> Self {
        self.change = Some(change);
        self
    }

    /// Appends one event with no cost, using `actor` at `timestamp_ms`.
    ///
    /// # Errors
    /// Returns an error when the event is invalid, cannot be serialised, or
    /// the journal file cannot be opened or written to.
    pub fn append(
        &mut self,
        actor: &Actor,
        timestamp_ms: u64,
        payload: Payload,
    ) -> Result<Event, String> {
        self.append_draft(EventDraft {
            actor: actor.clone(),
            timestamp_ms,
            cost: None,
            payload,
        })
    }

    /// Validates the draft's event against the schema, appends it as one
    /// JSON line with a trailing newline, and returns the event that was
    /// written. The event carries this journal's run, work item and change.
    /// A run-complete event must name the journal's current head hash. An
    /// invalid event writes no byte and leaves the chain's head unchanged.
    /// Once a run-complete event is accepted, no later event is accepted.
    ///
    /// # Errors
    /// Returns an error when the run is already complete, when the event is
    /// invalid, cannot be serialised, or the journal file cannot be opened or
    /// written to.
    pub fn append_draft(&mut self, draft: EventDraft) -> Result<Event, String> {
        if self.run_complete {
            return Err("invalid journal event: the run is already complete".to_string());
        }
        let hash = event_hash(&HashInput {
            prev_hash: &self.last_hash,
            payload: &draft.payload,
            work_item: self.work_item.as_deref(),
            change: self.change.as_ref(),
            actor: &draft.actor,
            cost: draft.cost.as_ref(),
        });
        let event = Event {
            schema_version: SCHEMA_VERSION,
            run: self.run.clone(),
            work_item: self.work_item.clone(),
            change: self.change.clone(),
            actor: draft.actor,
            timestamp_ms: draft.timestamp_ms,
            cost: draft.cost,
            payload: draft.payload,
            prev_hash: self.last_hash.clone(),
            hash: hash.clone(),
        };
        let value = serde_json::to_value(&event)
            .map_err(|e| format!("cannot serialise journal event: {e}"))?;
        let mut reasons = match schema::validate(&value) {
            Ok(()) => Vec::new(),
            Err(reasons) => reasons,
        };
        if let Payload::RunComplete(complete) = &event.payload {
            if complete.head_hash != self.last_hash {
                reasons.push(format!(
                    "run-complete head_hash {} does not match the journal head {}",
                    complete.head_hash, self.last_hash
                ));
            }
        }
        if !reasons.is_empty() {
            return Err(format!("invalid journal event: {}", reasons.join("; ")));
        }
        // The first accepted event records the run in its work item's index before any line is written.
        if !self.index_recorded {
            if let Some(work_item) = self.work_item.as_deref() {
                index::record_run(&self.state_dir, work_item, &self.run)?;
                self.index_recorded = true;
            }
        }
        let line = serde_json::to_string(&event)
            .map_err(|e| format!("cannot serialise journal event: {e}"))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("cannot open journal file {}: {e}", self.path.display()))?;
        writeln!(file, "{line}")
            .map_err(|e| format!("cannot write to journal file {}: {e}", self.path.display()))?;
        self.last_hash = hash;
        if matches!(&event.payload, Payload::RunComplete(_)) {
            self.run_complete = true;
        }
        Ok(event)
    }
}

/// Starts `run` under `state_dir` with a run-started event.
///
/// # Errors
/// Returns an error when the journal cannot be opened or the event cannot be
/// appended.
pub fn start_run(
    state_dir: &Path,
    run: &str,
    work_item: &str,
    actor: &Actor,
    title: Option<String>,
    repository: Option<String>,
) -> Result<Event, String> {
    let mut journal = Journal::open(state_dir, run)?.with_work_item(work_item.to_string());
    journal.append(
        actor,
        now_ms(),
        Payload::RunStarted(RunStarted {
            title,
            repository,
            retry_of: None,
            transcript: None,
        }),
    )
}

/// Completes `run` under `state_dir`, naming the journal's current head.
///
/// # Errors
/// Returns an error when the run is missing, empty, already complete, or the
/// event cannot be appended.
pub fn complete_run(
    state_dir: &Path,
    run: &str,
    outcome: RunOutcome,
    summary: &str,
) -> Result<Event, String> {
    complete_run_with_cause(state_dir, run, outcome, summary, None)
}

/// Complete a run, recording a blocked cause before the run-complete event
/// when one is supplied. The cause then comes from the journal, not from a
/// separate recap flag.
///
/// # Errors
/// Returns an error when the journal cannot be opened or appended.
pub fn complete_run_with_cause(
    state_dir: &Path,
    run: &str,
    outcome: RunOutcome,
    summary: &str,
    cause: Option<BlockedCause>,
) -> Result<Event, String> {
    let mut journal = Journal::open_append(state_dir, run)?;
    if let Some(cause) = cause {
        journal.append(
            &Actor::system("osf"),
            now_ms(),
            Payload::StateChange(StateChange {
                from: None,
                to: WorkItemState::Blocked,
                cause: Some(cause),
            }),
        )?;
    }
    let head = journal.head_hash().to_string();
    journal.append(
        &Actor::system("osf"),
        now_ms(),
        Payload::RunComplete(RunComplete {
            outcome,
            head_hash: head,
            summary: summary.to_string(),
            grade: EvidenceGrade::Reported,
            transcript_hash: None,
        }),
    )
}

/// The current wall-clock time in whole milliseconds.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn actor() -> Actor {
        Actor::system("osf")
    }

    fn verification(check: &str) -> Payload {
        Payload::Verification(Verification {
            check: check.into(),
            check_type: None,
            slot: Some("lint".into()),
            checkpoint: "pre-commit".into(),
            result: CheckResult::Passed,
            duration_ms: 12,
            cache: Some("miss".into()),
            findings: 0,
            summary: None,
            grade: EvidenceGrade::Observed,
            reason: None,
        })
    }

    #[test]
    fn two_runs_with_the_same_events_have_the_same_head_hash_whatever_the_time() {
        let a_dir = TempDir::new("osf-journal-a");
        let b_dir = TempDir::new("osf-journal-b");
        let mut a = Journal::open(&a_dir, "run-1").expect("open");
        let mut b = Journal::open(&b_dir, "run-1").expect("open");
        a.append(&actor(), 1, verification("scan")).expect("append");
        let ha = a
            .append(&actor(), 2, verification("fmt"))
            .expect("append")
            .hash;
        b.append(&actor(), 900, verification("scan"))
            .expect("append");
        let hb = b
            .append(&actor(), 901, verification("fmt"))
            .expect("append")
            .hash;
        assert_eq!(ha, hb);
    }

    /// `checkpoint.rs` builds a run id from the checkpoint label, the
    /// wall-clock start time and the process id, so two runs of the same
    /// unchanged checkpoint never share one: the run id being left out of
    /// [`event_hash`] is what lets identical events still hash alike.
    #[test]
    fn two_runs_with_different_run_ids_have_the_same_head_hash() {
        let a_dir = TempDir::new("osf-journal-run-id-a");
        let b_dir = TempDir::new("osf-journal-run-id-b");
        let mut a = Journal::open(&a_dir, "pre-push-1000-111").expect("open");
        let mut b = Journal::open(&b_dir, "pre-push-2000-222").expect("open");
        a.append(&actor(), 1, verification("scan")).expect("append");
        let ha = a
            .append(&actor(), 2, verification("fmt"))
            .expect("append")
            .hash;
        b.append(&actor(), 900, verification("scan"))
            .expect("append");
        let hb = b
            .append(&actor(), 901, verification("fmt"))
            .expect("append")
            .hash;
        assert_eq!(ha, hb);
    }
    /// The same event at a different wall-clock time hashes the same, since
    /// decision 0005 excludes `timestamp_ms` from the digest.
    #[test]
    fn the_same_event_at_a_different_timestamp_hashes_the_same() {
        let a_dir = TempDir::new("osf-journal-time-a");
        let b_dir = TempDir::new("osf-journal-time-b");
        let mut a = Journal::open(&a_dir, "run-1").expect("open");
        let mut b = Journal::open(&b_dir, "run-1").expect("open");
        let ha = a
            .append(&actor(), 1, verification("scan"))
            .expect("append")
            .hash;
        let hb = b
            .append(&actor(), 9_999_999, verification("scan"))
            .expect("append")
            .hash;
        assert_eq!(ha, hb);
    }

    #[test]
    fn each_event_carries_the_hash_of_the_one_before() {
        let dir = TempDir::new("osf-journal-chain");
        let mut j = Journal::open(&dir, "run-2").expect("open");
        let first = j.append(&actor(), 1, verification("scan")).expect("append");
        let second = j.append(&actor(), 2, verification("fmt")).expect("append");
        assert_eq!(first.prev_hash, "0".repeat(64));
        assert_eq!(second.prev_hash, first.hash);
        let text = std::fs::read_to_string(dir.join("runs/run-2.jsonl")).expect("file");
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn work_item_and_change_are_carried_into_every_event() {
        let dir = TempDir::new("osf-journal-work-item");
        let change = Change {
            branch: "main".into(),
            commit: "abc123".into(),
        };
        let mut j = Journal::open(&dir, "run-3")
            .expect("open")
            .with_work_item("github:open-software-factory/example#1".to_string())
            .with_change(change.clone());
        let event = j.append(&actor(), 1, verification("scan")).expect("append");
        assert_eq!(
            event.work_item.as_deref(),
            Some("github:open-software-factory/example#1")
        );
        assert_eq!(event.change, Some(change));
    }

    #[test]
    fn append_draft_records_the_cost_it_is_given() {
        let dir = TempDir::new("osf-journal-draft");
        let mut j = Journal::open(&dir, "run-4").expect("open");
        let cost = Cost {
            usd_micros: Some(7),
            input_tokens: Some(11),
            output_tokens: None,
        };
        let event = j
            .append_draft(EventDraft {
                actor: actor(),
                timestamp_ms: 5,
                cost: Some(cost.clone()),
                payload: verification("scan"),
            })
            .expect("append draft");
        assert_eq!(event.cost, Some(cost));
    }

    #[test]
    fn an_unwritable_state_dir_is_an_error() {
        let base = TempDir::new("osf-journal-blocked");
        let file = base.join("not-a-dir");
        std::fs::write(&file, "x").expect("file");
        assert!(Journal::open(&file, "run-3").is_err());
    }

    #[test]
    fn opening_a_run_that_already_has_events_is_an_error() {
        let dir = TempDir::new("osf-journal-existing");
        {
            let mut j = Journal::open(&dir, "run-4").expect("open");
            j.append(&actor(), 1, verification("scan")).expect("append");
        }
        let err = Journal::open(&dir, "run-4").expect_err("run already has events");
        assert!(err.contains("run-4.jsonl"), "{err}");
    }

    #[test]
    fn an_existing_empty_journal_file_opens_fine() {
        let dir = TempDir::new("osf-journal-empty");
        let runs_dir = dir.join("runs");
        std::fs::create_dir_all(&runs_dir).expect("runs dir");
        std::fs::write(runs_dir.join("run-5.jsonl"), "").expect("empty file");
        Journal::open(&dir, "run-5").expect("open");
    }

    /// A validator built in the test directly from the schema file, never
    /// through `schema::validate`.
    fn test_validator() -> jsonschema::Validator {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("journal/event.schema.json")).expect("schema JSON");
        jsonschema::validator_for(&schema).expect("schema compiles")
    }

    fn draft(payload: Payload) -> EventDraft {
        EventDraft {
            actor: actor(),
            timestamp_ms: 1,
            cost: None,
            payload,
        }
    }

    fn finding(grade: EvidenceGrade, verified_by: Option<&str>) -> Payload {
        Payload::Finding(Finding {
            rule: "example-rule".into(),
            severity: Severity::Warning,
            action: "fix".into(),
            path: Some("src/lib.rs".into()),
            line: Some(3),
            column: None,
            message: "something to fix".into(),
            grade,
            verified_by: verified_by.map(str::to_string),
        })
    }

    fn run_complete(head_hash: String) -> Payload {
        Payload::RunComplete(RunComplete {
            outcome: RunOutcome::Completed,
            head_hash,
            summary: "all checks passed".into(),
            grade: EvidenceGrade::Derived,
            transcript_hash: None,
        })
    }

    fn review_answer() -> Payload {
        Payload::ReviewAnswer(ReviewAnswer {
            round: 1,
            lens: "correctness".into(),
            reviewer: "reviewer".into(),
            family: "test-family".into(),
            model: None,
            result: "answered".into(),
            scores: std::collections::BTreeMap::from([("quality".to_string(), 1.0)]),
            findings_kept: 1,
            findings_dropped: 0,
            transcript: None,
            reason: None,
            grade: "reported".into(),
        })
    }

    fn review_decision() -> Payload {
        Payload::ReviewDecision(ReviewDecision {
            verdict: "approve".into(),
            lenses: vec![("correctness".to_string(), "answered".to_string())],
            score: Some(1.0),
            threshold: Some(0.5),
            builder_families: vec!["test-family".to_string()],
            grade: "reported".into(),
        })
    }

    /// Writes one of each event type through the writer, run-complete last.
    fn write_ten_events(j: &mut Journal) -> Vec<Event> {
        let mut events = vec![j
            .append_draft(draft(Payload::RunStarted(RunStarted {
                title: Some("Ship the fix".into()),
                repository: Some("github:open-software-factory/example".into()),
                retry_of: None,
                transcript: Some("runs/run-1/transcript.jsonl".into()),
            })))
            .expect("run-started")];
        for payload in [
            verification("scan"),
            Payload::Review(Review {
                round: 1,
                scope: "the change".into(),
                findings: 0,
                summary: "looked at the diff".into(),
                grade: EvidenceGrade::Derived,
            }),
            finding(EvidenceGrade::Observed, Some("osf:lint")),
            Payload::StateChange(StateChange {
                from: Some(WorkItemState::Ready),
                to: WorkItemState::InProgress,
                cause: None,
            }),
            Payload::Attention(Attention {
                cause: "human".into(),
                summary: "needs a person".into(),
                grade: EvidenceGrade::Unverified,
            }),
            Payload::CheckpointComplete(CheckpointComplete {
                checkpoint: "pre-push".into(),
                commit: Some("abc123".into()),
                result: CheckResult::Passed,
                checks: 3,
                slots: std::collections::BTreeMap::from([(
                    "lint".to_string(),
                    CheckResult::Passed,
                )]),
            }),
            review_answer(),
            review_decision(),
        ] {
            events.push(j.append_draft(draft(payload)).expect("append"));
        }
        let head = events.last().expect("at least one event").hash.clone();
        events.push(
            j.append_draft(draft(run_complete(head)))
                .expect("run-complete"),
        );
        events
    }

    #[test]
    fn a_second_writer_on_one_fresh_run_is_refused() {
        let dir = TempDir::new("osf-journal-run-lock");
        let mut first = Journal::open(&dir, "run-lock").expect("the first writer");
        first
            .append(
                &actor(),
                1,
                finding(EvidenceGrade::Observed, Some("osf:lint")),
            )
            .expect("the first event");
        let second_dir = dir.to_path_buf();
        let second = std::thread::spawn(move || Journal::open(&second_dir, "run-lock"));
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(first);
        let error = second
            .join()
            .expect("the second writer joins")
            .expect_err("the second writer is refused");
        assert!(error.contains("already has events"), "{error}");
        let journal = super::read_run(&dir, "run-lock").expect("the journal reads");
        assert_eq!(journal.events.len(), 1);
    }

    #[test]
    fn the_writer_accepts_every_event_type_and_each_line_validates() {
        let dir = TempDir::new("osf-journal-ten-types");
        let mut j = Journal::open(&dir, "run-8").expect("open");
        let events = write_ten_events(&mut j);
        assert_eq!(events.len(), 10);
        let text = std::fs::read_to_string(dir.join("runs/run-8.jsonl")).expect("file");
        let validator = test_validator();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 10);
        for line in lines {
            let value: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
            assert!(validator.is_valid(&value), "{line}");
        }
    }

    /// Recomputes the chain from the reader's events and a hand-built genesis,
    /// and validates every written line directly from the schema file.
    #[test]
    fn the_reader_reproduces_the_written_chain_and_every_line_validates() {
        let dir = TempDir::new("osf-journal-replay");
        let mut j = Journal::open(&dir, "run-replay").expect("open");
        let written = write_ten_events(&mut j);
        let journal = super::read_run(&dir, "run-replay").expect("read");
        assert_eq!(journal.events, written);
        let validator = test_validator();
        let text = std::fs::read_to_string(dir.join("runs/run-replay.jsonl")).expect("file");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), journal.events.len());
        let mut head = "0".repeat(64);
        for (line, event) in lines.iter().zip(&journal.events) {
            let value: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
            assert!(validator.is_valid(&value), "{line}");
            assert_eq!(event.prev_hash, head, "{line}");
            let recomputed = event_hash(&HashInput {
                prev_hash: &head,
                payload: &event.payload,
                work_item: event.work_item.as_deref(),
                change: event.change.as_ref(),
                actor: &event.actor,
                cost: event.cost.as_ref(),
            });
            assert_eq!(event.hash, recomputed, "{line}");
            head = recomputed;
        }
        assert_eq!(journal.head_hash, head);
    }

    #[test]
    fn a_finding_with_a_reported_grade_and_verified_by_is_refused() {
        let dir = TempDir::new("osf-journal-finding-reported");
        let mut j = Journal::open(&dir, "run-finding").expect("open");
        let err = j
            .append_draft(draft(finding(EvidenceGrade::Reported, Some("osf:lint"))))
            .expect_err("reported evidence may not claim verification");
        assert!(err.contains("verified_by"), "{err}");
    }

    #[test]
    fn a_finding_with_an_observed_grade_and_verified_by_is_accepted() {
        let dir = TempDir::new("osf-journal-finding-observed");
        let mut j = Journal::open(&dir, "run-finding").expect("open");
        j.append_draft(draft(finding(EvidenceGrade::Observed, Some("osf:lint"))))
            .expect("observed evidence may name its verifier");
    }

    /// Free text may be empty even though identifiers may not.
    #[test]
    fn the_writer_accepts_empty_free_text() {
        let dir = TempDir::new("osf-journal-empty-text");
        let mut j = Journal::open(&dir, "run-empty-text").expect("open");
        let empty_text = match verification("scan") {
            Payload::Verification(v) => Payload::Verification(Verification {
                summary: Some(String::new()),
                reason: Some(String::new()),
                ..v
            }),
            other => other,
        };
        j.append(&actor(), 1, empty_text)
            .expect("an empty reason and summary");
        let empty_message = match finding(EvidenceGrade::Observed, None) {
            Payload::Finding(f) => Payload::Finding(Finding {
                message: String::new(),
                ..f
            }),
            other => other,
        };
        j.append(&actor(), 2, empty_message)
            .expect("an empty finding message");
    }

    #[test]
    fn a_state_change_to_blocked_requires_a_cause() {
        let dir = TempDir::new("osf-journal-blocked-no-cause");
        let mut j = Journal::open(&dir, "run-state").expect("open");
        let err = j
            .append_draft(draft(Payload::StateChange(StateChange {
                from: Some(WorkItemState::InProgress),
                to: WorkItemState::Blocked,
                cause: None,
            })))
            .expect_err("blocked without a cause");
        assert!(err.contains("cause"), "{err}");
        j.append_draft(draft(Payload::StateChange(StateChange {
            from: Some(WorkItemState::InProgress),
            to: WorkItemState::Blocked,
            cause: Some(BlockedCause::Human),
        })))
        .expect("blocked with a cause");
    }

    #[test]
    fn a_state_change_to_another_state_must_not_carry_a_cause() {
        let dir = TempDir::new("osf-journal-cause-elsewhere");
        let mut j = Journal::open(&dir, "run-state").expect("open");
        let err = j
            .append_draft(draft(Payload::StateChange(StateChange {
                from: Some(WorkItemState::Ready),
                to: WorkItemState::InProgress,
                cause: Some(BlockedCause::Human),
            })))
            .expect_err("a cause belongs only to blocked");
        assert!(err.contains("cause"), "{err}");
    }

    #[test]
    fn a_harness_actor_without_a_model_is_refused() {
        let dir = TempDir::new("osf-journal-harness-no-model");
        let mut j = Journal::open(&dir, "run-harness").expect("open");
        let err = j
            .append_draft(EventDraft {
                actor: Actor {
                    kind: ActorKind::Harness,
                    name: "demo-harness".into(),
                    model: None,
                    model_family: None,
                },
                timestamp_ms: 1,
                cost: None,
                payload: verification("scan"),
            })
            .expect_err("a harness must name its model");
        assert!(err.contains("model"), "{err}");
    }

    #[test]
    fn a_refused_event_leaves_the_file_and_the_chain_head_unchanged() {
        let dir = TempDir::new("osf-journal-refused-unchanged");
        let mut j = Journal::open(&dir, "run-unchanged").expect("open");
        let head = j
            .append(&actor(), 1, verification("scan"))
            .expect("append")
            .hash;
        let path = dir.join("runs/run-unchanged.jsonl");
        let before = std::fs::read(&path).expect("read");
        let err = j
            .append_draft(draft(Payload::StateChange(StateChange {
                from: Some(WorkItemState::Ready),
                to: WorkItemState::Blocked,
                cause: None,
            })))
            .expect_err("refused");
        assert!(err.starts_with("invalid journal event: "), "{err}");
        assert_eq!(std::fs::read(&path).expect("read"), before);
        let next = j.append(&actor(), 2, verification("fmt")).expect("append");
        assert_eq!(next.prev_hash, head);
    }

    #[test]
    fn a_run_complete_with_the_wrong_head_hash_is_refused() {
        let dir = TempDir::new("osf-journal-run-complete-wrong");
        let mut j = Journal::open(&dir, "run-complete").expect("open");
        j.append(&actor(), 1, verification("scan")).expect("append");
        let wrong = "a".repeat(64);
        let err = j
            .append_draft(draft(run_complete(wrong.clone())))
            .expect_err("a mismatched head hash");
        assert!(err.contains("head_hash"), "{err}");
        assert!(err.contains(&wrong), "{err}");
    }

    #[test]
    fn a_run_complete_with_the_current_head_hash_is_accepted() {
        let dir = TempDir::new("osf-journal-run-complete-right");
        let mut j = Journal::open(&dir, "run-complete").expect("open");
        let head = j
            .append(&actor(), 1, verification("scan"))
            .expect("append")
            .hash;
        j.append_draft(draft(run_complete(head.clone())))
            .expect("the current head hash");
        let text = std::fs::read_to_string(dir.join("runs/run-complete.jsonl")).expect("file");
        let value: serde_json::Value =
            serde_json::from_str(text.lines().last().expect("lines")).expect("json");
        let head_hash = value
            .get("payload")
            .and_then(|payload| payload.get("head_hash"))
            .and_then(serde_json::Value::as_str);
        assert_eq!(head_hash, Some(head.as_str()));
    }

    #[test]
    fn an_empty_run_id_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-empty");
        let err = Journal::open(&dir, "").expect_err("empty run id");
        assert!(err.contains("empty"), "{err}");
    }

    #[test]
    fn a_run_id_with_a_path_separator_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-separator");
        let err = Journal::open(&dir, "a/b").expect_err("path separator");
        assert!(err.contains("separator"), "{err}");
    }

    #[test]
    fn a_run_id_with_a_parent_component_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-parent");
        let err = Journal::open(&dir, "..").expect_err("parent component");
        assert!(err.contains(".."), "{err}");
    }

    #[test]
    fn a_run_id_with_a_colon_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-colon");
        let err = Journal::open(&dir, "a:b").expect_err("colon");
        assert!(err.contains(':'), "{err}");
    }

    #[test]
    fn other_unsafe_characters_are_refused() {
        let dir = TempDir::new("osf-journal-run-id-unsafe");
        for run in ["a b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "aéb"] {
            Journal::open(&dir, run).expect_err(run);
        }
    }

    #[test]
    fn a_run_id_with_a_leading_or_trailing_dot_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-dot");
        Journal::open(&dir, ".hidden").expect_err("leading dot");
        Journal::open(&dir, "run.").expect_err("trailing dot");
    }

    #[test]
    fn a_windows_reserved_device_name_is_refused() {
        let dir = TempDir::new("osf-journal-run-id-device");
        for run in [
            "CON", "con", "PRN", "AUX", "Nul", "COM1", "com9", "LPT1", "lpt9", "CON.txt",
        ] {
            let err = Journal::open(&dir, run).expect_err(run);
            assert!(err.contains("reserved"), "{run}: {err}");
        }
    }

    #[test]
    fn ordinary_run_ids_are_accepted() {
        let dir = TempDir::new("osf-journal-run-id-ordinary");
        for run in [
            "run-1",
            "pre-push-1000-111",
            "console",
            "com10",
            "run-con",
            "a.b_c-d",
        ] {
            Journal::open(&dir, run).expect(run);
        }
    }

    #[test]
    fn the_journal_file_is_under_the_runs_directory() {
        let dir = TempDir::new("osf-journal-path");
        let mut j = Journal::open(&dir, "run-path").expect("open");
        j.append(&actor(), 1, verification("scan")).expect("append");
        assert!(dir.join("runs/run-path.jsonl").is_file());
        assert!(!dir.join("buffer").exists());
    }

    /// A work item with no journal still lists no runs and makes no index dir.
    #[test]
    fn a_journal_without_a_work_item_creates_no_index_directory() {
        let dir = TempDir::new("osf-journal-no-index");
        let mut j = Journal::open(&dir, "run-plain").expect("open");
        j.append(&actor(), 1, verification("scan")).expect("append");
        assert!(!dir.join("index").exists());
    }

    /// The first accepted event records the run before the journal line lands.
    #[test]
    fn the_first_event_records_the_run_in_the_index() {
        let dir = TempDir::new("osf-journal-index-first");
        let work_item = "github:open-software-factory/example#1";
        let mut j = Journal::open(&dir, "run-one")
            .expect("open")
            .with_work_item(work_item.to_string());
        j.append(&actor(), 1, verification("scan")).expect("append");
        assert_eq!(
            runs_for_work_item(&dir, work_item).expect("runs"),
            ["run-one"].map(str::to_string)
        );
        assert!(dir.join("runs/run-one.jsonl").is_file());
    }

    /// Two journals for one work item list both runs in order, once each.
    #[test]
    fn two_journals_for_one_work_item_list_both_runs_in_order() {
        let dir = TempDir::new("osf-journal-index-order");
        let work_item = "github:open-software-factory/example#1".to_string();
        let mut a = Journal::open(&dir, "run-a")
            .expect("open")
            .with_work_item(work_item.clone());
        a.append(&actor(), 1, verification("scan")).expect("append");
        let mut b = Journal::open(&dir, "run-b")
            .expect("open")
            .with_work_item(work_item.clone());
        b.append(&actor(), 1, verification("scan")).expect("append");
        a.append(&actor(), 2, verification("fmt")).expect("append");
        assert_eq!(
            runs_for_work_item(&dir, &work_item).expect("runs"),
            ["run-a", "run-b"].map(str::to_string)
        );
    }

    /// A failed index update refuses the event before any journal line is written.
    #[test]
    fn a_failed_index_update_writes_no_journal_line() {
        let dir = TempDir::new("osf-journal-index-failed");
        let work_item = "github:open-software-factory/example#1";
        let path = index::index_path(&dir, work_item);
        std::fs::create_dir_all(path.parent().expect("index dir")).expect("index dir");
        std::fs::write(&path, "not JSON").expect("write index");
        let mut j = Journal::open(&dir, "run-fail")
            .expect("open")
            .with_work_item(work_item.to_string());
        let err = j
            .append(&actor(), 1, verification("scan"))
            .expect_err("malformed index");
        assert!(err.contains("index"), "{err}");
        assert!(!dir.join("runs/run-fail.jsonl").exists());
    }

    #[test]
    fn the_writer_refuses_an_event_after_run_complete() {
        let dir = TempDir::new("osf-journal-after-complete");
        let work_item = "github:open-software-factory/example#1";
        let mut j = Journal::open(&dir, "run-done")
            .expect("open")
            .with_work_item(work_item.to_string());
        let head = j
            .append(&actor(), 1, verification("scan"))
            .expect("append")
            .hash;
        j.append_draft(draft(run_complete(head)))
            .expect("run-complete");
        let path = dir.join("runs/run-done.jsonl");
        let before = std::fs::read(&path).expect("read");
        let err = j
            .append(&actor(), 2, verification("fmt"))
            .expect_err("an event after run-complete");
        assert!(err.contains("run"), "{err}");
        assert!(err.contains("complete"), "{err}");
        assert_eq!(std::fs::read(&path).expect("read"), before);
    }
    #[test]
    fn a_run_can_be_started_and_completed_from_two_handles() {
        let dir = crate::test_support::TempDir::new("osf-journal-open-append");
        let actor = Actor::system("osf");
        let start = start_run(
            &dir,
            "run-append",
            "github:open-software-factory/software-factory#1",
            &actor,
            None,
            None,
        )
        .expect("start");
        assert!(matches!(start.payload, Payload::RunStarted(_)));
        let complete =
            complete_run(&dir, "run-append", RunOutcome::Completed, "done").expect("complete");
        let read = read_run(&dir, "run-append").expect("read");
        assert_eq!(read.events.len(), 2);
        assert!(read.complete);
        let complete_event = read.events.get(1).expect("the complete event");
        assert_eq!(complete_event.hash, complete.hash);
        assert_eq!(
            complete_event.work_item.as_deref(),
            Some("github:open-software-factory/software-factory#1")
        );
        assert!(matches!(complete_event.payload, Payload::RunComplete(_)));
    }

    #[test]
    fn a_run_that_already_completed_cannot_be_completed_again() {
        let dir = crate::test_support::TempDir::new("osf-journal-complete-twice");
        let actor = Actor::system("osf");
        start_run(
            &dir,
            "run-twice",
            "github:open-software-factory/software-factory#1",
            &actor,
            None,
            None,
        )
        .expect("start");
        complete_run(&dir, "run-twice", RunOutcome::Completed, "done").expect("complete");
        let error = complete_run(&dir, "run-twice", RunOutcome::Completed, "again")
            .expect_err("a completed run is closed");
        assert!(error.contains("already complete"), "{error}");
    }

    #[test]
    fn a_missing_run_cannot_be_completed() {
        let dir = crate::test_support::TempDir::new("osf-journal-missing-run");
        let error = complete_run(&dir, "missing-run", RunOutcome::Completed, "done")
            .expect_err("a missing run has no chain");
        assert!(error.contains("does not exist"), "{error}");
    }
}
