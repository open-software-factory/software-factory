//! `osf review post`: publish code-review findings on a pull request as one
//! native review, with inline comments at file and line, a short summary
//! body, and a verdict.
//!
//! GitHub refuses a formal review from the pull request's own author. When
//! that happens the same findings post instead as an ordinary comment, with
//! the verdict marked advisory, so a review is never silently lost. The
//! part that decides what to send, and how to react to a refusal, is pure.
//! The one host read left here is [`fetch_diff`], which places findings
//! inline; every other host call goes through the forge.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A byte budget on the final review or comment body. GitHub reads it, and
/// a body over this is refused rather than silently truncated.
pub const BODY_LIMIT: usize = 2000;

/// The most inline comments one GitHub review carries. GitHub accepts a
/// review with a few dozen inline comments but commits it and then returns
/// HTTP 5xx for a larger batch, so findings past this number go into the
/// review body instead.
pub const MAX_INLINE_COMMENTS: usize = 30;

/// One finding, as produced by a review pass.
///
/// A finding with no `line` cannot be anchored inline and is appended to
/// the body instead, under "Findings outside the diff". A finding whose
/// `action` is `dismiss` is never posted at all.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    pub id: String,
    pub path: String,
    pub line: Option<u64>,
    pub severity: String,
    pub action: String,
    pub body: String,
}

/// Why a plan, or the advisory fallback built from it, could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewError {
    NotArray,
    Parse(String),
    BodyTooLong { len: usize, limit: usize },
    AdvisoryTooLong { len: usize, limit: usize },
}

impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReviewError::NotArray => write!(f, "findings must be a JSON array"),
            ReviewError::Parse(e) => write!(f, "cannot read the findings: {e}"),
            ReviewError::BodyTooLong { len, limit } => write!(
                f,
                "the review body is {len} characters once the unanchored findings are appended, \
                 limit is {limit}. Shorten the summary, or give those findings a line."
            ),
            ReviewError::AdvisoryTooLong { len, limit } => write!(
                f,
                "the advisory body is {len} characters, limit is {limit}. Shorten the summary."
            ),
        }
    }
}

impl std::error::Error for ReviewError {}

/// The verdict a review earns: `REQUEST_CHANGES` when a posted finding's
/// action is in the block list or the run failed, `COMMENT` when the run
/// could not run (no quorum, or no reviewer answered), otherwise `APPROVE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    RequestChanges,
    Approve,
    /// A review with no verdict to give. Never an approval.
    Comment,
}

impl Verdict {
    /// The value GitHub's review `event` field expects.
    #[must_use]
    pub const fn as_event(self) -> &'static str {
        match self {
            Verdict::RequestChanges => "REQUEST_CHANGES",
            Verdict::Approve => "APPROVE",
            Verdict::Comment => "COMMENT",
        }
    }
}

/// One inline comment: a finding anchored to a file and line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub path: String,
    pub line: u64,
    pub body: String,
}

/// What a set of findings decided to send: the verdict, the finished body,
/// and the inline comments. Nothing here has touched the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub verdict: Verdict,
    pub body: String,
    pub comments: Vec<Comment>,
    /// Findings that were anchored to the diff but did not fit in the
    /// inline comment batch. They are already listed in [`Plan::body`] and
    /// are rendered into the review body under their own heading.
    pub overflow: Vec<Finding>,
}

/// The lines of each file that a pull request's diff shows on its right
/// (new) side, the only lines GitHub accepts an inline review comment on.
/// A comment on any other path or line makes the whole review fail with
/// HTTP 422.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffLines {
    files: BTreeMap<String, Vec<(u64, u64)>>,
    /// The diff could not be read (GitHub refuses a very large one), so no
    /// line can be shown to be on it.
    unavailable: bool,
}

impl DiffLines {
    /// Reads a unified diff, such as `git diff` or `gh pr diff` prints. Each
    /// hunk header `@@ -a,b +c,d @@` makes lines `c` to `c+d-1` of the new
    /// file commentable, context lines included. A deleted file has no new
    /// side. Renames count under the new path.
    #[must_use]
    pub fn parse(diff: &str) -> Self {
        let mut files: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
        let mut current: Option<String> = None;
        // Lines of the current hunk still to read, on the old and new side.
        let (mut old_left, mut new_left) = (0_u64, 0_u64);
        for line in diff.lines() {
            if old_left > 0 || new_left > 0 {
                // Inside a hunk every line is content, whatever it looks like.
                match line.chars().next() {
                    Some('+') => new_left = new_left.saturating_sub(1),
                    Some('-') => old_left = old_left.saturating_sub(1),
                    Some('\\') => {}
                    _ => {
                        old_left = old_left.saturating_sub(1);
                        new_left = new_left.saturating_sub(1);
                    }
                }
                continue;
            }
            if line.starts_with("diff --git ") {
                current = None;
            } else if let Some(path) = line.strip_prefix("+++ ") {
                let path = path.split('\t').next().unwrap_or(path);
                current = path.strip_prefix("b/").map(str::to_string);
            } else if let Some(rest) = line.strip_prefix("@@ ") {
                let (old, new) = hunk_counts(rest);
                old_left = old.unwrap_or(0);
                new_left = new.map_or(0, |(_, count)| count);
                if let (Some(path), Some((start, count))) = (&current, new) {
                    if count > 0 {
                        files
                            .entry(path.clone())
                            .or_default()
                            .push((start, start + count - 1));
                    }
                }
            }
        }
        DiffLines {
            files,
            unavailable: false,
        }
    }

    /// A diff that could not be read: nothing is on it, so every finding goes
    /// into the review body, and the body says why.
    #[must_use]
    pub fn unavailable() -> Self {
        DiffLines {
            files: BTreeMap::new(),
            unavailable: true,
        }
    }

    /// Whether `line` of `path` is on the diff's right side.
    #[must_use]
    pub fn contains(&self, path: &str, line: u64) -> bool {
        self.files
            .get(path)
            .is_some_and(|ranges| ranges.iter().any(|(a, b)| (*a..=*b).contains(&line)))
    }
}

/// The old line count, and the new start and count, of a hunk header's text
/// after `@@ `: `-a,b +c,d @@`. A count left out means one.
fn hunk_counts(rest: &str) -> (Option<u64>, Option<(u64, u64)>) {
    let side = |sign: char| {
        let word = rest.split_whitespace().find(|w| w.starts_with(sign))?;
        let mut numbers = word.trim_start_matches(sign).split(',');
        let start = numbers.next()?.parse::<u64>().ok()?;
        let count = match numbers.next() {
            Some(n) => n.parse::<u64>().ok()?,
            None => 1,
        };
        Some((start, count))
    };
    (side('-').map(|(_, count)| count), side('+'))
}

/// Splits a comma-separated block list into trimmed, non-empty entries.
#[must_use]
pub fn parse_block_on(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn unanchored_line(f: &Finding) -> String {
    let place = match f.line {
        Some(line) => format!("{}:{line}", f.path),
        None => f.path.clone(),
    };
    format!(
        "- **{}** ({}, {}) `{}`: {}",
        f.id,
        f.severity,
        f.action,
        place,
        f.body.replace('\n', " ")
    )
}

/// The heading over the findings that cannot be inline comments.
const OUTSIDE_HEADING: &str = "\n\n**Findings outside the diff**\n";

/// The heading over findings that are on the diff but past the inline batch.
fn overflow_heading() -> String {
    format!("\n\n**Findings moved out of inline comments (limit {MAX_INLINE_COMMENTS})**\n")
}

/// The marker every review this command posts carries, naming the head
/// commit the review belongs to and fingerprinting its inline comments. It
/// lets a retry find a review GitHub committed before returning HTTP 5xx,
/// without reusing a review whose verdict or comments differ.
const REVIEW_MARKER_PREFIX: &str = "<!-- osf-review head=";
const REVIEW_MARKER_SUFFIX: &str = " -->";

/// The SHA-256 hex of the inline comments in order. Length prefixes keep two
/// comment lists from sharing one byte layout.
fn comments_fingerprint(comments: &[Comment]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"osf-review-comments-v1");
    hasher.update((comments.len() as u64).to_le_bytes());
    for comment in comments {
        let path = comment.path.as_bytes();
        let body = comment.body.as_bytes();
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path);
        hasher.update(comment.line.to_le_bytes());
        hasher.update((body.len() as u64).to_le_bytes());
        hasher.update(body);
    }
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(out, "{byte:02x}").expect("writing to a string never fails");
    }
    out
}

/// The marker for one head commit's review with these inline comments.
#[must_use]
pub fn review_marker(head_sha: &str, comments: &[Comment]) -> String {
    format!(
        "{REVIEW_MARKER_PREFIX}{head_sha} comments={}{REVIEW_MARKER_SUFFIX}",
        comments_fingerprint(comments)
    )
}

/// The words every line counting unshown findings ends with.
const MORE_FINDINGS_MARK: &str = "in the run's saved artifact";

/// The line that says how many findings did not fit.
fn more_findings_line(count: usize) -> String {
    let noun = if count == 1 {
        "finding is"
    } else {
        "findings are"
    };
    format!("\n- {count} more {noun} {MORE_FINDINGS_MARK}")
}

/// Bytes kept for the findings when a long summary has to be cut.
const FINDINGS_BUDGET: usize = 500;

/// `text` cut on a character boundary to `limit` bytes, marked when cut.
fn cut_to_limit(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit.saturating_sub(SUMMARY_CUT.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{SUMMARY_CUT}", text.get(..end).unwrap_or_default())
}

/// Marks a summary that was cut so the findings notice could fit.
const SUMMARY_CUT: &str = "\n(summary shortened to fit)";

/// `summary`, then each non-empty `(heading, findings)` section, listing as
/// many findings as fit in `limit` bytes and counting the rest, with a
/// summary that leaves no room cut on a character boundary and marked, so
/// where a finding points never stops a review from posting.
fn append_finding_sections(
    summary: &str,
    sections: &[(&str, &[&Finding])],
    limit: usize,
) -> String {
    let sections: Vec<(&str, &[&Finding])> = sections
        .iter()
        .copied()
        .filter(|(_, findings)| !findings.is_empty())
        .collect();
    if sections.is_empty() {
        return cut_to_limit(summary, limit);
    }
    let headings: usize = sections.iter().map(|(heading, _)| heading.len()).sum();
    let counts: usize = sections
        .iter()
        .map(|(_, findings)| more_findings_line(findings.len()).len())
        .sum();
    let reserve = headings.saturating_add(counts.max(FINDINGS_BUDGET));
    let room = limit.saturating_sub(reserve);
    let mut body = if summary.len() <= room {
        summary.to_string()
    } else {
        cut_to_limit(summary, room)
    };
    for (index, (heading, findings)) in sections.iter().enumerate() {
        body.push_str(heading);
        let later: usize = sections
            .iter()
            .skip(index + 1)
            .map(|(heading, findings)| heading.len() + more_findings_line(findings.len()).len())
            .sum();
        let current_more = more_findings_line(findings.len()).len();
        let mut shown = 0;
        for finding in *findings {
            let line = unanchored_line(finding);
            let remaining = findings.len() - shown - 1;
            let tail = if remaining == 0 {
                0
            } else {
                more_findings_line(remaining).len()
            };
            let needed = usize::from(shown != 0) + line.len() + tail;
            if body.len() + needed + later + current_more > limit {
                break;
            }
            if shown > 0 {
                body.push('\n');
            }
            body.push_str(&line);
            shown += 1;
        }
        if shown < findings.len() {
            body.push_str(&more_findings_line(findings.len() - shown));
        }
    }
    body
}

/// Decides the verdict, builds the final body, and lays out the inline
/// comments for `findings`. A finding whose action is `dismiss` is dropped
/// before any of this runs; it is never posted anywhere.
///
/// # Errors
/// Never fails today: a body over [`BODY_LIMIT`] bytes is cut on a character
/// boundary and marked, and findings that do not fit are counted. The `Result`
/// stays so a caller handles a future refusal.
pub fn plan_review(
    findings: &[Finding],
    summary: &str,
    block_on: &[String],
) -> Result<Plan, ReviewError> {
    plan_review_for(findings, summary, block_on, None)
}

/// [`plan_review`] for a review run that already decided its overall
/// verdict. The posted event follows that verdict: a run that could not run
/// posts `COMMENT`, never `APPROVE`, and a failed run requests changes. A
/// blocking finding requests changes whatever the run said. `None` decides
/// from the findings alone, as `osf review post` does.
///
/// # Errors
/// Never fails today; see [`plan_review_in_diff`].
pub fn plan_review_for(
    findings: &[Finding],
    summary: &str,
    block_on: &[String],
    overall: Option<crate::reducer::Verdict>,
) -> Result<Plan, ReviewError> {
    plan_review_in_diff(findings, summary, block_on, overall, None)
}

/// [`plan_review_for`], with `diff` naming the lines the pull request's diff
/// shows. A finding whose path or line is not in `diff` cannot be an inline
/// comment, because GitHub refuses the whole review for one; it goes into the
/// body under "Findings outside the diff" with its place named. `None` takes
/// every finding with a line as anchored.
///
/// # Errors
/// Never fails today; see [`plan_review_in_diff`].
pub fn plan_review_in_diff(
    findings: &[Finding],
    summary: &str,
    block_on: &[String],
    overall: Option<crate::reducer::Verdict>,
    diff: Option<&DiffLines>,
) -> Result<Plan, ReviewError> {
    let posted: Vec<&Finding> = findings.iter().filter(|f| f.action != "dismiss").collect();
    let blocking = posted
        .iter()
        .any(|f| block_on.iter().any(|b| b == &f.action));
    let verdict = match overall {
        _ if blocking => Verdict::RequestChanges,
        Some(crate::reducer::Verdict::Fail) => Verdict::RequestChanges,
        Some(crate::reducer::Verdict::CouldNotRun) => Verdict::Comment,
        Some(crate::reducer::Verdict::Pass) | None => Verdict::Approve,
    };

    let anchored = |f: &Finding| match (f.line, diff) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(line), Some(diff)) => diff.contains(&f.path, line),
    };
    let unanchored: Vec<&Finding> = posted.iter().filter(|f| !anchored(f)).copied().collect();
    let anchored_findings: Vec<&Finding> = posted.iter().filter(|f| anchored(f)).copied().collect();
    let inline: Vec<&Finding> = anchored_findings
        .iter()
        .copied()
        .take(MAX_INLINE_COMMENTS)
        .collect();
    let overflow: Vec<&Finding> = anchored_findings
        .iter()
        .copied()
        .skip(MAX_INLINE_COMMENTS)
        .collect();
    let mut body = summary.trim_end_matches('\n').to_string();
    if diff.is_some_and(|d| d.unavailable) && posted.iter().any(|f| f.line.is_some()) {
        body.push_str(
            "\n\n(inline placement was unavailable: the pull request's diff could not be read)",
        );
    }
    let overflow_heading = overflow_heading();
    let sections: Vec<(&str, &[&Finding])> = vec![
        (OUTSIDE_HEADING, unanchored.as_slice()),
        (overflow_heading.as_str(), overflow.as_slice()),
    ];
    // Whatever made the summary long, the review posts: it is cut to the limit.
    body = append_finding_sections(&body, &sections, BODY_LIMIT);

    let comments = inline
        .iter()
        .filter_map(|f| {
            f.line.map(|line| Comment {
                path: f.path.clone(),
                line,
                body: format!("**{}** · {} · {}\n\n{}", f.id, f.severity, f.action, f.body),
            })
        })
        .collect();

    Ok(Plan {
        verdict,
        body,
        comments,
        overflow: overflow.into_iter().cloned().collect(),
    })
}

/// The review body with the head marker in front when `body` does not
/// already carry it, kept within [`BODY_LIMIT`].
#[must_use]
pub fn with_review_marker(body: &str, head_sha: &str, comments: &[Comment]) -> String {
    let marker = review_marker(head_sha, comments);
    if body.contains(&marker) {
        return body.to_string();
    }
    let prefix = format!("{marker}\n\n");
    let room = BODY_LIMIT.saturating_sub(prefix.len());
    format!("{prefix}{}", cut_to_limit(body, room))
}

/// The body of the posted review: the pointer to the managed summary, the
/// findings that overflowed the inline batch under their own heading, and
/// the head marker. Every part stays within [`BODY_LIMIT`].
#[must_use]
pub fn review_body(
    pointer: &str,
    overflow: &[Finding],
    head_sha: &str,
    comments: &[Comment],
) -> String {
    let prefix = format!("{}\n\n", review_marker(head_sha, comments));
    let room = BODY_LIMIT.saturating_sub(prefix.len());
    let heading = overflow_heading();
    let findings: Vec<&Finding> = overflow.iter().collect();
    let sections: [(&str, &[&Finding]); 1] = [(heading.as_str(), findings.as_slice())];
    let content = append_finding_sections(pointer, &sections, room);
    format!("{prefix}{content}")
}

/// Reads a findings file and checks it holds a JSON array of findings.
///
/// # Errors
/// Returns an error if `path` cannot be read, is not JSON, is not a JSON
/// array, or does not match the finding shape.
pub fn load_findings(path: &Path) -> Result<Vec<Finding>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| ReviewError::Parse(e.to_string()).to_string())?;
    if !value.is_array() {
        return Err(ReviewError::NotArray.to_string());
    }
    serde_json::from_value(value).map_err(|e| ReviewError::Parse(e.to_string()).to_string())
}

fn comment_json(comment: &Comment) -> Value {
    json!({
        "path": comment.path,
        "line": comment.line,
        "side": "RIGHT",
        "body": comment.body,
    })
}

/// The request body a GitHub review posts: the head commit, the final
/// body, the verdict event, and every inline comment.
#[must_use]
pub fn payload(head_sha: &str, body: &str, event: &str, comments: &[Comment]) -> Value {
    json!({
        "commit_id": head_sha,
        "body": body,
        "event": event,
        "comments": comments.iter().map(comment_json).collect::<Vec<_>>(),
    })
}

/// One attempt at posting a review or comment: it landed, GitHub refused it
/// because the reviewer and the author share one identity, or it failed
/// for some other reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostAttempt {
    Success {
        id: String,
        state: String,
        url: String,
    },
    RefusedSelfReview,
    /// GitHub returned a 5xx. It may have committed the review before the
    /// error, so the caller checks for a review already carrying the head
    /// marker before treating this as a failure.
    ServerError(String),
    Error(String),
}

/// The three outcomes a caller of `osf review post` can see: a formal
/// review landed, it landed as a fallback comment after a refusal, or
/// nothing landed and this says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Reviewed {
        verdict: Verdict,
        n_inline: usize,
        id: String,
        state: String,
        url: String,
    },
    FallbackComment {
        verdict: Verdict,
        n_inline: usize,
        id: String,
        state: String,
        url: String,
    },
    Rejected(ReviewError),
    PostFailed(String),
}

/// What to do after the first post attempt: either the outcome is already
/// final, or a second, advisory attempt is needed with this payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextStep {
    Done(Outcome),
    RetryAsComment(Value),
}

fn value_to_plain_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_review_value(value: &Value) -> Result<(String, String, String), String> {
    let id = value
        .get("id")
        .map(value_to_plain_string)
        .ok_or_else(|| "gh's response has no id".to_string())?;
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| "gh's response has no state".to_string())?
        .to_string();
    let url = value
        .get("html_url")
        .and_then(Value::as_str)
        .ok_or_else(|| "gh's response has no html_url".to_string())?
        .to_string();
    Ok((id, state, url))
}

fn parse_post_success(text: &str) -> Result<(String, String, String), String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("cannot read gh's response: {e}"))?;
    parse_review_value(&value)
}

/// Whether `text` names an HTTP 5xx status in the forms `gh` prints, such
/// as `(HTTP 502)`, `HTTP 500`, or a JSON `status` field.
fn has_http_5xx(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("http ") {
        let after = &rest[at + "http ".len()..];
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if digits.len() == 3 {
            if let Ok(code) = digits.parse::<u16>() {
                if (500..600).contains(&code) {
                    return true;
                }
            }
        }
        rest = after;
    }
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        for key in ["status", "statusCode", "status_code", "api_error_status"] {
            if let Some(code) = value.get(key).and_then(Value::as_u64) {
                if (500..600).contains(&code) {
                    return true;
                }
            }
        }
    }
    false
}

/// Turns the raw result of one `gh` call into a [`PostAttempt`]. Pure: it
/// never runs a command, so it can be tested with a literal string standing
/// in for whatever `gh` printed.
#[must_use]
pub fn classify_post_result(success: bool, output_text: &str) -> PostAttempt {
    if success {
        return match parse_post_success(output_text) {
            Ok((id, state, url)) => PostAttempt::Success { id, state, url },
            Err(e) => PostAttempt::Error(e),
        };
    }
    if output_text.contains("on your own pull request") {
        PostAttempt::RefusedSelfReview
    } else if has_http_5xx(output_text) {
        PostAttempt::ServerError(output_text.trim().to_string())
    } else {
        PostAttempt::Error(output_text.trim().to_string())
    }
}

/// The review state GitHub reports for a posted review `event`.
fn review_state_for_event(event: &str) -> Result<&'static str, String> {
    match event {
        "APPROVE" => Ok("APPROVED"),
        "REQUEST_CHANGES" => Ok("CHANGES_REQUESTED"),
        "COMMENT" => Ok("COMMENTED"),
        other => Err(format!("unknown review event '{other}'")),
    }
}

/// The inline comments in a review payload built by [`payload`].
fn payload_comments(payload: &Value) -> Result<Vec<Comment>, String> {
    let items = payload
        .get("comments")
        .and_then(Value::as_array)
        .ok_or_else(|| "the review payload has no comments array".to_string())?;
    items
        .iter()
        .map(|item| {
            let path = item
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "a review comment has no path".to_string())?;
            let line = item
                .get("line")
                .and_then(Value::as_u64)
                .ok_or_else(|| "a review comment has no line".to_string())?;
            let body = item
                .get("body")
                .and_then(Value::as_str)
                .ok_or_else(|| "a review comment has no body".to_string())?;
            Ok(Comment {
                path: path.to_string(),
                line,
                body: body.to_string(),
            })
        })
        .collect()
}

/// Finds a review already on the pull request that matches the exact payload:
/// the head commit, the review body, the verdict state, the inline comments
/// named by their fingerprint in the marker, and the viewer as author.
/// `text` is the review list response, either one page or the pages
/// `gh api --paginate --slurp` returns. `viewer_login` is called only when a
/// review matches everything else.
///
/// # Errors
/// Returns a message when the response is not JSON or is not a review list,
/// when the payload lacks the fields [`payload`] writes, or when a matching
/// review has no id, state, or URL.
pub fn find_existing_review(
    text: &str,
    head_sha: &str,
    viewer_login: &dyn Fn() -> Option<String>,
    payload: &Value,
) -> Result<Option<PostAttempt>, String> {
    let expected_body = payload
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| "the review payload has no body".to_string())?;
    let event = payload
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(|| "the review payload has no event".to_string())?;
    let expected_state = review_state_for_event(event)?;
    let expected_comments = payload_comments(payload)?;
    let marker = review_marker(head_sha, &expected_comments);
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("cannot read the reviews: {e}"))?;
    let pages: Vec<&Value> = match &value {
        Value::Array(pages) if pages.iter().all(Value::is_array) => pages.iter().collect(),
        page @ Value::Array(_) => vec![page],
        _ => return Err("the reviews response is not an array".to_string()),
    };
    let mut viewer: Option<Option<String>> = None;
    for page in pages {
        let Some(items) = page.as_array() else {
            return Err("the reviews response is not an array".to_string());
        };
        for item in items {
            if item.get("commit_id").and_then(Value::as_str) != Some(head_sha) {
                continue;
            }
            let body = item.get("body").and_then(Value::as_str).unwrap_or_default();
            if !body.contains(&marker) || body != expected_body {
                continue;
            }
            if item.get("state").and_then(Value::as_str) != Some(expected_state) {
                continue;
            }
            let author = item
                .get("user")
                .and_then(|user| user.get("login"))
                .and_then(Value::as_str);
            let login = viewer.get_or_insert_with(viewer_login);
            let Some(login) = login.as_deref() else {
                continue;
            };
            if author != Some(login) {
                continue;
            }
            let (id, state, url) = parse_review_value(item)?;
            return Ok(Some(PostAttempt::Success { id, state, url }));
        }
    }
    Ok(None)
}

/// Builds the advisory comment payload that follows a self-review refusal:
/// the same findings, the same verdict named but marked advisory, posted
/// as `COMMENT` instead of `REQUEST_CHANGES` or `APPROVE`.
///
/// # Errors
/// Never fails today: the advisory prefix counts against [`BODY_LIMIT`], and a
/// body that no longer fits is cut and marked.
pub fn build_advisory_payload(
    plan: &Plan,
    verdict: Verdict,
    head_sha: &str,
) -> Result<Value, ReviewError> {
    let prefix = format!(
        "**Verdict (advisory): {}** — posted as a comment, because the reviewer and the author \
         share one GitHub identity.\n\n",
        verdict.as_event()
    );
    // The prefix counts against the limit. A body that no longer fits is cut
    // on a character boundary, keeping its last line when that is the notice
    // counting findings that did not fit.
    let (head, tail) = match plan.body.rsplit_once('\n') {
        Some((head, last)) if last.contains(MORE_FINDINGS_MARK) => (head, format!("\n{last}")),
        _ => (plan.body.as_str(), String::new()),
    };
    let room = BODY_LIMIT.saturating_sub(prefix.len() + tail.len());
    let advisory_body = if prefix.len() + plan.body.len() <= BODY_LIMIT {
        format!("{prefix}{}", plan.body)
    } else {
        let mut end = room.saturating_sub(SUMMARY_CUT.len());
        while !head.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{prefix}{}{SUMMARY_CUT}{tail}",
            head.get(..end).unwrap_or_default()
        )
    };
    Ok(payload(head_sha, &advisory_body, "COMMENT", &plan.comments))
}

/// Reacts to the first post attempt: done on success or on an
/// unrecoverable error, or a second attempt is needed as a comment. Pure:
/// takes the attempt as data, never runs `gh` itself.
#[must_use]
pub fn after_first_attempt(attempt: PostAttempt, plan: &Plan, head_sha: &str) -> NextStep {
    match attempt {
        PostAttempt::Success { id, state, url } => NextStep::Done(Outcome::Reviewed {
            verdict: plan.verdict,
            n_inline: plan.comments.len(),
            id,
            state,
            url,
        }),
        PostAttempt::RefusedSelfReview => {
            match build_advisory_payload(plan, plan.verdict, head_sha) {
                Ok(advisory) => NextStep::RetryAsComment(advisory),
                Err(e) => NextStep::Done(Outcome::Rejected(e)),
            }
        }
        PostAttempt::ServerError(e) | PostAttempt::Error(e) => {
            NextStep::Done(Outcome::PostFailed(e))
        }
    }
}

/// Reacts to the second, advisory post attempt. Pure, for the same reason
/// as [`after_first_attempt`].
#[must_use]
pub fn after_fallback_attempt(attempt: PostAttempt, plan: &Plan) -> Outcome {
    match attempt {
        PostAttempt::Success { id, state, url } => Outcome::FallbackComment {
            verdict: plan.verdict,
            n_inline: plan.comments.len(),
            id,
            state,
            url,
        },
        PostAttempt::RefusedSelfReview => {
            Outcome::PostFailed("gh refused the fallback comment as well".to_string())
        }
        PostAttempt::ServerError(e) | PostAttempt::Error(e) => Outcome::PostFailed(e),
    }
}

/// Reads the head commit out of `gh pr view --json headRefOid` output.
///
/// # Errors
/// Returns an error when the JSON cannot be read, or has no non-empty
/// string `headRefOid`.
pub fn parse_head_sha_json(text: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("cannot read the pull request: {e}"))?;
    value
        .get("headRefOid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "the pull request has no head commit".to_string())
}

/// The diff of a pull request, as GitHub shows it.
///
/// # Errors
/// Returns an error if `gh` cannot run or fails.
pub fn fetch_diff(repo: &str, pr: u64) -> Result<DiffLines, String> {
    let output = Command::new("gh")
        .args(["pr", "diff", &pr.to_string(), "--repo", repo])
        .output()
        .map_err(|e| format!("cannot run gh: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "could not read the diff of {repo}#{pr}: {}",
            stderr.trim()
        ));
    }
    Ok(DiffLines::parse(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(id: &str, path: &str, line: Option<u64>, severity: &str, action: &str) -> Finding {
        Finding {
            id: id.to_string(),
            path: path.to_string(),
            line,
            severity: severity.to_string(),
            action: action.to_string(),
            body: format!("body of {id}"),
        }
    }

    fn default_block_on() -> Vec<String> {
        parse_block_on("must-fix,should-fix")
    }

    #[test]
    fn parses_a_comma_separated_block_list() {
        assert_eq!(
            parse_block_on("must-fix, should-fix ,"),
            vec!["must-fix".to_string(), "should-fix".to_string()]
        );
    }

    #[test]
    fn parse_head_sha_json_reads_the_field() {
        assert_eq!(
            parse_head_sha_json(r#"{"headRefOid":"abc123"}"#),
            Ok("abc123".to_string())
        );
    }

    #[test]
    fn parse_head_sha_json_rejects_an_empty_commit() {
        assert!(parse_head_sha_json(r#"{"headRefOid":""}"#).is_err());
    }

    #[test]
    fn classify_post_result_reads_a_successful_response() {
        let text = r#"{"id":42,"state":"APPROVED","html_url":"https://example.invalid/1"}"#;
        assert_eq!(
            classify_post_result(true, text),
            PostAttempt::Success {
                id: "42".to_string(),
                state: "APPROVED".to_string(),
                url: "https://example.invalid/1".to_string(),
            }
        );
    }

    #[test]
    fn classify_post_result_recognizes_the_self_review_refusal() {
        let text = "gh: Review cannot be requested on your own pull request (HTTP 422)";
        assert_eq!(
            classify_post_result(false, text),
            PostAttempt::RefusedSelfReview
        );
    }

    #[test]
    fn classify_post_result_treats_other_failures_as_errors() {
        let text = "gh: rate limited (HTTP 403)";
        assert_eq!(
            classify_post_result(false, text),
            PostAttempt::Error(text.to_string())
        );
    }

    #[test]
    fn classify_post_result_marks_a_server_error_as_ambiguous() {
        for text in [
            "gh: Server Error (HTTP 502)",
            "HTTP 500",
            r#"{"message":"Server Error","status":504}"#,
        ] {
            assert_eq!(
                classify_post_result(false, text),
                PostAttempt::ServerError(text.to_string()),
                "{text}"
            );
        }
    }

    #[test]
    fn find_existing_review_matches_the_head_marker_and_not_another_review() {
        let comments = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix this".to_string(),
        }];
        let marker = review_marker("abc123", &comments);
        let matching_body = format!("pointer\n\n{marker}");
        let expected = payload("abc123", &matching_body, "REQUEST_CHANGES", &comments);
        let text = json!([[
            {"id": 1, "state": "CHANGES_REQUESTED", "html_url": "https://example.invalid/1", "commit_id": "other", "body": matching_body, "user": {"login": "bot"}},
            {"id": 2, "state": "CHANGES_REQUESTED", "html_url": "https://example.invalid/2", "commit_id": "abc123", "body": "no marker", "user": {"login": "bot"}},
            {"id": 3, "state": "CHANGES_REQUESTED", "html_url": "https://example.invalid/3", "commit_id": "abc123", "body": matching_body, "user": {"login": "attacker"}},
            {"id": 4, "state": "CHANGES_REQUESTED", "html_url": "https://example.invalid/4", "commit_id": "abc123", "body": matching_body, "user": {"login": "bot"}}
        ]])
        .to_string();
        assert_eq!(
            find_existing_review(&text, "abc123", &|| Some("bot".to_string()), &expected),
            Ok(Some(PostAttempt::Success {
                id: "4".to_string(),
                state: "CHANGES_REQUESTED".to_string(),
                url: "https://example.invalid/4".to_string(),
            }))
        );
        let never =
            || -> Option<String> { panic!("viewer lookup must wait for a matching review") };
        assert_eq!(
            find_existing_review("[[]]", "abc123", &never, &expected),
            Ok(None)
        );
        assert_eq!(
            find_existing_review("[]", "abc123", &never, &expected),
            Ok(None)
        );
    }

    #[test]
    fn find_existing_review_requires_the_same_verdict() {
        let comments = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix this".to_string(),
        }];
        let marker = review_marker("abc123", &comments);
        let body = format!("pointer\n\n{marker}");
        let expected = payload("abc123", &body, "REQUEST_CHANGES", &comments);
        for state in ["APPROVED", "COMMENTED"] {
            let text = json!([[{
                "id": 5,
                "state": state,
                "html_url": "https://example.invalid/5",
                "commit_id": "abc123",
                "body": body,
                "user": {"login": "bot"}
            }]])
            .to_string();
            assert_eq!(
                find_existing_review(&text, "abc123", &|| Some("bot".to_string()), &expected),
                Ok(None),
                "a review in state {state} must not be reused for REQUEST_CHANGES"
            );
        }
    }

    #[test]
    fn find_existing_review_requires_the_same_inline_comments() {
        let existing_comments = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix this".to_string(),
        }];
        let expected_comments = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix something else".to_string(),
        }];
        let existing_body = format!("pointer\n\n{}", review_marker("abc123", &existing_comments));
        let expected_body = format!("pointer\n\n{}", review_marker("abc123", &expected_comments));
        let expected = payload(
            "abc123",
            &expected_body,
            "REQUEST_CHANGES",
            &expected_comments,
        );
        let text = json!([[{
            "id": 6,
            "state": "CHANGES_REQUESTED",
            "html_url": "https://example.invalid/6",
            "commit_id": "abc123",
            "body": existing_body,
            "user": {"login": "bot"}
        }]])
        .to_string();
        assert_eq!(
            find_existing_review(&text, "abc123", &|| Some("bot".to_string()), &expected),
            Ok(None)
        );
        assert_ne!(
            review_marker("abc123", &existing_comments),
            review_marker("abc123", &expected_comments)
        );
    }

    #[test]
    fn review_marker_fingerprints_every_inline_comment_field() {
        let base = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix this".to_string(),
        }];
        let marker = review_marker("abc123", &base);
        let variants = [
            vec![Comment {
                path: "OTHER.md".to_string(),
                line: 1,
                body: "fix this".to_string(),
            }],
            vec![Comment {
                path: "README.md".to_string(),
                line: 2,
                body: "fix this".to_string(),
            }],
            vec![Comment {
                path: "README.md".to_string(),
                line: 1,
                body: "fix that".to_string(),
            }],
            Vec::new(),
            vec![
                base.first().expect("one base comment").clone(),
                Comment {
                    path: "README.md".to_string(),
                    line: 2,
                    body: "another".to_string(),
                },
            ],
        ];
        for variant in variants {
            assert_ne!(marker, review_marker("abc123", &variant), "{variant:?}");
        }
    }

    #[test]
    fn a_server_error_after_no_committed_review_still_fails_the_post() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        let next = after_first_attempt(
            PostAttempt::ServerError("gh: Server Error (HTTP 502)".to_string()),
            &plan,
            "deadbeef",
        );
        assert_eq!(
            next,
            NextStep::Done(Outcome::PostFailed(
                "gh: Server Error (HTTP 502)".to_string()
            ))
        );
    }

    // A should-fix finding with the default block list gives
    // REQUEST_CHANGES, one inline comment, and the null-line finding in
    // the body.
    #[test]
    fn a_should_fix_finding_blocks_by_default() {
        let findings = vec![
            finding("cor-01", "README.md", Some(1), "major", "should-fix"),
            finding("hyg-01", "AGENTS.md", None, "minor", "maybe-fix"),
        ];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        assert_eq!(plan.verdict, Verdict::RequestChanges);
        assert_eq!(plan.comments.len(), 1);
        let comment = plan.comments.first().expect("one inline comment");
        assert_eq!(comment.path, "README.md");
        assert_eq!(comment.line, 1);
        assert!(
            plan.body.contains("Findings outside the diff"),
            "{}",
            plan.body
        );
    }

    // Blocking only on must-fix gives APPROVE for the same findings.
    #[test]
    fn blocking_only_on_must_fix_approves_a_should_fix_finding() {
        let findings = vec![
            finding("cor-01", "README.md", Some(1), "major", "should-fix"),
            finding("hyg-01", "AGENTS.md", None, "minor", "maybe-fix"),
        ];
        let plan =
            plan_review(&findings, "Summary.\n", &parse_block_on("must-fix")).expect("plans");
        assert_eq!(plan.verdict, Verdict::Approve);
    }

    // A dismissed finding is posted neither inline nor in the body.
    #[test]
    fn a_dismissed_finding_is_dropped_entirely() {
        let findings = vec![
            finding("cor-01", "README.md", Some(1), "major", "should-fix"),
            finding("sec-09", "README.md", Some(2), "major", "dismiss"),
            finding("hyg-09", "AGENTS.md", None, "minor", "dismiss"),
        ];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        assert_eq!(plan.comments.len(), 1);
        assert!(!plan.body.contains("hyg-09"), "{}", plan.body);
    }

    // The limit applies to the final body: a finding that does not fit is
    // counted, and the review still posts with its verdict.
    #[test]
    fn findings_that_do_not_fit_are_counted_not_refused() {
        let mut findings = vec![finding("in-1", "README.md", Some(1), "major", "should-fix")];
        for n in 0..5 {
            findings.push(Finding {
                id: format!("big-{n}"),
                path: "README.md".to_string(),
                line: None,
                severity: "minor".to_string(),
                action: "maybe-fix".to_string(),
                body: "x".repeat(700),
            });
        }
        let summary = "A short review summary. ".repeat(4);
        let plan = plan_review(&findings, &summary, &default_block_on()).expect("plans");
        assert!(plan.body.len() <= BODY_LIMIT, "{}", plan.body.len());
        assert!(plan.body.contains("big-0"), "{}", plan.body);
        assert!(!plan.body.contains("big-4"), "{}", plan.body);
        assert!(
            plan.body
                .contains("more findings are in the run's saved artifact"),
            "{}",
            plan.body
        );
        assert_eq!(plan.verdict, Verdict::RequestChanges);
        assert_eq!(plan.comments.len(), 1);
    }

    #[test]
    fn a_single_finding_too_long_to_fit_is_counted() {
        let findings = vec![Finding {
            id: "big-01".to_string(),
            path: "README.md".to_string(),
            line: None,
            severity: "minor".to_string(),
            action: "maybe-fix".to_string(),
            body: "x".repeat(1900),
        }];
        let summary = "A short review summary. ".repeat(4);
        let plan = plan_review(&findings, &summary, &default_block_on()).expect("plans");
        assert!(plan.body.len() <= BODY_LIMIT);
        assert!(
            plan.body
                .contains("1 more finding is in the run's saved artifact"),
            "{}",
            plan.body
        );
    }

    // A summary over 2,000 bytes is cut, never refused.
    #[test]
    fn a_long_summary_alone_is_cut_to_the_limit() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let long_summary = "x".repeat(2100);
        let plan = plan_review(&findings, &long_summary, &default_block_on()).expect("plans");
        assert!(plan.body.len() <= BODY_LIMIT, "{}", plan.body.len());
        assert!(plan.body.contains("summary shortened"), "{}", plan.body);
        let wide = "😀".repeat(900);
        let plan = plan_review(&findings, &wide, &default_block_on()).expect("plans");
        assert!(plan.body.len() <= BODY_LIMIT, "{}", plan.body.len());
        assert_eq!(plan.verdict, Verdict::RequestChanges);
    }

    // Nothing in the specification exercises the self-review fallback
    // against a network, since a dry run never posts. These tests drive
    // the pure decision the fallback rests on directly.
    #[test]
    fn a_self_review_refusal_falls_back_to_an_advisory_comment() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        let next = after_first_attempt(PostAttempt::RefusedSelfReview, &plan, "deadbeef");
        let NextStep::RetryAsComment(advisory) = next else {
            panic!("expected a fallback comment, got {next:?}");
        };
        assert_eq!(
            advisory.get("event"),
            Some(&Value::String("COMMENT".to_string()))
        );
        let body = advisory
            .get("body")
            .and_then(Value::as_str)
            .expect("body is a string");
        assert!(
            body.starts_with("**Verdict (advisory): REQUEST_CHANGES**"),
            "{body}"
        );
        assert!(body.contains("Summary."), "{body}");
    }

    #[test]
    fn a_successful_fallback_comment_is_reported_as_such() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        let attempt = PostAttempt::Success {
            id: "7".to_string(),
            state: "COMMENTED".to_string(),
            url: "https://example.invalid/7".to_string(),
        };
        let outcome = after_fallback_attempt(attempt, &plan);
        assert_eq!(
            outcome,
            Outcome::FallbackComment {
                verdict: Verdict::RequestChanges,
                n_inline: 1,
                id: "7".to_string(),
                state: "COMMENTED".to_string(),
                url: "https://example.invalid/7".to_string(),
            }
        );
    }

    #[test]
    fn a_successful_first_attempt_is_reported_as_a_review_not_a_fallback() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        let attempt = PostAttempt::Success {
            id: "9".to_string(),
            state: "CHANGES_REQUESTED".to_string(),
            url: "https://example.invalid/9".to_string(),
        };
        let next = after_first_attempt(attempt, &plan, "deadbeef");
        assert_eq!(
            next,
            NextStep::Done(Outcome::Reviewed {
                verdict: Verdict::RequestChanges,
                n_inline: 1,
                id: "9".to_string(),
                state: "CHANGES_REQUESTED".to_string(),
                url: "https://example.invalid/9".to_string(),
            })
        );
    }

    // The advisory prefix counts against the limit: a body that fits on its
    // own but overflows once the prefix is added is cut, not rejected, and the
    // verdict stays in the prefix.
    #[test]
    fn an_advisory_body_that_only_overflows_with_the_prefix_is_cut_not_rejected() {
        let inside = DiffLines::parse(DIFF);
        let outside = DiffLines::parse("");
        let cases = [
            // An inline finding and a summary that nearly fills the body.
            (
                vec![finding("in-1", "src/a.rs", Some(2), "major", "should-fix")],
                1950,
            ),
            // The same finding outside the diff, with a long body that fills the rest.
            (
                vec![Finding {
                    body: "z".repeat(330),
                    ..finding("in-1", "src/a.rs", Some(2), "major", "should-fix")
                }],
                1500,
            ),
        ];
        for (index, (findings, summary_len)) in cases.iter().enumerate() {
            let diff = if index == 0 { &inside } else { &outside };
            let summary = "s".repeat(*summary_len);
            let plan =
                plan_review_in_diff(findings, &summary, &default_block_on(), None, Some(diff))
                    .expect("plans");
            assert!(
                plan.body.len() <= BODY_LIMIT,
                "case {index}: {}",
                plan.body.len()
            );
            assert!(
                plan.body.len() + 130 > BODY_LIMIT,
                "case {index}: {}",
                plan.body.len()
            );
            let next = after_first_attempt(PostAttempt::RefusedSelfReview, &plan, "deadbeef");
            let NextStep::RetryAsComment(payload) = next else {
                panic!("case {index}: expected a comment retry, got {next:?}");
            };
            let body = payload.get("body").and_then(Value::as_str).expect("a body");
            assert!(body.len() <= BODY_LIMIT, "case {index}: {}", body.len());
            assert!(
                body.contains("Verdict (advisory): REQUEST_CHANGES"),
                "{body}"
            );
        }
    }

    #[test]
    fn findings_go_into_the_body_when_the_diff_is_unavailable() {
        let findings = vec![finding("in-1", "src/a.rs", Some(2), "major", "should-fix")];
        let diff = DiffLines::unavailable();
        let plan = plan_review_in_diff(
            &findings,
            "Summary.",
            &default_block_on(),
            None,
            Some(&diff),
        )
        .expect("plans");
        assert_eq!(plan.comments, Vec::<Comment>::new());
        assert!(
            plan.body.contains("inline placement was unavailable"),
            "{}",
            plan.body
        );
        assert!(plan.body.contains("in-1"), "{}", plan.body);
        assert_eq!(plan.verdict, Verdict::RequestChanges);
        let none = plan_review_in_diff(&[], "Summary.", &default_block_on(), None, Some(&diff))
            .expect("plans");
        assert!(!none.body.contains("unavailable"), "{}", none.body);
    }

    #[test]
    fn a_non_refusal_failure_is_reported_as_a_post_failure_not_a_fallback() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        let plan = plan_review(&findings, "Summary.\n", &default_block_on()).expect("plans");
        let next = after_first_attempt(
            PostAttempt::Error("gh: rate limited".to_string()),
            &plan,
            "deadbeef",
        );
        assert_eq!(
            next,
            NextStep::Done(Outcome::PostFailed("gh: rate limited".to_string()))
        );
    }

    // The posted event follows the run's overall verdict: with no reviewer
    // answers there are no findings, and that must never read as approval.
    #[test]
    fn a_run_that_could_not_run_never_approves() {
        let plan = plan_review_for(
            &[],
            "Summary.\n",
            &default_block_on(),
            Some(crate::reducer::Verdict::CouldNotRun),
        )
        .expect("plans");
        assert_eq!(plan.verdict, Verdict::Comment);
        assert_eq!(plan.verdict.as_event(), "COMMENT");
    }

    #[test]
    fn a_passing_run_with_no_blocking_finding_approves() {
        let plan = plan_review_for(
            &[],
            "Summary.\n",
            &default_block_on(),
            Some(crate::reducer::Verdict::Pass),
        )
        .expect("plans");
        assert_eq!(plan.verdict, Verdict::Approve);
    }

    #[test]
    fn a_blocking_finding_requests_changes_whatever_the_run_said() {
        let findings = vec![finding(
            "cor-01",
            "README.md",
            Some(1),
            "major",
            "should-fix",
        )];
        for overall in [crate::reducer::Verdict::Pass, crate::reducer::Verdict::Fail] {
            let plan = plan_review_for(&findings, "Summary.\n", &default_block_on(), Some(overall))
                .expect("plans");
            assert_eq!(plan.verdict, Verdict::RequestChanges);
        }
    }

    #[test]
    fn a_failing_run_requests_changes_even_with_no_posted_finding() {
        let plan = plan_review_for(
            &[],
            "Summary.\n",
            &default_block_on(),
            Some(crate::reducer::Verdict::Fail),
        )
        .expect("plans");
        assert_eq!(plan.verdict, Verdict::RequestChanges);
    }

    #[test]
    fn findings_that_are_not_a_json_array_are_refused() {
        let base = std::env::temp_dir(); // osf: temp-dir allowed, unique per test process
        let dir = base.join(format!(
            "osf-review-test-{}-{}",
            std::process::id(),
            "not-an-array"
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("findings.json");
        std::fs::write(&path, r#"{"id":"not-an-array"}"#).expect("write fixture");
        let err = load_findings(&path).expect_err("not an array");
        assert!(err.contains("must be a JSON array"), "{err}");
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,4 @@\n x\n+y\n z\n w\n@@ -20 +21,2 @@\n-a\n+b\n+c\ndiff --git a/gone.rs b/gone.rs\n--- a/gone.rs\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n";

    #[test]
    fn diff_lines_reads_the_right_side_of_each_hunk() {
        let diff = DiffLines::parse(DIFF);
        assert!(diff.contains("src/a.rs", 1));
        assert!(diff.contains("src/a.rs", 4));
        assert!(!diff.contains("src/a.rs", 5));
        assert!(!diff.contains("src/a.rs", 20));
        assert!(diff.contains("src/a.rs", 21));
        assert!(diff.contains("src/a.rs", 22));
        assert!(!diff.contains("gone.rs", 1));
        assert!(!diff.contains("other.rs", 1));
    }

    #[test]
    fn a_finding_outside_the_diff_goes_into_the_body_not_an_inline_comment() {
        let diff = DiffLines::parse(DIFF);
        let findings = vec![
            finding("in-1", "src/a.rs", Some(2), "major", "should-fix"),
            finding("line-2", "src/a.rs", Some(99), "major", "should-fix"),
            finding("path-3", "src/untouched.rs", Some(1), "minor", "maybe-fix"),
        ];
        let plan = plan_review_in_diff(
            &findings,
            "Summary.",
            &default_block_on(),
            None,
            Some(&diff),
        )
        .expect("plans");
        assert_eq!(plan.comments.len(), 1);
        assert_eq!(plan.comments.first().map(|c| c.line), Some(2));
        assert!(
            plan.body.contains("Findings outside the diff"),
            "{}",
            plan.body
        );
        assert!(plan.body.contains("line-2"), "{}", plan.body);
        assert!(plan.body.contains("src/a.rs:99"), "{}", plan.body);
        assert!(plan.body.contains("path-3"), "{}", plan.body);
        assert!(!plan.body.contains("in-1"), "{}", plan.body);
        // Still blocks: moving a finding to the body never lowers the verdict.
        assert_eq!(plan.verdict, Verdict::RequestChanges);
    }

    #[test]
    fn header_like_added_text_is_content_not_a_file_header() {
        let diff = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n x\n+++ b/other.rs\n-- old\n@@ -10 +11 @@\n-z\n+w\n";
        let lines = DiffLines::parse(diff);
        assert!(lines.contains("a.rs", 1));
        assert!(lines.contains("a.rs", 2));
        assert!(!lines.contains("a.rs", 3));
        assert!(
            lines.contains("a.rs", 11),
            "the second hunk still belongs to a.rs"
        );
        assert!(!lines.contains("other.rs", 1));
        assert!(!lines.contains("other.rs", 11));
    }

    // A summary that posts with an inline finding still posts when that
    // finding moves outside the diff: the summary is cut, the verdict stays.
    #[test]
    fn a_near_limit_summary_still_posts_when_the_finding_moves_outside_the_diff() {
        let summary = "s".repeat(BODY_LIMIT - 10);
        let findings = vec![finding("in-1", "src/a.rs", Some(2), "major", "should-fix")];
        let inside = DiffLines::parse(DIFF);
        let outside = DiffLines::parse("");
        let a = plan_review_in_diff(
            &findings,
            &summary,
            &default_block_on(),
            None,
            Some(&inside),
        )
        .expect("plans inside");
        let b = plan_review_in_diff(
            &findings,
            &summary,
            &default_block_on(),
            None,
            Some(&outside),
        )
        .expect("plans outside");
        assert_eq!(a.comments.len(), 1);
        assert_eq!(b.comments.len(), 0);
        assert!(b.body.len() <= BODY_LIMIT, "{}", b.body.len());
        assert!(b.body.contains("in-1"), "{}", b.body);
        assert!(b.body.contains("summary shortened"), "{}", b.body);
        assert_eq!(a.verdict, b.verdict);
    }

    #[test]
    fn inline_comments_are_capped_and_the_overflow_is_labelled_in_the_body() {
        let diff = DiffLines::parse(DIFF);
        let findings: Vec<Finding> = (1..=35)
            .map(|n| {
                finding(
                    &format!("in-{n}"),
                    "src/a.rs",
                    Some(2),
                    "major",
                    "should-fix",
                )
            })
            .collect();
        let plan = plan_review_in_diff(
            &findings,
            "Summary.",
            &default_block_on(),
            None,
            Some(&diff),
        )
        .expect("plans");
        assert_eq!(plan.comments.len(), MAX_INLINE_COMMENTS);
        assert_eq!(plan.comments.len(), 30);
        assert_eq!(plan.overflow.len(), 5);
        assert_eq!(plan.overflow.first().map(|f| f.id.as_str()), Some("in-31"));
        assert!(
            plan.body.contains("Findings moved out of inline comments"),
            "{}",
            plan.body
        );
        assert!(plan.body.contains("limit 30"), "{}", plan.body);
        assert!(plan.body.contains("in-31"), "{}", plan.body);
        assert!(plan.body.contains("in-35"), "{}", plan.body);
        assert!(!plan.body.contains("in-30"), "{}", plan.body);
        assert!(plan.body.len() <= BODY_LIMIT, "{}", plan.body.len());
        assert_eq!(plan.verdict, Verdict::RequestChanges);

        let body = review_body("See the summary.", &plan.overflow, "abc123", &plan.comments);
        assert!(
            body.starts_with(&review_marker("abc123", &plan.comments)),
            "{body}"
        );
        assert!(body.contains("See the summary."), "{body}");
        assert!(
            body.contains("Findings moved out of inline comments"),
            "{body}"
        );
        assert!(body.contains("in-31"), "{body}");
        assert!(body.contains("in-35"), "{body}");
        assert!(body.len() <= BODY_LIMIT, "{}", body.len());
    }

    #[test]
    fn a_review_body_with_many_overflow_findings_stays_within_the_limit() {
        let diff = DiffLines::parse(DIFF);
        let findings: Vec<Finding> = (1..=120)
            .map(|n| Finding {
                body: "x".repeat(80),
                ..finding(
                    &format!("in-{n}"),
                    "src/a.rs",
                    Some(2),
                    "major",
                    "should-fix",
                )
            })
            .collect();
        let plan = plan_review_in_diff(
            &findings,
            "Summary.",
            &default_block_on(),
            None,
            Some(&diff),
        )
        .expect("plans");
        assert_eq!(plan.comments.len(), 30);
        let body = review_body("See the summary.", &plan.overflow, "abc123", &plan.comments);
        assert!(body.len() <= BODY_LIMIT, "{}", body.len());
        assert!(body.contains("in-31"), "{body}");
        assert!(
            body.contains("more findings are in the run's saved artifact"),
            "{body}"
        );
    }

    #[test]
    fn a_marker_is_added_once_and_the_body_stays_within_the_limit() {
        let comments = vec![Comment {
            path: "README.md".to_string(),
            line: 1,
            body: "fix this".to_string(),
        }];
        let marker = review_marker("abc123", &comments);
        let body = with_review_marker("Summary.", "abc123", &comments);
        assert!(body.starts_with(&marker), "{body}");
        assert_eq!(with_review_marker(&body, "abc123", &comments), body);
        let long = "x".repeat(BODY_LIMIT + 100);
        let cut = with_review_marker(&long, "abc123", &comments);
        assert!(cut.len() <= BODY_LIMIT, "{}", cut.len());
        assert!(cut.starts_with(&marker), "{cut}");
    }
}
