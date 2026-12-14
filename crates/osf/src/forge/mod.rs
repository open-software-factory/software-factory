//! Provider-neutral forge interface: the seam between the factory and a code
//! host. Nothing in this module names a provider, a URL or a command.

pub mod fake;
pub mod report;

pub use report::{report_change, Report, ReportError, ReportRequest, ReviewDraft, Step};

use serde::Serialize;
use std::fmt;

/// Identifies a pull request: `repo` is `owner/name`, and `pr` is the
/// selector string the status commands already accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequestId {
    pub repo: String,
    pub pr: String,
}

/// A branch to create, from an existing commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewBranch {
    pub repo: String,
    pub name: String,
    pub from_sha: String,
}

/// A branch the forge recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Branch {
    pub name: String,
    pub sha: String,
}

/// A pull request to open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewPullRequest {
    pub repo: String,
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
}

/// A review verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Approve,
    RequestChanges,
    /// A review with no verdict to give, such as a run that could not run.
    Comment,
}

impl Verdict {
    /// The event name a forge expects for this verdict.
    #[must_use]
    pub const fn as_event(self) -> &'static str {
        match self {
            Verdict::Approve => "APPROVE",
            Verdict::RequestChanges => "REQUEST_CHANGES",
            Verdict::Comment => "COMMENT",
        }
    }
}

/// One inline review comment at a file and line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewComment {
    pub path: String,
    pub line: u64,
    pub body: String,
}

/// A review to post.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewReview {
    pub pull_request: PullRequestId,
    pub head_sha: String,
    pub verdict: Verdict,
    pub body: String,
    pub comments: Vec<ReviewComment>,
}

/// A review the forge posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PostedReview {
    pub verdict: Verdict,
    pub advisory: bool,
    pub inline: usize,
    pub id: String,
    pub state: String,
    pub url: String,
}

/// The marker every managed review summary carries, so a later round can
/// find the one comment it owns.
pub const REVIEW_SUMMARY_MARKER: &str = "<!-- osf-review-summary -->";

/// One issue comment on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueComment {
    pub id: String,
    pub author: String,
    /// Whether the forge reports the author as a bot account.
    pub author_is_bot: bool,
    pub body: String,
    pub url: String,
}

/// The one managed summary comment after a post, and whether this post made
/// it or replaced an earlier round's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManagedSummary {
    pub id: String,
    pub url: String,
    pub created: bool,
}

/// One check reported by a forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: String,
    pub state: String,
    pub bucket: String,
}

/// The checks a forge reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckStatus {
    pub checks: Vec<Check>,
}

/// The result of a read: found data, found nothing, or could not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadOutcome<T> {
    Found(T),
    Empty,
    Unknown(String),
}

/// A forge operation failed: the forge refused it, or it could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeError {
    Rejected(String),
    Failed(String),
}

impl fmt::Display for ForgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ForgeError::Rejected(text) | ForgeError::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ForgeError {}

/// What an identity may do about verdicts. An empty known list means the
/// identity may post a comment but no verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerdictCapability {
    Known(Vec<Verdict>),
    Unknown(String),
}

/// Whether an identity can read the check status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadCapability {
    Readable,
    Unreadable(String),
    Unknown(String),
}

/// What the current identity may do on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub verdicts: VerdictCapability,
    pub check_status: ReadCapability,
}

/// The seam between the factory and a code host.
pub trait Forge: Send + Sync {
    /// Creates a branch and returns what the forge recorded.
    ///
    /// # Errors
    /// Returns an error when the forge refuses or the operation cannot run.
    fn create_branch(&self, branch: &NewBranch) -> Result<Branch, ForgeError>;

    /// Opens a pull request and returns its identifier.
    ///
    /// # Errors
    /// Returns an error when the forge refuses or the operation cannot run.
    fn open_pull_request(&self, request: &NewPullRequest) -> Result<PullRequestId, ForgeError>;

    /// Replaces the block in a pull request's description.
    ///
    /// # Errors
    /// Returns an error when the description cannot be read or written.
    fn write_status_block(&self, pr: &PullRequestId, block: &str) -> Result<(), ForgeError>;

    /// Posts a review, falling back to a comment on a self-review refusal.
    ///
    /// # Errors
    /// Returns an error when the review is rejected or the post fails.
    fn post_review(&self, request: &NewReview) -> Result<PostedReview, ForgeError>;

    /// Reads a pull request's issue comments, oldest first.
    ///
    /// # Errors
    /// Returns an error when the comments cannot be read.
    fn issue_comments(&self, pr: &PullRequestId) -> Result<Vec<IssueComment>, ForgeError>;

    /// Creates one issue comment on a pull request.
    ///
    /// # Errors
    /// Returns an error when the comment cannot be created.
    fn create_issue_comment(
        &self,
        pr: &PullRequestId,
        body: &str,
    ) -> Result<IssueComment, ForgeError>;

    /// Replaces one issue comment's body.
    ///
    /// # Errors
    /// Returns an error when the comment is gone or cannot be written.
    fn update_issue_comment(
        &self,
        pr: &PullRequestId,
        comment_id: &str,
        body: &str,
    ) -> Result<IssueComment, ForgeError>;

    /// The current identity's login, when the forge can read it.
    fn viewer_login(&self) -> Option<String>;

    /// Reads the check status, telling "could not read" from "found nothing".
    fn read_check_status(&self, pr: &PullRequestId) -> ReadOutcome<CheckStatus>;

    /// Reads the head commit of a pull request.
    fn head_commit(&self, pr: &PullRequestId) -> ReadOutcome<String>;

    /// Reports what the current identity may do on a pull request.
    fn capabilities(&self, pr: &PullRequestId) -> Capabilities;
}

/// The body of the managed summary comment: the stable marker, then the
/// round's summary.
#[must_use]
pub fn review_summary_body(summary: &str) -> String {
    format!("{REVIEW_SUMMARY_MARKER}\n{summary}")
}

/// Whether `comment` is the managed summary. A human comment is never one,
/// even when it copies the marker, and another bot's comment is never one
/// when the forge can report the current login.
fn is_managed_summary(comment: &IssueComment, viewer: Option<&str>) -> bool {
    comment.author_is_bot
        && comment.body.contains(REVIEW_SUMMARY_MARKER)
        && viewer.is_some_and(|login| comment.author == login)
}

/// Whether the forge reported that the comment no longer exists. The list
/// and the update are two calls, so the comment can vanish between them.
fn is_missing_comment(error: &ForgeError) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("404") || text.contains("not found")
}

/// Updates the one managed summary comment in place, or creates it when no
/// comment carries the marker. A missing comment is created again; any other
/// failed update is returned as-is and never falls back to creating a second
/// summary. When no login can be read, an existing managed summary is left
/// alone and the error says why.
///
/// # Errors
/// Returns the forge's error when the comments cannot be read, the managed
/// comment cannot be updated for any reason other than being gone, the login
/// cannot be read while a managed summary exists, or a missing one cannot be
/// created.
pub fn upsert_review_summary(
    forge: &dyn Forge,
    pull_request: &PullRequestId,
    summary: &str,
) -> Result<ManagedSummary, ForgeError> {
    let body = review_summary_body(summary);
    let viewer = forge.viewer_login();
    let comments = forge.issue_comments(pull_request)?;
    if viewer.is_none()
        && comments
            .iter()
            .any(|comment| comment.author_is_bot && comment.body.contains(REVIEW_SUMMARY_MARKER))
    {
        return Err(ForgeError::Failed(
            "cannot read the current login; refusing to update a managed summary".to_string(),
        ));
    }
    if let Some(existing) = comments
        .iter()
        .find(|comment| is_managed_summary(comment, viewer.as_deref()))
    {
        match forge.update_issue_comment(pull_request, &existing.id, &body) {
            Ok(updated) => {
                return Ok(ManagedSummary {
                    id: updated.id,
                    url: updated.url,
                    created: false,
                });
            }
            Err(error) if is_missing_comment(&error) => {}
            Err(error) => return Err(error),
        }
    }
    let created = forge.create_issue_comment(pull_request, &body)?;
    Ok(ManagedSummary {
        id: created.id,
        url: created.url,
        created: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::fake::{Call, FakeForge, Operation};

    struct TinyForge;

    #[allow(clippy::unused_self)]
    impl Forge for TinyForge {
        fn create_branch(&self, _branch: &NewBranch) -> Result<Branch, ForgeError> {
            Ok(Branch {
                name: String::new(),
                sha: String::new(),
            })
        }

        fn open_pull_request(
            &self,
            _request: &NewPullRequest,
        ) -> Result<PullRequestId, ForgeError> {
            Ok(PullRequestId {
                repo: String::new(),
                pr: String::new(),
            })
        }

        fn write_status_block(&self, _pr: &PullRequestId, _block: &str) -> Result<(), ForgeError> {
            Ok(())
        }

        fn post_review(&self, _request: &NewReview) -> Result<PostedReview, ForgeError> {
            Ok(PostedReview {
                verdict: Verdict::Approve,
                advisory: false,
                inline: 0,
                id: String::new(),
                state: String::new(),
                url: String::new(),
            })
        }

        fn issue_comments(&self, _pr: &PullRequestId) -> Result<Vec<IssueComment>, ForgeError> {
            Ok(Vec::new())
        }

        fn create_issue_comment(
            &self,
            _pr: &PullRequestId,
            _body: &str,
        ) -> Result<IssueComment, ForgeError> {
            Err(ForgeError::Failed("unused".to_string()))
        }

        fn update_issue_comment(
            &self,
            _pr: &PullRequestId,
            _comment_id: &str,
            _body: &str,
        ) -> Result<IssueComment, ForgeError> {
            Err(ForgeError::Failed("unused".to_string()))
        }

        fn viewer_login(&self) -> Option<String> {
            None
        }

        fn read_check_status(&self, _pr: &PullRequestId) -> ReadOutcome<CheckStatus> {
            ReadOutcome::Empty
        }

        fn head_commit(&self, _pr: &PullRequestId) -> ReadOutcome<String> {
            ReadOutcome::Found("cafe1234".to_string())
        }

        fn capabilities(&self, _pr: &PullRequestId) -> Capabilities {
            Capabilities {
                verdicts: VerdictCapability::Known(Vec::new()),
                check_status: ReadCapability::Readable,
            }
        }
    }

    #[test]
    fn verdict_as_event_names_the_forge_event() {
        assert_eq!(Verdict::Approve.as_event(), "APPROVE");
        assert_eq!(Verdict::RequestChanges.as_event(), "REQUEST_CHANGES");
        assert_eq!(Verdict::Comment.as_event(), "COMMENT");
    }

    #[test]
    fn forge_error_display_prints_the_inner_text_only() {
        assert_eq!(
            ForgeError::Rejected("refused".to_string()).to_string(),
            "refused"
        );
        assert_eq!(
            ForgeError::Failed("failed".to_string()).to_string(),
            "failed"
        );
    }

    #[test]
    fn serde_output_is_plain_json() {
        assert_eq!(
            serde_json::to_string(&Verdict::RequestChanges).expect("serializes"),
            r#""request-changes""#
        );
        assert_eq!(
            serde_json::to_string(&ReadOutcome::<Check>::Unknown("boom".to_string()))
                .expect("serializes"),
            r#"{"unknown":"boom"}"#
        );
        let capabilities = Capabilities {
            verdicts: VerdictCapability::Known(vec![Verdict::Approve]),
            check_status: ReadCapability::Unreadable("not accessible".to_string()),
        };
        assert_eq!(
            serde_json::to_string(&capabilities).expect("serializes"),
            r#"{"verdicts":{"known":["approve"]},"check_status":{"unreadable":"not accessible"}}"#
        );
    }

    #[test]
    fn the_module_text_names_no_provider() {
        let text = include_str!("mod.rs").to_lowercase();
        let banned = [["git", "hub"].concat(), ["g", "h"].concat()];
        let words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        for word in banned {
            assert!(
                !words.contains(&word.as_str()),
                "the provider-neutral module must not name a provider"
            );
        }
    }

    #[test]
    fn the_trait_is_object_safe() {
        let forge = TinyForge;
        let dynamic: &dyn Forge = &forge;
        let id = PullRequestId {
            repo: "open-software-factory/demo".to_string(),
            pr: "1".to_string(),
        };
        assert!(matches!(dynamic.read_check_status(&id), ReadOutcome::Empty));
    }

    fn summary_pr() -> PullRequestId {
        PullRequestId {
            repo: "open-software-factory/demo".to_string(),
            pr: "7".to_string(),
        }
    }

    fn bot_comment(id: &str, body: &str) -> IssueComment {
        IssueComment {
            id: id.to_string(),
            author: "osf[bot]".to_string(),
            author_is_bot: true,
            body: body.to_string(),
            url: format!("https://example.invalid/comment/{id}"),
        }
    }

    #[test]
    fn the_summary_marker_is_stable() {
        assert_eq!(REVIEW_SUMMARY_MARKER, "<!-- osf-review-summary -->");
    }

    #[test]
    fn a_first_post_creates_the_managed_summary() {
        let forge = FakeForge::new();
        let summary = upsert_review_summary(&forge, &summary_pr(), "Round 1\nverdict: pass")
            .expect("creates the summary");
        assert!(summary.created);
        let comments = forge.comments();
        assert_eq!(comments.len(), 1, "one summary comment: {comments:?}");
        let comment = comments.first().expect("one summary comment");
        assert_eq!(comment.id, summary.id);
        assert_eq!(
            comment.body,
            "<!-- osf-review-summary -->\nRound 1\nverdict: pass"
        );
    }

    #[test]
    fn a_second_post_updates_the_same_comment() {
        let forge = FakeForge::new();
        let first = upsert_review_summary(&forge, &summary_pr(), "Round 1").expect("creates");
        let second = upsert_review_summary(&forge, &summary_pr(), "Round 2").expect("updates");
        assert!(!second.created);
        assert_eq!(first.id, second.id);
        let comments = forge.comments();
        assert_eq!(comments.len(), 1, "no second summary: {comments:?}");
        let comment = comments.first().expect("one summary comment");
        assert!(comment.body.contains("Round 2"));
        assert!(!comment.body.contains("Round 1"));
    }

    #[test]
    fn a_human_comment_with_the_marker_is_never_edited() {
        let forge = FakeForge::new();
        let human = IssueComment {
            author: "a-person".to_string(),
            author_is_bot: false,
            ..bot_comment("9", "<!-- osf-review-summary -->\nnot the bot's")
        };
        forge.seed_comment(human.clone());
        let summary = upsert_review_summary(&forge, &summary_pr(), "Round 1").expect("creates");
        assert!(summary.created);
        let comments = forge.comments();
        assert_eq!(
            comments.len(),
            2,
            "a new comment, not an edit: {comments:?}"
        );
        assert_eq!(comments.first(), Some(&human));
        assert!(
            !forge
                .calls()
                .iter()
                .any(|call| matches!(call, Call::UpdateIssueComment { .. })),
            "never updates a human comment"
        );
    }

    #[test]
    fn another_bots_comment_with_the_marker_is_never_edited() {
        let forge = FakeForge::new();
        let other = IssueComment {
            author: "another-reviewer[bot]".to_string(),
            ..bot_comment("8", "<!-- osf-review-summary -->\ntheir summary")
        };
        forge.seed_comment(other.clone());
        let summary = upsert_review_summary(&forge, &summary_pr(), "Round 1").expect("creates");
        assert!(summary.created);
        let comments = forge.comments();
        assert_eq!(
            comments.len(),
            2,
            "a new comment, not an edit: {comments:?}"
        );
        assert_eq!(comments.first(), Some(&other));
    }

    #[test]
    fn a_vanished_summary_is_created_again() {
        let forge = FakeForge::new();
        let first = upsert_review_summary(&forge, &summary_pr(), "Round 1").expect("creates");
        forge.remove_comment(&first.id);
        let second = upsert_review_summary(&forge, &summary_pr(), "Round 2").expect("creates");
        assert!(second.created);
        assert_ne!(first.id, second.id);
        assert_eq!(forge.comments().len(), 1);
    }

    #[test]
    fn a_failed_update_is_reported_and_creates_no_duplicate() {
        let forge = FakeForge::new().fail(
            Operation::UpdateIssueComment,
            ForgeError::Failed("the summary could not be written".to_string()),
        );
        forge.seed_comment(bot_comment("1", "<!-- osf-review-summary -->\nRound 1"));
        let error = upsert_review_summary(&forge, &summary_pr(), "Round 2")
            .expect_err("reports the update failure");
        assert_eq!(
            error,
            ForgeError::Failed("the summary could not be written".to_string())
        );
        assert_eq!(forge.comments().len(), 1, "no duplicate was created");
        assert!(
            !forge
                .calls()
                .iter()
                .any(|call| matches!(call, Call::CreateIssueComment { .. })),
            "a failed update never falls back to a create"
        );
    }

    #[test]
    fn a_comment_that_vanishes_before_the_update_is_created_again() {
        let forge = FakeForge::new().fail(
            Operation::UpdateIssueComment,
            ForgeError::Failed("HTTP 404: Not Found".to_string()),
        );
        forge.seed_comment(bot_comment(
            "1",
            "<!-- osf-review-summary -->
Round 1",
        ));
        let summary = upsert_review_summary(&forge, &summary_pr(), "Round 2")
            .expect("recreates the vanished summary");
        assert!(summary.created);
        assert!(
            forge
                .calls()
                .iter()
                .any(|call| matches!(call, Call::CreateIssueComment { .. })),
            "a missing comment is created again"
        );
    }

    #[test]
    fn an_unknown_viewer_refuses_to_edit_a_managed_summary() {
        let forge = FakeForge::new().with_viewer(None);
        forge.seed_comment(bot_comment(
            "1",
            "<!-- osf-review-summary -->
Round 1",
        ));
        let error = upsert_review_summary(&forge, &summary_pr(), "Round 2")
            .expect_err("refuses without a login");
        assert!(error.to_string().contains("refusing to update"), "{error}");
    }
}
