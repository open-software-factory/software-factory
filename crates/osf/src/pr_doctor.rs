//! PR Doctor: plan, run and status. The plan reads one pull request's state,
//! checks, unresolved review threads and mergeability through the existing
//! code-host seam, then prints the blockers and the next action. It performs
//! no write and starts no coding agent. `run` performs one repair round with
//! the configured builder and `status` reads the journal; both live in their
//! own sibling modules below.
//!
//! The plan is a pure function of what the read returned, so the same
//! observations always give the same text and the same JSON. A read that
//! failed is a blocker, never an empty list: a clean plan never stands for
//! "nothing was looked at".

use crate::forge::Check;
use crate::pr_status::{self, GhClient};
use crate::work_item;
use serde::Serialize;
use serde_json::Value;
use std::fmt::{self, Write as _};

#[path = "pr_doctor_builder.rs"]
pub mod builder;
#[path = "pr_doctor_run.rs"]
pub mod run;

/// The JSON shape this command prints, so a caller can pin it.
pub const SCHEMA: &str = "osf.pr-doctor.plan.v1";

/// The most review threads one GraphQL read asks for. A response that says
/// more remain becomes a blocker, so a long thread list is never read as
/// complete.
pub const THREAD_LIMIT: usize = 100;

/// The GraphQL query that reads the review threads and the merge-queue
/// state. The provider adapter sends it unchanged, so this file owns the
/// shape its parser expects.
pub const REVIEW_THREADS_QUERY: &str = r"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      isInMergeQueue
      reviewThreads(first: 100) {
        pageInfo { hasNextPage }
        nodes {
          isResolved
          isOutdated
          path
          line
          comments(first: 1) { nodes { body } }
        }
      }
    }
  }
}
";

/// A plan could not be built: bad input, or a failed code-host read.
/// Distinct from a plan that was built and found blockers.
#[derive(Debug)]
pub struct DoctorError(String);

impl DoctorError {
    /// Builds an error carrying the message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for DoctorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DoctorError {}

/// One pull request as the code host reports it, with the fields a plan needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestState {
    pub repo: String,
    pub number: u64,
    pub url: String,
    /// OPEN, CLOSED or MERGED, as the code host spells it.
    pub state: String,
    pub draft: bool,
    /// MERGEABLE, CONFLICTING or UNKNOWN, as the code host spells it.
    pub mergeable: String,
    pub base: String,
    pub head: String,
    /// True when the head branch is in another repository, so a repair
    /// cannot push to the pull request's branch with the base repository's
    /// token.
    pub is_fork: bool,
    /// The head commit the code host reports, when it reports one. `run`
    /// checks that its worktree is at this commit before starting a builder.
    pub head_sha: Option<String>,
    /// The description, read only to find the linked issue. It is never
    /// printed and never treated as an instruction.
    pub body: String,
    /// Label names on the pull request, used for the human stop label.
    pub labels: Vec<String>,
}

/// One review thread on the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThread {
    pub path: Option<String>,
    pub line: Option<u64>,
    pub resolved: bool,
    pub outdated: bool,
    /// The first line of the first comment, short enough for a plan line.
    pub excerpt: Option<String>,
}

/// The review threads and the merge-queue state read together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThreads {
    pub threads: Vec<ReviewThread>,
    /// The code host reported more threads than `THREAD_LIMIT`.
    pub truncated: bool,
    /// isInMergeQueue, or none when the code host did not report it.
    pub in_merge_queue: Option<bool>,
}

/// Everything a plan needs, with each read kept as found, empty or unknown.
#[derive(Debug)]
pub struct Reads {
    pub pull_request: PullRequestState,
    /// The checks, or why they could not be read.
    pub checks: Result<Vec<Check>, String>,
    /// The review threads, or why they could not be read.
    pub threads: Result<ReviewThreads, String>,
}

/// One reason the pull request is not ready, in plan order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Blocker {
    MergeConflict {
        base: String,
    },
    MergeabilityUnknown {
        mergeable: String,
    },
    FailedCheck {
        name: String,
        state: String,
    },
    PendingCheck {
        name: String,
        state: String,
    },
    UnfinishedCheck {
        name: String,
        state: String,
        bucket: String,
    },
    NoChecks,
    ChecksUnreadable {
        reason: String,
    },
    UnresolvedThread {
        path: Option<String>,
        line: Option<u64>,
        outdated: bool,
        excerpt: Option<String>,
    },
    ThreadsUnreadable {
        reason: String,
    },
    UnreadThreads {
        limit: usize,
    },
}

/// Why the plan stopped before listing any repair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Stop {
    Draft { reason: String },
    Closed { state: String },
    MergeQueue { reason: String },
    HumanStop { reason: String },
}

/// The issue the pull request names, or why none was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LinkedItem {
    Linked { reference: String },
    Missing { reason: String },
}

/// The pull request fields a plan prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequestSummary {
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub mergeable: String,
    pub base: String,
    pub head: String,
}

/// The plan a caller reads. It never carries a merge, approval or push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub schema: String,
    pub read_only: bool,
    pub pull_request: PullRequestSummary,
    pub linked_item: LinkedItem,
    pub blockers: Vec<Blocker>,
    pub next_action: String,
    pub stop: Option<Stop>,
}

/// Reads the pull request, its checks and its review threads through the
/// code-host seam. A pull request read is a hard error. A checks or threads
/// read that fails is kept as a blocker, so the plan never reads as clean.
///
/// # Errors
/// Returns an error when the pull request itself cannot be read or parsed,
/// or when the data is for a different pull request number.
pub fn read(client: &dyn GhClient, repo: &str, pr: &str) -> Result<Reads, DoctorError> {
    let text = client
        .view_pr_state(repo, pr)
        .map_err(|e| DoctorError::new(e.to_string()))?;
    let pull_request = parse_pull_request(repo, &text)?;
    check_number(&pull_request, pr)?;
    let checks = read_checks(client, repo, pr);
    let threads = read_threads(client, repo, pr);
    Ok(Reads {
        pull_request,
        checks,
        threads,
    })
}

/// Builds the reads from saved command output instead of a live code host.
/// The three strings have the same shapes read expects.
///
/// # Errors
/// Returns an error when the pull request JSON cannot be parsed, or when it
/// is for a different pull request number.
pub fn read_from_json(
    repo: &str,
    pr: &str,
    pr_json: &str,
    checks_json: &str,
    threads_json: &str,
) -> Result<Reads, DoctorError> {
    let pull_request = parse_pull_request(repo, pr_json)?;
    check_number(&pull_request, pr)?;
    Ok(Reads {
        pull_request,
        checks: parse_checks(checks_json),
        threads: parse_threads(threads_json),
    })
}

fn check_number(pull_request: &PullRequestState, pr: &str) -> Result<(), DoctorError> {
    match pr.parse::<u64>() {
        Ok(number) if number == pull_request.number => Ok(()),
        _ => Err(DoctorError::new(format!(
            "the pull request data is for {}, not {pr}",
            pull_request.number
        ))),
    }
}

fn read_checks(client: &dyn GhClient, repo: &str, pr: &str) -> Result<Vec<Check>, String> {
    let text = client.view_checks(repo, pr).map_err(|e| e.to_string())?;
    parse_checks(&text)
}

fn read_threads(client: &dyn GhClient, repo: &str, pr: &str) -> Result<ReviewThreads, String> {
    let text = client
        .view_review_threads(repo, pr)
        .map_err(|e| e.to_string())?;
    parse_threads(&text)
}

/// Parses the JSON of pr view with number, state, isDraft, mergeable,
/// baseRefName, headRefName, body and url.
///
/// # Errors
/// Returns an error when the JSON does not have that shape.
pub fn parse_pull_request(repo: &str, text: &str) -> Result<PullRequestState, DoctorError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| DoctorError::new(format!("the pull request data is not valid JSON: {e}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| DoctorError::new("the pull request data must be a JSON object"))?;
    let number = number_field(obj, "number")?;
    let state = string_field(obj, "state")?;
    let draft = bool_field(obj, "isDraft")?;
    let mergeable = string_field(obj, "mergeable")?;
    let base = string_field(obj, "baseRefName")?;
    let head = string_field(obj, "headRefName")?;
    let url = string_field(obj, "url")?;
    let is_fork = obj
        .get("isCrossRepository")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let head_sha = obj
        .get("headRefOid")
        .and_then(Value::as_str)
        .filter(|sha| !sha.trim().is_empty())
        .map(str::to_string);
    let body = obj
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let labels = obj
        .get("labels")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok(PullRequestState {
        repo: repo.to_string(),
        number,
        url,
        state,
        draft,
        mergeable,
        base,
        head,
        is_fork,
        head_sha,
        body,
        labels,
    })
}

fn string_field(obj: &serde_json::Map<String, Value>, name: &str) -> Result<String, DoctorError> {
    obj.get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| DoctorError::new(format!("the pull request data has no string \"{name}\"")))
}

fn number_field(obj: &serde_json::Map<String, Value>, name: &str) -> Result<u64, DoctorError> {
    obj.get(name)
        .and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        })
        .ok_or_else(|| DoctorError::new(format!("the pull request data has no number \"{name}\"")))
}

fn bool_field(obj: &serde_json::Map<String, Value>, name: &str) -> Result<bool, DoctorError> {
    obj.get(name)
        .and_then(Value::as_bool)
        .ok_or_else(|| DoctorError::new(format!("the pull request data has no boolean \"{name}\"")))
}

/// Parses the checks JSON into one entry per check.
fn parse_checks(text: &str) -> Result<Vec<Check>, String> {
    pr_status::parse_checks(text)
        .map(|entries| {
            entries
                .into_iter()
                .map(|(name, state, bucket)| Check {
                    name,
                    state,
                    bucket,
                })
                .collect()
        })
        .map_err(|e| e.to_string())
}

/// Parses the review-threads JSON from the query in this module's docs.
///
/// # Errors
/// Returns an error string when the JSON does not have that shape.
pub fn parse_threads(text: &str) -> Result<ReviewThreads, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|e| format!("the review threads data is not valid JSON: {e}"))?;
    let pull_request = value
        .get("data")
        .and_then(|data| data.get("repository"))
        .and_then(|repository| repository.get("pullRequest"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            "the review threads data must have the shape of the GraphQL query in pr_doctor.rs"
                .to_string()
        })?;
    let in_merge_queue = pull_request.get("isInMergeQueue").and_then(Value::as_bool);
    let threads = pull_request
        .get("reviewThreads")
        .and_then(Value::as_object)
        .ok_or_else(|| "the review threads data has no reviewThreads object".to_string())?;
    let truncated = threads
        .get("pageInfo")
        .and_then(|page| page.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let nodes = threads
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "the review threads data has no nodes array".to_string())?;
    let mut parsed = Vec::with_capacity(nodes.len());
    for node in nodes {
        parsed.push(parse_thread(node)?);
    }
    Ok(ReviewThreads {
        threads: parsed,
        truncated,
        in_merge_queue,
    })
}

fn parse_thread(node: &Value) -> Result<ReviewThread, String> {
    let obj = node
        .as_object()
        .ok_or_else(|| "a review thread is not a JSON object".to_string())?;
    let resolved = obj
        .get("isResolved")
        .and_then(Value::as_bool)
        .ok_or_else(|| "a review thread has no boolean isResolved".to_string())?;
    let outdated = obj
        .get("isOutdated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let path = obj.get("path").and_then(Value::as_str).map(str::to_string);
    let line = obj.get("line").and_then(Value::as_u64);
    let excerpt = obj
        .get("comments")
        .and_then(|comments| comments.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|nodes| nodes.first())
        .and_then(|comment| comment.get("body"))
        .and_then(Value::as_str)
        .map(excerpt);
    Ok(ReviewThread {
        path,
        line,
        resolved,
        outdated,
        excerpt,
    })
}

/// The first line of the body, cut to a short plan line.
fn excerpt(body: &str) -> String {
    let first = body.lines().next().unwrap_or_default().trim();
    let cut: String = first.chars().take(160).collect();
    if first.chars().count() > 160 {
        format!("{cut}...")
    } else {
        cut
    }
}

/// Builds the plan from what the read found. The same reads always give the
/// same plan.
#[must_use]
pub fn plan(reads: &Reads) -> Plan {
    let pull_request = &reads.pull_request;
    let blockers = blockers(reads);
    let stop = stop(reads);
    let next_action = next_action(&blockers, stop.as_ref());
    Plan {
        schema: SCHEMA.to_string(),
        read_only: true,
        pull_request: PullRequestSummary {
            repo: pull_request.repo.clone(),
            number: pull_request.number,
            url: pull_request.url.clone(),
            state: pull_request.state.clone(),
            draft: pull_request.draft,
            mergeable: pull_request.mergeable.clone(),
            base: pull_request.base.clone(),
            head: pull_request.head.clone(),
        },
        linked_item: linked_item(pull_request),
        blockers,
        next_action,
        stop,
    }
}

fn linked_item(pull_request: &PullRequestState) -> LinkedItem {
    match work_item::named_issue(&pull_request.repo, &pull_request.body) {
        Some(number) => LinkedItem::Linked {
            reference: format!("{}#{number}", pull_request.repo),
        },
        None => LinkedItem::Missing {
            reason: format!("the pull request names no issue in {}", pull_request.repo),
        },
    }
}

fn stop(reads: &Reads) -> Option<Stop> {
    let pull_request = &reads.pull_request;
    if pull_request.state.eq_ignore_ascii_case("MERGED")
        || pull_request.state.eq_ignore_ascii_case("CLOSED")
    {
        return Some(Stop::Closed {
            state: pull_request.state.clone(),
        });
    }
    if pull_request
        .labels
        .iter()
        .any(|label| label == "osf:pr-doctor-stop")
    {
        return Some(Stop::HumanStop {
            reason: "the pull request carries the osf:pr-doctor-stop label".to_string(),
        });
    }
    if pull_request.draft {
        return Some(Stop::Draft {
            reason: "the pull request is a draft".to_string(),
        });
    }
    if let Ok(threads) = &reads.threads {
        if threads.in_merge_queue == Some(true) {
            return Some(Stop::MergeQueue {
                reason: "the pull request is in the merge queue".to_string(),
            });
        }
    }
    None
}

fn blockers(reads: &Reads) -> Vec<Blocker> {
    let mut blockers = Vec::new();
    mergeability(&reads.pull_request, &mut blockers);
    checks(&reads.checks, &mut blockers);
    threads(&reads.threads, &mut blockers);
    blockers
}

fn mergeability(pull_request: &PullRequestState, blockers: &mut Vec<Blocker>) {
    if pull_request.mergeable.eq_ignore_ascii_case("CONFLICTING") {
        blockers.push(Blocker::MergeConflict {
            base: pull_request.base.clone(),
        });
    } else if !pull_request.mergeable.eq_ignore_ascii_case("MERGEABLE") {
        blockers.push(Blocker::MergeabilityUnknown {
            mergeable: pull_request.mergeable.clone(),
        });
    }
}

fn checks(checks: &Result<Vec<Check>, String>, blockers: &mut Vec<Blocker>) {
    match checks {
        Err(reason) => blockers.push(Blocker::ChecksUnreadable {
            reason: reason.clone(),
        }),
        Ok(checks) if checks.is_empty() => blockers.push(Blocker::NoChecks),
        Ok(checks) => {
            for check in checks {
                match check.bucket.as_str() {
                    "pass" => {}
                    "fail" => blockers.push(Blocker::FailedCheck {
                        name: check.name.clone(),
                        state: check.state.clone(),
                    }),
                    "pending" => blockers.push(Blocker::PendingCheck {
                        name: check.name.clone(),
                        state: check.state.clone(),
                    }),
                    bucket => blockers.push(Blocker::UnfinishedCheck {
                        name: check.name.clone(),
                        state: check.state.clone(),
                        bucket: bucket.to_string(),
                    }),
                }
            }
        }
    }
}

fn threads(threads: &Result<ReviewThreads, String>, blockers: &mut Vec<Blocker>) {
    match threads {
        Err(reason) => blockers.push(Blocker::ThreadsUnreadable {
            reason: reason.clone(),
        }),
        Ok(threads) => {
            if threads.truncated {
                blockers.push(Blocker::UnreadThreads {
                    limit: THREAD_LIMIT,
                });
            }
            for thread in &threads.threads {
                if !thread.resolved {
                    blockers.push(Blocker::UnresolvedThread {
                        path: thread.path.clone(),
                        line: thread.line,
                        outdated: thread.outdated,
                        excerpt: thread.excerpt.clone(),
                    });
                }
            }
        }
    }
}

fn next_action(blockers: &[Blocker], stop: Option<&Stop>) -> String {
    if let Some(stop) = stop {
        return match stop {
            Stop::Draft { .. } => {
                "ask a person to mark the pull request ready for review, then run the plan again"
                    .to_string()
            }
            Stop::Closed { state } => {
                format!(
                    "none: the pull request is {state} and a person must decide what happens next"
                )
            }
            Stop::MergeQueue { .. } => {
                "wait for the merge queue to finish, then run the plan again".to_string()
            }
            Stop::HumanStop { .. } => {
                "the pull request carries the osf:pr-doctor-stop label; remove it and run the plan again when a repair is wanted".to_string()
            }
        };
    }
    let Some(blocker) = blockers.first() else {
        return "ready for a person to review and merge".to_string();
    };
    match blocker {
        Blocker::MergeConflict { base } => format!(
            "rebase the branch onto {base} and resolve the conflict, or ask a person when the conflict is semantic"
        ),
        Blocker::MergeabilityUnknown { .. } => {
            "wait for the code host to compute mergeability, then run the plan again".to_string()
        }
        Blocker::FailedCheck { name, .. } => format!("fix the failing check {name}"),
        Blocker::PendingCheck { name, .. } => format!("wait for the check {name} to finish"),
        Blocker::UnfinishedCheck { name, .. } => {
            format!("inspect the check {name}, which did not pass")
        }
        Blocker::NoChecks => {
            "wait for the first check to report, then run the plan again".to_string()
        }
        Blocker::ChecksUnreadable { .. } => {
            "a person must give the plan token access to the checks, then run the plan again"
                .to_string()
        }
        Blocker::UnresolvedThread { path, line, .. } => {
            let place = match (path, line) {
                (Some(path), Some(line)) => format!("{path}:{line}"),
                (Some(path), None) => path.clone(),
                _ => "the pull request".to_string(),
            };
            format!("address the unresolved review thread at {place}")
        }
        Blocker::ThreadsUnreadable { .. } => {
            "a person must give the plan token access to review threads, then run the plan again"
                .to_string()
        }
        Blocker::UnreadThreads { limit } => {
            format!("read the review threads beyond the first {limit} and address them")
        }
    }
}

/// Renders the plan as human text. The same plan always gives the same bytes.
#[must_use]
pub fn render_text(plan: &Plan) -> String {
    let mut out = String::new();
    let pull_request = &plan.pull_request;
    writeln!(
        out,
        "PR Doctor plan for {}#{}",
        pull_request.repo, pull_request.number
    )
    .expect("writing to a string never fails");
    writeln!(out, "  url: {}", pull_request.url).expect("writing to a string never fails");
    writeln!(out, "  state: {}", pull_request.state).expect("writing to a string never fails");
    writeln!(out, "  draft: {}", yes_no(pull_request.draft))
        .expect("writing to a string never fails");
    writeln!(out, "  mergeable: {}", pull_request.mergeable)
        .expect("writing to a string never fails");
    writeln!(out, "  base: {}", pull_request.base).expect("writing to a string never fails");
    writeln!(out, "  linked item: {}", linked_text(&plan.linked_item))
        .expect("writing to a string never fails");
    if let Some(stop) = &plan.stop {
        writeln!(out, "  stop: {}", stop_text(stop)).expect("writing to a string never fails");
    }
    out.push_str("blockers:\n");
    if plan.blockers.is_empty() {
        out.push_str("  none\n");
    } else {
        for blocker in &plan.blockers {
            writeln!(out, "  - {}", blocker_text(blocker))
                .expect("writing to a string never fails");
        }
    }
    writeln!(out, "next action: {}", plan.next_action).expect("writing to a string never fails");
    out
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn linked_text(item: &LinkedItem) -> String {
    match item {
        LinkedItem::Linked { reference } => reference.clone(),
        LinkedItem::Missing { reason } => format!("none ({reason})"),
    }
}

/// The text of a stop reason, used by the plan and its text output.
#[must_use]
pub fn stop_text(stop: &Stop) -> String {
    match stop {
        Stop::Draft { reason } | Stop::MergeQueue { reason } | Stop::HumanStop { reason } => {
            reason.clone()
        }
        Stop::Closed { state } => format!("the pull request is {state}"),
    }
}

/// One blocker as a short line, used by plan text, the builder prompt and
/// the journal.
#[must_use]
pub fn blocker_text(blocker: &Blocker) -> String {
    match blocker {
        Blocker::MergeConflict { base } => format!("merge conflict against {base}"),
        Blocker::MergeabilityUnknown { mergeable } => {
            format!("mergeability is {mergeable}, so the code host has not answered yet")
        }
        Blocker::FailedCheck { name, state } => format!("check {name} failed ({state})"),
        Blocker::PendingCheck { name, state } => {
            format!("check {name} is still running ({state})")
        }
        Blocker::UnfinishedCheck {
            name,
            state,
            bucket,
        } => {
            format!("check {name} did not pass ({state}, {bucket})")
        }
        Blocker::NoChecks => "no check has reported yet".to_string(),
        Blocker::ChecksUnreadable { reason } => format!("the checks could not be read: {reason}"),
        Blocker::UnresolvedThread {
            path,
            line,
            outdated,
            excerpt,
        } => {
            let place = match (path, line) {
                (Some(path), Some(line)) => format!(" at {path}:{line}"),
                (Some(path), None) => format!(" at {path}"),
                _ => String::new(),
            };
            let state = if *outdated { "outdated, " } else { "" };
            match excerpt {
                Some(text) => format!("unresolved review thread{place} ({state}{text})"),
                None => format!("unresolved review thread{place} ({state}no text)"),
            }
        }
        Blocker::ThreadsUnreadable { reason } => {
            format!("the review threads could not be read: {reason}")
        }
        Blocker::UnreadThreads { limit } => {
            format!("more than {limit} review threads, so the list is cut")
        }
    }
}

/// The plan's blockers as text lines, in plan order.
#[must_use]
pub fn blocker_lines(plan: &Plan) -> Vec<String> {
    plan.blockers.iter().map(blocker_text).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr_status::{GhOutput, StatusError};
    use std::sync::Mutex;

    const REPO: &str = "open-software-factory/demo";

    /// A code-host seam that answers three reads and refuses every write.
    struct FakeGh {
        pull_request: String,
        checks: String,
        threads: String,
        calls: Mutex<Vec<String>>,
    }

    impl FakeGh {
        fn new(pull_request: &str, checks: &str, threads: &str) -> Self {
            Self {
                pull_request: pull_request.to_string(),
                checks: checks.to_string(),
                threads: threads.to_string(),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn record(&self, call: &str) {
            self.calls
                .lock()
                .expect("the fake call log is never poisoned")
                .push(call.to_string());
        }
    }

    #[allow(clippy::unused_self)]
    impl GhClient for FakeGh {
        fn run(&self, _args: &[String], _stdin: Option<&str>) -> Result<GhOutput, StatusError> {
            unreachable!("a plan runs no raw command")
        }

        fn view_body(&self, _repo: &str, _pr: &str) -> Result<String, StatusError> {
            unreachable!("a plan reads the body with the pull request")
        }

        fn view_review(&self, _repo: &str, _pr: &str) -> Result<String, StatusError> {
            unreachable!("a plan reads no review decision")
        }

        fn view_pr_info(&self, _repo: &str, _pr: &str) -> Result<String, StatusError> {
            unreachable!("a plan reads no branch-only view")
        }

        fn view_checks(&self, _repo: &str, pr: &str) -> Result<String, StatusError> {
            self.record(&format!("view_checks {pr}"));
            Ok(self.checks.clone())
        }

        fn edit_body(&self, _repo: &str, _pr: &str, _body: &str) -> Result<(), StatusError> {
            unreachable!("a plan never writes")
        }

        fn view_pr_state(&self, _repo: &str, pr: &str) -> Result<String, StatusError> {
            self.record(&format!("view_pr_state {pr}"));
            Ok(self.pull_request.clone())
        }

        fn view_review_threads(&self, _repo: &str, pr: &str) -> Result<String, StatusError> {
            self.record(&format!("view_review_threads {pr}"));
            Ok(self.threads.clone())
        }
    }

    fn pr_json(state: &str, draft: bool, mergeable: &str, body: &str) -> String {
        serde_json::json!({
            "number": 398,
            "state": state,
            "isDraft": draft,
            "mergeable": mergeable,
            "baseRefName": "main",
            "headRefName": "feat/pr-doctor-command",
            "body": body,
            "url": "https://example.invalid/open-software-factory/demo/pull/398",
        })
        .to_string()
    }

    fn checks_json(entries: &[(&str, &str, &str)]) -> String {
        let items: Vec<Value> = entries
            .iter()
            .map(|(name, state, bucket)| {
                serde_json::json!({"name": name, "state": state, "bucket": bucket})
            })
            .collect();
        Value::Array(items).to_string()
    }

    fn threads_json(threads: &[(&str, u64, bool)], in_queue: bool) -> String {
        let nodes: Vec<Value> = threads
            .iter()
            .map(|(path, line, resolved)| {
                serde_json::json!({
                    "isResolved": resolved,
                    "isOutdated": false,
                    "path": path,
                    "line": line,
                    "comments": {"nodes": [{"body": "Fix this."}]},
                })
            })
            .collect();
        serde_json::json!({
            "data": {
                "repository": {
                    "pullRequest": {
                        "isInMergeQueue": in_queue,
                        "reviewThreads": {
                            "pageInfo": {"hasNextPage": false},
                            "nodes": nodes,
                        },
                    },
                },
            },
        })
        .to_string()
    }

    fn reads(pull_request: &str, checks: &str, threads: &str) -> Reads {
        let fake = FakeGh::new(pull_request, checks, threads);
        read(&fake, REPO, "398").expect("the fake answers every read")
    }

    fn plan_of(pull_request: &str, checks: &str, threads: &str) -> Plan {
        plan(&reads(pull_request, checks, threads))
    }

    #[test]
    fn a_clean_pull_request_has_no_blockers() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], false),
        );
        assert_eq!(plan.blockers, Vec::new());
        assert_eq!(plan.stop, None);
        assert_eq!(plan.next_action, "ready for a person to review and merge");
        assert_eq!(plan.schema, SCHEMA);
        assert!(plan.read_only);
        assert_eq!(
            plan.linked_item,
            LinkedItem::Linked {
                reference: format!("{REPO}#12")
            }
        );
    }

    #[test]
    fn a_failed_check_is_a_blocker() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "FAILURE", "fail")]),
            &threads_json(&[], false),
        );
        assert_eq!(
            plan.blockers,
            vec![Blocker::FailedCheck {
                name: "ci".to_string(),
                state: "FAILURE".to_string(),
            }]
        );
        assert_eq!(plan.next_action, "fix the failing check ci");
    }

    #[test]
    fn a_pending_check_is_a_blocker() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "PENDING", "pending")]),
            &threads_json(&[], false),
        );
        assert_eq!(
            plan.blockers,
            vec![Blocker::PendingCheck {
                name: "ci".to_string(),
                state: "PENDING".to_string(),
            }]
        );
    }

    #[test]
    fn an_unresolved_thread_is_a_blocker_and_a_resolved_one_is_not() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[("src/lib.rs", 7, false), ("src/old.rs", 9, true)], false),
        );
        assert_eq!(
            plan.blockers,
            vec![Blocker::UnresolvedThread {
                path: Some("src/lib.rs".to_string()),
                line: Some(7),
                outdated: false,
                excerpt: Some("Fix this.".to_string()),
            }]
        );
    }

    #[test]
    fn a_conflict_is_the_first_blocker() {
        let plan = plan_of(
            &pr_json("OPEN", false, "CONFLICTING", "Issue: #12"),
            &checks_json(&[("ci", "FAILURE", "fail")]),
            &threads_json(&[("src/lib.rs", 7, false)], false),
        );
        assert_eq!(
            plan.blockers.first(),
            Some(&Blocker::MergeConflict {
                base: "main".to_string()
            })
        );
        assert_eq!(
            plan.next_action,
            "rebase the branch onto main and resolve the conflict, or ask a person when the conflict is semantic"
        );
    }

    #[test]
    fn a_draft_stops_before_a_repair() {
        let plan = plan_of(
            &pr_json("OPEN", true, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], false),
        );
        assert_eq!(
            plan.stop,
            Some(Stop::Draft {
                reason: "the pull request is a draft".to_string()
            })
        );
        assert_eq!(
            plan.next_action,
            "ask a person to mark the pull request ready for review, then run the plan again"
        );
    }

    #[test]
    fn a_closed_pull_request_stops_with_its_state() {
        for state in ["CLOSED", "MERGED"] {
            let plan = plan_of(
                &pr_json(state, false, "MERGEABLE", "Issue: #12"),
                &checks_json(&[("ci", "SUCCESS", "pass")]),
                &threads_json(&[], false),
            );
            assert_eq!(
                plan.stop,
                Some(Stop::Closed {
                    state: state.to_string()
                })
            );
            assert!(plan.next_action.contains(state), "{}", plan.next_action);
        }
    }

    #[test]
    fn a_merge_queue_entry_stops() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], true),
        );
        assert_eq!(
            plan.stop,
            Some(Stop::MergeQueue {
                reason: "the pull request is in the merge queue".to_string()
            })
        );
    }

    #[test]
    fn a_human_stop_label_stops_before_a_repair() {
        let text = pr_json("OPEN", false, "MERGEABLE", "Issue: #12");
        let mut value: Value = serde_json::from_str(&text).expect("the fixture parses");
        value
            .as_object_mut()
            .expect("the fixture is an object")
            .insert(
                "labels".to_string(),
                serde_json::json!([{"name": "osf:pr-doctor-stop"}]),
            );
        let plan = plan_of(
            &value.to_string(),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], false),
        );
        assert_eq!(
            plan.stop,
            Some(Stop::HumanStop {
                reason: "the pull request carries the osf:pr-doctor-stop label".to_string(),
            })
        );
        assert!(plan.next_action.contains("osf:pr-doctor-stop"));
    }

    #[test]
    fn no_checks_and_an_unreadable_read_never_look_clean() {
        let built = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[]),
            &threads_json(&[], false),
        );
        assert_eq!(built.blockers, vec![Blocker::NoChecks]);

        let reads = Reads {
            pull_request: parse_pull_request(
                REPO,
                &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            )
            .expect("parses"),
            checks: Err("the token cannot read checks".to_string()),
            threads: Err("the token cannot read threads".to_string()),
        };
        let plan = plan(&reads);
        assert_eq!(
            plan.blockers,
            vec![
                Blocker::ChecksUnreadable {
                    reason: "the token cannot read checks".to_string()
                },
                Blocker::ThreadsUnreadable {
                    reason: "the token cannot read threads".to_string()
                },
            ]
        );
    }

    #[test]
    fn a_missing_linked_item_is_reported_not_treated_as_a_blocker() {
        let plan = plan_of(
            &pr_json("OPEN", false, "MERGEABLE", "No issue named."),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], false),
        );
        assert!(matches!(plan.linked_item, LinkedItem::Missing { .. }));
        assert_eq!(plan.blockers, Vec::new());
    }

    #[test]
    fn the_plan_reads_three_things_and_writes_nothing() {
        let fake = FakeGh::new(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[("ci", "SUCCESS", "pass")]),
            &threads_json(&[], false),
        );
        read(&fake, REPO, "398").expect("reads");
        assert_eq!(
            *fake.calls.lock().expect("lock"),
            vec![
                "view_pr_state 398".to_string(),
                "view_checks 398".to_string(),
                "view_review_threads 398".to_string(),
            ]
        );
    }

    #[test]
    fn the_json_and_text_are_deterministic() {
        let plan = plan_of(
            &pr_json("OPEN", false, "CONFLICTING", "Issue: #12"),
            &checks_json(&[("ci", "FAILURE", "fail")]),
            &threads_json(&[("src/lib.rs", 7, false)], false),
        );
        let first = serde_json::to_string(&plan).expect("serializes");
        let second = serde_json::to_string(&plan).expect("serializes");
        assert_eq!(first, second);
        assert_eq!(render_text(&plan), render_text(&plan));
        assert!(first.contains("\"read_only\":true"), "{first}");
        assert!(
            first.contains("\"schema\":\"osf.pr-doctor.plan.v1\""),
            "{first}"
        );
    }

    #[test]
    fn a_read_that_is_for_another_pull_request_is_refused() {
        let fake = FakeGh::new(
            &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            &checks_json(&[]),
            &threads_json(&[], false),
        );
        let error = read(&fake, REPO, "399").expect_err("wrong number");
        assert!(error.to_string().contains("not 399"), "{error}");
    }

    #[test]
    fn the_thread_reader_marks_a_truncated_list() {
        let text = serde_json::json!({
            "data": {"repository": {"pullRequest": {
                "isInMergeQueue": false,
                "reviewThreads": {
                    "pageInfo": {"hasNextPage": true},
                    "nodes": [],
                },
            }}},
        })
        .to_string();
        let threads = parse_threads(&text).expect("parses");
        assert!(threads.truncated);
        let reads = Reads {
            pull_request: parse_pull_request(
                REPO,
                &pr_json("OPEN", false, "MERGEABLE", "Issue: #12"),
            )
            .expect("parses"),
            checks: Ok(Vec::new()),
            threads: Ok(threads),
        };
        let plan = plan(&reads);
        assert!(plan.blockers.contains(&Blocker::UnreadThreads {
            limit: THREAD_LIMIT
        }));
    }
}
