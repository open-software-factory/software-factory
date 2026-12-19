//! Read-only views over a work item's journal: the work item's state and
//! jobs, one run's folded events, and everything waiting on a person. Every
//! view is computed on read from the journal store, with no database.

use super::index::all_work_items;
use super::{
    read_run, runs_for_work_item, BlockedCause, CheckResult, Event, Payload, RunOutcome, Severity,
    WorkItemState,
};

/// One line of the recap, with the hash of the event it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecapLine {
    pub text: String,
    pub event_hash: String,
}

/// One job in a work item's history.
#[derive(Clone, Debug, PartialEq)]
pub struct JobView {
    pub run: String,
    pub state: Option<WorkItemState>,
    pub outcome: Option<RunOutcome>,
    pub summary: Option<String>,
    pub event_hash: String,
}

/// A work item's state, jobs and recap.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkView {
    pub work_item: String,
    pub state: Option<WorkItemState>,
    pub cause: Option<String>,
    pub state_timestamp_ms: Option<u64>,
    pub attention_summary: Option<String>,
    pub jobs: Vec<JobView>,
    pub recap: Vec<RecapLine>,
}

/// One item waiting on a person.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AttentionItem {
    pub work_item: Option<String>,
    pub run: String,
    pub cause: String,
    pub summary: String,
    pub timestamp_ms: u64,
}

/// The display name of a state, using the journal's kebab-case spelling.
#[must_use]
pub fn state_name(state: WorkItemState) -> String {
    enum_name(state)
}

/// The journal enum's kebab-case name. The serde rename is the one source,
/// so a new variant cannot drift from a hand-written match.
fn enum_name<T: serde::Serialize + std::fmt::Debug>(value: T) -> String {
    serde_json::to_value(&value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{value:?}"))
}

fn short_hash(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
}

fn cause_name(cause: BlockedCause) -> String {
    enum_name(cause)
}

fn outcome_state(outcome: RunOutcome) -> WorkItemState {
    match outcome {
        RunOutcome::Completed => WorkItemState::InReview,
        RunOutcome::Blocked => WorkItemState::Blocked,
        RunOutcome::Failed => WorkItemState::Failed,
    }
}

fn check_result_name(result: CheckResult) -> String {
    enum_name(result)
}

fn severity_name(severity: Severity) -> String {
    enum_name(severity)
}

fn outcome_name(outcome: RunOutcome) -> String {
    enum_name(outcome)
}

/// The work item's latest state, its jobs in recorded order, and its latest
/// recap. A broken journal is an error, never a clean view.
///
/// # Errors
/// Returns an error when the index or a journal cannot be read, or a chain
/// is broken.
pub fn work_view(state_dir: &std::path::Path, work_item: &str) -> Result<WorkView, String> {
    let runs = runs_for_work_item(state_dir, work_item)?;
    let mut state = None;
    let mut cause = None;
    let mut state_timestamp_ms = None;
    let mut attention_summary = None;
    let mut jobs = Vec::new();
    let mut recap: Vec<RecapLine> = Vec::new();
    for run in runs {
        let journal = read_run(state_dir, &run).map_err(|error| format!("run '{run}': {error}"))?;
        let mut job = JobView {
            run: run.clone(),
            state: None,
            outcome: None,
            summary: None,
            event_hash: journal.head_hash.clone(),
        };
        for event in &journal.events {
            match &event.payload {
                Payload::StateChange(change) => {
                    job.state = Some(change.to);
                    state = Some(change.to);
                    cause = change.cause.map(cause_name);
                    state_timestamp_ms = Some(event.timestamp_ms);
                }
                Payload::RunComplete(complete) => {
                    job.outcome = Some(complete.outcome);
                    job.summary = Some(complete.summary.clone());
                    job.event_hash.clone_from(&event.hash);
                    job.state = Some(outcome_state(complete.outcome));
                    state = job.state;
                    state_timestamp_ms = Some(event.timestamp_ms);
                    if complete.outcome == RunOutcome::Blocked {
                        if cause.is_none() {
                            cause = Some("unknown".to_string());
                        }
                    } else {
                        cause = None;
                    }
                    recap = complete
                        .summary
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .map(|line| RecapLine {
                            text: line.to_string(),
                            event_hash: event.hash.clone(),
                        })
                        .collect();
                }
                Payload::Attention(attention) => {
                    job.state = Some(WorkItemState::Blocked);
                    state = job.state;
                    state_timestamp_ms = Some(event.timestamp_ms);
                    cause = Some(attention.cause.clone());
                    attention_summary = Some(attention.summary.clone());
                }
                _ => {}
            }
        }
        jobs.push(job);
    }
    Ok(WorkView {
        work_item: work_item.to_string(),
        state,
        cause,
        state_timestamp_ms,
        attention_summary,
        jobs,
        recap,
    })
}

/// The recap text for a work item: the blocked cause first when the item is
/// blocked, then the latest recap lines. This is the text a job writes to the
/// work item and the pull request.
#[must_use]
pub fn recap_text(view: &WorkView) -> String {
    recap_text_with_cause(view, None)
}

/// Like [`recap_text`], with an explicit blocked cause first even when the
/// journal's latest state does not carry it.
#[must_use]
pub fn recap_text_with_cause(view: &WorkView, cause: Option<&str>) -> String {
    let mut lines = Vec::new();
    if let Some(cause) = cause {
        lines.push(format!("blocked: {cause}"));
    } else if view.state == Some(WorkItemState::Blocked) {
        if let Some(ref cause) = view.cause {
            lines.push(format!("blocked: {cause}"));
        }
    }
    for line in &view.recap {
        lines.push(format!(
            "  {} [{}]",
            line.text,
            short_hash(&line.event_hash)
        ));
    }
    if lines.is_empty() {
        lines.push("no recap recorded".to_string());
    }
    lines.join("\n")
}

/// One run's events folded to the recorder's levels. A broken chain is an
/// error, never a partial list.
///
/// # Errors
/// Returns an error when the run cannot be read or its chain is broken.
pub fn run_lines(state_dir: &std::path::Path, run: &str) -> Result<Vec<String>, String> {
    let journal = read_run(state_dir, run).map_err(|error| error.to_string())?;
    Ok(journal.events.iter().map(event_line).collect())
}

/// The raw events of one run, after the chain is checked.
///
/// # Errors
/// Returns an error when the run cannot be read or its chain is broken.
pub fn run_events(state_dir: &std::path::Path, run: &str) -> Result<Vec<Event>, String> {
    read_run(state_dir, run)
        .map(|journal| journal.events)
        .map_err(|error| error.to_string())
}

/// Everything waiting on a person: every work item whose latest state is
/// blocked, and every run holding an attention event with no later complete
/// event. Oldest first.
///
/// # Errors
/// Returns an error when an index or journal cannot be read, or a chain is
/// broken.
pub fn attention(state_dir: &std::path::Path) -> Result<Vec<AttentionItem>, String> {
    let mut items = Vec::new();
    for (work_item, runs) in all_work_items(state_dir)? {
        let view = work_view(state_dir, &work_item)?;
        let mut blocked_run = None;
        if view.state == Some(WorkItemState::Blocked) {
            let run = view
                .jobs
                .last()
                .map(|job| job.run.clone())
                .or_else(|| runs.last().cloned())
                .unwrap_or_default();
            blocked_run = Some(run.clone());
            items.push(AttentionItem {
                work_item: Some(work_item.clone()),
                run,
                cause: view.cause.clone().unwrap_or_else(|| "unknown".to_string()),
                summary: view
                    .attention_summary
                    .clone()
                    .or_else(|| view.recap.first().map(|line| line.text.clone()))
                    .unwrap_or_default()
                    .replace('\n', " "),
                timestamp_ms: view.state_timestamp_ms.unwrap_or(0),
            });
        }
        for run in runs {
            if blocked_run.as_deref() == Some(run.as_str()) {
                continue;
            }
            let journal = read_run(state_dir, &run)
                .map_err(|error| format!("run '{run}' for work item '{work_item}': {error}"))?;
            let mut held: Option<AttentionItem> = None;
            let mut cleared = false;
            for event in &journal.events {
                match &event.payload {
                    Payload::Attention(attention) => {
                        held = Some(AttentionItem {
                            work_item: Some(work_item.clone()),
                            run: run.clone(),
                            cause: attention.cause.clone(),
                            summary: attention.summary.replace('\n', " "),
                            timestamp_ms: event.timestamp_ms,
                        });
                        cleared = false;
                    }
                    Payload::RunComplete(_) => cleared = true,
                    Payload::StateChange(change) if change.to != WorkItemState::Blocked => {
                        cleared = true;
                    }
                    _ => {}
                }
            }
            if let Some(item) = held {
                if !cleared && !items.iter().any(|existing| existing == &item) {
                    items.push(item);
                }
            }
        }
    }
    items.sort_by(|left, right| {
        left.timestamp_ms
            .cmp(&right.timestamp_ms)
            .then_with(|| left.work_item.cmp(&right.work_item))
    });
    Ok(items)
}

fn event_line(event: &Event) -> String {
    match &event.payload {
        Payload::RunStarted(started) => format!(
            "run started: {}",
            started.title.as_deref().unwrap_or("(untitled)")
        ),
        Payload::Verification(check) => {
            format!(
                "check: {} ({})",
                check.check,
                check_result_name(check.result)
            )
        }
        Payload::Review(review) => format!(
            "code-review: {} round {} with {} finding(s)",
            review.scope, review.round, review.findings
        ),
        Payload::Finding(finding) => format!(
            "finding: {} {} {}: {}",
            severity_name(finding.severity),
            finding.action,
            finding.rule,
            finding.message
        ),
        Payload::StateChange(change) => {
            format!("state: {}", state_name(change.to))
        }
        Payload::RunComplete(complete) => format!(
            "run complete: {} - {}",
            outcome_name(complete.outcome),
            complete.summary
        ),
        Payload::Attention(attention) => {
            format!("attention: {}: {}", attention.cause, attention.summary)
        }
        Payload::CheckpointComplete(checkpoint) => {
            format!(
                "checkpoint: {} ({})",
                checkpoint.checkpoint,
                check_result_name(checkpoint.result)
            )
        }
        Payload::ReviewAnswer(answer) => format!(
            "code-review answer: {} / {} / {} / round {}",
            answer.lens, answer.reviewer, answer.result, answer.round
        ),
        Payload::ReviewDecision(decision) => {
            let lenses = decision
                .lenses
                .iter()
                .map(|(lens, result)| format!("{lens}={result}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "code-review decision: {} score={:?} threshold={:?} lenses=[{}]",
                decision.verdict, decision.score, decision.threshold, lenses
            )
        }
        Payload::DoctorRound(round) => format!(
            "doctor round: {} round {} - {}",
            round.action,
            round.round,
            round.stop_reason.as_deref().unwrap_or("in progress")
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{self, Actor, BlockedCause, Payload, StateChange};
    use crate::test_support::TempDir;

    const ITEM: &str = "github:open-software-factory/example#1";

    fn started(dir: &std::path::Path, run: &str) {
        journal::start_run(
            dir,
            run,
            ITEM,
            &Actor::system("test"),
            Some("a title".to_string()),
            None,
        )
        .expect("run starts");
    }

    #[test]
    fn journal_enum_names_are_kebab_case() {
        assert_eq!(check_result_name(CheckResult::CouldNotRun), "could-not-run");
        assert_eq!(
            check_result_name(CheckResult::NothingToCheck),
            "nothing-to-check"
        );
        assert_eq!(outcome_name(RunOutcome::Blocked), "blocked");
        assert_eq!(severity_name(Severity::Warning), "warning");
        assert_eq!(cause_name(BlockedCause::Dependency), "dependency");
        assert_eq!(cause_name(BlockedCause::Human), "human");
        assert_eq!(cause_name(BlockedCause::Clarification), "clarification");
        assert_eq!(cause_name(BlockedCause::Ambiguous), "ambiguous");
        assert_eq!(cause_name(BlockedCause::Capacity), "capacity");
    }

    #[test]
    fn a_failed_run_sets_failed_state_and_is_not_attention() {
        let dir = TempDir::new("osf-projection-failed");
        started(&dir, "run-failed");
        journal::complete_run(&dir, "run-failed", RunOutcome::Failed, "gave up")
            .expect("run completes");
        let view = work_view(&dir, ITEM).expect("view reads");
        assert_eq!(view.state, Some(WorkItemState::Failed));
        assert_eq!(
            view.jobs.first().and_then(|job| job.outcome),
            Some(RunOutcome::Failed)
        );
        assert_eq!(attention(&dir).expect("attention reads").len(), 0);
    }

    #[test]
    fn a_work_view_reads_the_state_jobs_and_recap() {
        let dir = TempDir::new("osf-projection-work");
        started(&dir, "run-1");
        let mut journal = journal::Journal::open_append(&dir, "run-1").expect("append opens");
        journal
            .append(
                &Actor::system("test"),
                2,
                Payload::StateChange(StateChange {
                    from: None,
                    to: WorkItemState::InReview,
                    cause: None,
                }),
            )
            .expect("state appends");
        drop(journal);
        journal::complete_run(&dir, "run-1", RunOutcome::Completed, "one line")
            .expect("run completes");

        let view = work_view(&dir, ITEM).expect("view reads");
        assert_eq!(view.state, Some(WorkItemState::InReview));
        assert_eq!(view.jobs.len(), 1);
        let job = view.jobs.first().expect("one job");
        assert_eq!(job.run, "run-1");
        assert_eq!(job.outcome, Some(RunOutcome::Completed));
        let line = view.recap.first().expect("one recap line");
        assert_eq!(line.text, "one line");
        assert_ne!(line.event_hash, "");
    }

    #[test]
    fn run_lines_fold_the_events() {
        let dir = TempDir::new("osf-projection-run");
        started(&dir, "run-1");
        let mut journal = journal::Journal::open_append(&dir, "run-1").expect("append opens");
        journal
            .append(
                &Actor::system("test"),
                2,
                Payload::StateChange(StateChange {
                    from: None,
                    to: WorkItemState::InProgress,
                    cause: None,
                }),
            )
            .expect("state appends");
        let lines = run_lines(&dir, "run-1").expect("lines read");
        assert!(
            lines.iter().any(|line| line == "run started: a title"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line == "state: in-progress"),
            "{lines:?}"
        );
    }

    #[test]
    fn attention_lists_a_blocked_work_item() {
        let dir = TempDir::new("osf-projection-attention");
        started(&dir, "run-1");
        let mut journal = journal::Journal::open_append(&dir, "run-1").expect("append opens");
        journal
            .append(
                &Actor::system("test"),
                2,
                Payload::StateChange(StateChange {
                    from: None,
                    to: WorkItemState::Blocked,
                    cause: Some(BlockedCause::Human),
                }),
            )
            .expect("state appends");
        let items = attention(&dir).expect("attention reads");
        assert_eq!(items.len(), 1);
        let item = items.first().expect("one item");
        assert_eq!(item.run, "run-1");
        assert_eq!(item.cause, "human");
    }

    #[test]
    fn a_broken_chain_is_an_error_not_a_clean_view() {
        let dir = TempDir::new("osf-projection-broken");
        started(&dir, "run-1");
        let path = dir.join("runs/run-1.jsonl");
        let mut text = std::fs::read_to_string(&path).expect("journal reads");
        text.push_str("{\"not\":\"an event\"}\n");
        std::fs::write(&path, text).expect("corrupt journal writes");
        assert!(work_view(&dir, ITEM).is_err());
        assert!(run_lines(&dir, "run-1").is_err());
    }

    #[test]
    fn a_recap_line_carries_its_event_hash() {
        let dir = TempDir::new("osf-projection-recap");
        started(&dir, "run-1");
        journal::complete_run(&dir, "run-1", RunOutcome::Completed, "recap")
            .expect("run completes");
        let view = work_view(&dir, ITEM).expect("view reads");
        let line = view.recap.first().expect("one recap line");
        assert!(line.event_hash.len() >= 8);
    }

    #[test]
    fn an_empty_index_has_no_attention() {
        let dir = TempDir::new("osf-projection-empty");
        assert_eq!(attention(&dir).expect("attention reads").len(), 0);
    }
}
