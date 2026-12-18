//! The review result as a person reads it: a Markdown table for a GitHub
//! review body or comment, and a plain-text block for a terminal.
//!
//! The journal keeps its own JSON events; this module never changes what the
//! reducer decided, only how the decision is shown.

use std::fmt::Write as _;

/// Which status one lens's row carries, in words as well as a marker, so the
/// table reads without colour and for a screen reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// The lens reached its quorum and found no blocker.
    Pass,
    /// The lens found a blocker or a must-fix finding.
    Fail,
    /// The lens never reached quorum, or a reviewer could not build it.
    CouldNotRun,
    /// Every reviewer that could answer sat this lens out, such as for the
    /// builder's own family.
    Skipped,
}

impl RowStatus {
    /// The marker and the word together, such as `✅ pass`.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "✅ pass",
            Self::Fail => "❌ fail",
            Self::CouldNotRun => "⚠️ could-not-run",
            Self::Skipped => "⏭️ skipped",
        }
    }
}

/// What one reviewer did on a lens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewerOutcome {
    /// It answered the lens, whether or not its answer counted.
    Answered,
    /// It was left out on purpose.
    Skipped,
    /// It was tried or named but gave no answer.
    CouldNotRun,
}

/// One reviewer's part in a lens, as the table names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerPart {
    /// The harness's name, such as `codex`.
    pub name: String,
    /// The model the roster pinned, when it pinned one.
    pub model: Option<String>,
    /// What it did on the lens.
    pub outcome: ReviewerOutcome,
}

impl ReviewerPart {
    /// The cell text: the harness, its explicit state on the lens, and the
    /// model when it answered and the roster pinned one.
    #[must_use]
    pub fn label(&self) -> String {
        match self.outcome {
            ReviewerOutcome::Answered => match &self.model {
                Some(model) => format!("{}: answered ({model})", self.name),
                None => format!("{}: answered (model not pinned)", self.name),
            },
            ReviewerOutcome::Skipped => format!("{}: skipped", self.name),
            ReviewerOutcome::CouldNotRun => format!("{}: could not run", self.name),
        }
    }
}

/// One lens's result, the row the table renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRow {
    /// The lens's status.
    pub status: RowStatus,
    /// The configured lens name.
    pub lens: String,
    /// One or two lines on what the lens checked.
    pub checked: String,
    /// Every reviewer the lens drew on.
    pub reviewers: Vec<ReviewerPart>,
    /// The skip, could-not-run or failure reason. Empty on a pass.
    pub reason: String,
    /// Score and policy detail for a person at a terminal. Not part of the
    /// GitHub table, whose status column is only the status.
    pub detail: String,
}

/// The column headings of the GitHub table.
const HEADER: &str = "| Status | Lens | What it checked | Reviewer / model | Reason |\n\
                      | --- | --- | --- | --- | --- |\n";

/// The review result as a GitHub-flavoured Markdown table.
///
/// Every cell is one line and every pipe inside a cell is escaped, so the
/// table stays valid in a review body and in a comment whatever a reason or a
/// model name holds.
#[must_use]
pub fn markdown(rows: &[ReviewRow]) -> String {
    let mut out = String::from(HEADER);
    for row in rows {
        let reviewers = reviewer_cell(row);
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            cell(row.status.label()),
            cell(&row.lens),
            cell(&row.checked),
            reviewers,
            cell(&row.reason)
        );
    }
    if !rows.is_empty() {
        let _ = write!(out, "\n{}\n", reviewer_note(rows));
    }
    out
}

/// The review result for a terminal: one short block per lens, with the
/// reason only when there is one.
#[must_use]
pub fn terminal(rows: &[ReviewRow]) -> String {
    let mut out = String::new();
    for row in rows {
        let detail = row.detail.trim();
        if detail.is_empty() {
            let _ = writeln!(out, "{}  {}", row.status.label(), row.lens);
        } else {
            let _ = writeln!(out, "{}  {} ({detail})", row.status.label(), row.lens);
        }
        let _ = writeln!(out, "   checked: {}", one_line(&row.checked));
        let _ = writeln!(out, "   reviewer: {}", reviewer_line(row));
        if !row.reason.trim().is_empty() {
            let _ = writeln!(out, "   reason: {}", one_line(&row.reason));
        }
    }
    if !rows.is_empty() {
        let _ = writeln!(out, "\n{}", reviewer_note(rows));
    }
    out
}

/// The note under the table and the terminal blocks: who answered, and that
/// the reviewers that did not answer decided no lens status.
fn reviewer_note(rows: &[ReviewRow]) -> String {
    let mut answered: Vec<&str> = Vec::new();
    for row in rows {
        for part in &row.reviewers {
            if part.outcome == ReviewerOutcome::Answered
                && !answered.iter().any(|name| *name == part.name)
            {
                answered.push(&part.name);
            }
        }
    }
    let names = if answered.is_empty() {
        "none".to_string()
    } else {
        answered.join(", ")
    };
    format!(
        "Reviewers that answered: {names}. Reviewers that did not answer \
         (could not run or skipped) did not decide the lens status."
    )
}

/// The reviewer column, with each reviewer on its own line in Markdown.
fn reviewer_cell(row: &ReviewRow) -> String {
    if row.reviewers.is_empty() {
        return "none".to_string();
    }
    row.reviewers
        .iter()
        .map(|part| cell(&part.label()))
        .collect::<Vec<_>>()
        .join("<br>")
}

/// The reviewer column for the terminal, with each reviewer separated by a
/// semicolon instead of a Markdown line break.
fn reviewer_line(row: &ReviewRow) -> String {
    if row.reviewers.is_empty() {
        return "none".to_string();
    }
    row.reviewers
        .iter()
        .map(ReviewerPart::label)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `text` as one Markdown table cell: no newline, no unescaped pipe, no raw
/// HTML, and runs of whitespace collapsed to one space.
fn cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        match ch {
            '\r' => {}
            ' ' | '\t' | '\n' => {
                if !space && !out.is_empty() {
                    out.push(' ');
                }
                space = true;
            }
            '\\' => {
                out.push_str("\\\\");
                space = false;
            }
            '|' => {
                out.push_str("\\|");
                space = false;
            }
            '&' => {
                out.push_str("&amp;");
                space = false;
            }
            '<' => {
                out.push_str("&lt;");
                space = false;
            }
            '>' => {
                out.push_str("&gt;");
                space = false;
            }
            _ => {
                out.push(ch);
                space = false;
            }
        }
    }
    out.trim_end().to_string()
}

/// `text` on one line for the terminal, with runs of whitespace collapsed.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, model: Option<&str>, outcome: ReviewerOutcome) -> ReviewerPart {
        ReviewerPart {
            name: name.to_string(),
            model: model.map(str::to_string),
            outcome,
        }
    }

    fn row(status: RowStatus, reason: &str) -> ReviewRow {
        ReviewRow {
            status,
            lens: "correctness".to_string(),
            checked: "Whether the change does what its code implies.".to_string(),
            reviewers: vec![part(
                "codex",
                Some("example-code-1"),
                ReviewerOutcome::Answered,
            )],
            reason: reason.to_string(),
            detail: String::new(),
        }
    }

    #[test]
    fn a_pass_row_names_the_status_in_words_and_leaves_the_reason_empty() {
        let table = markdown(&[row(RowStatus::Pass, "")]);
        assert!(table.contains("| ✅ pass | correctness |"), "{table}");
        assert!(
            table.contains("codex: answered (example-code-1)"),
            "{table}"
        );
        assert!(table.contains("|  |\n"), "{table}");
    }

    #[test]
    fn a_fail_row_carries_its_reason() {
        let table = markdown(&[row(RowStatus::Fail, "2 blocker findings")]);
        assert!(table.contains("| ❌ fail |"), "{table}");
        assert!(table.contains("| 2 blocker findings |"), "{table}");
    }

    #[test]
    fn a_skipped_row_says_skipped_and_names_the_skip_reason() {
        let mut row = row(
            RowStatus::Skipped,
            "skipped: same model family as the builder (example)",
        );
        row.reviewers = vec![part("claude", None, ReviewerOutcome::Skipped)];
        let table = markdown(&[row]);
        assert!(table.contains("| ⏭️ skipped |"), "{table}");
        assert!(table.contains("claude: skipped"), "{table}");
        assert!(
            table.contains("same model family as the builder"),
            "{table}"
        );
        assert!(
            table.contains(
                "Reviewers that answered: none. Reviewers that did not answer \
                 (could not run or skipped) did not decide the lens status."
            ),
            "{table}"
        );
    }

    #[test]
    fn a_could_not_run_row_says_could_not_run_and_carries_the_error() {
        let mut row = row(RowStatus::CouldNotRun, "no family answered 2 rounds");
        row.reviewers = vec![part("codex", None, ReviewerOutcome::CouldNotRun)];
        let table = markdown(&[row]);
        assert!(table.contains("| ⚠️ could-not-run |"), "{table}");
        assert!(table.contains("codex: could not run"), "{table}");
        assert!(table.contains("no family answered 2 rounds"), "{table}");
    }

    #[test]
    fn two_reviewers_on_one_lens_share_one_row() {
        let mut row = row(RowStatus::Pass, "");
        row.reviewers = vec![
            part("codex", Some("example-code-1"), ReviewerOutcome::Answered),
            part("claude", Some("example-code-2"), ReviewerOutcome::Answered),
        ];
        let table = markdown(&[row]);
        assert_eq!(table.matches("| correctness |").count(), 1, "{table}");
        assert!(
            table.contains("codex: answered (example-code-1)<br>claude: answered (example-code-2)"),
            "{table}"
        );
    }

    #[test]
    fn one_answering_and_two_unavailable_reviewers_keep_the_lens_status_and_say_who_decided_it() {
        let mut row = row(RowStatus::Pass, "");
        row.reviewers = vec![
            part("claude", Some("example-model"), ReviewerOutcome::Answered),
            part("opencode", None, ReviewerOutcome::CouldNotRun),
            part("codex", None, ReviewerOutcome::Skipped),
        ];
        let table = markdown(&[row.clone()]);
        assert!(table.contains("| ✅ pass | correctness |"), "{table}");
        assert!(
            table.contains("claude: answered (example-model)"),
            "{table}"
        );
        assert!(table.contains("opencode: could not run"), "{table}");
        assert!(table.contains("codex: skipped"), "{table}");
        assert!(
            table.contains(
                "Reviewers that answered: claude. Reviewers that did not answer \
                 (could not run or skipped) did not decide the lens status."
            ),
            "{table}"
        );
        let text = terminal(&[row]);
        assert!(text.contains("claude: answered (example-model)"), "{text}");
        assert!(text.contains("opencode: could not run"), "{text}");
        assert!(text.contains("codex: skipped"), "{text}");
        assert!(text.contains("Reviewers that answered: claude."), "{text}");
    }

    #[test]
    fn all_reviewers_unavailable_says_none_answered_and_keeps_the_status() {
        let mut row = row(RowStatus::CouldNotRun, "no family answered 2 rounds");
        row.reviewers = vec![
            part("claude", None, ReviewerOutcome::CouldNotRun),
            part("opencode", None, ReviewerOutcome::CouldNotRun),
        ];
        let table = markdown(&[row]);
        assert!(table.contains("| ⚠️ could-not-run |"), "{table}");
        assert!(table.contains("claude: could not run"), "{table}");
        assert!(table.contains("opencode: could not run"), "{table}");
        assert!(
            table.contains(
                "Reviewers that answered: none. Reviewers that did not answer \
                 (could not run or skipped) did not decide the lens status."
            ),
            "{table}"
        );
    }

    #[test]
    fn an_unanswered_reviewer_does_not_turn_a_fail_row_into_could_not_run() {
        let mut row = row(RowStatus::Fail, "2 blocker findings");
        row.reviewers = vec![
            part("claude", Some("example-model"), ReviewerOutcome::Answered),
            part("opencode", None, ReviewerOutcome::CouldNotRun),
        ];
        let table = markdown(&[row.clone()]);
        assert!(table.contains("| ❌ fail |"), "{table}");
        assert!(
            table.contains("claude: answered (example-model)"),
            "{table}"
        );
        assert!(table.contains("opencode: could not run"), "{table}");
        assert!(table.contains("| 2 blocker findings |"), "{table}");
        assert!(terminal(&[row]).contains("Reviewers that answered: claude."));
    }

    #[test]
    fn a_reason_with_table_syntax_is_escaped_and_stays_on_one_row() {
        let table = markdown(&[row(RowStatus::Fail, "a | b\nc <script>&\nnext")]);
        assert!(
            table.contains("a \\| b c &lt;script&gt;&amp; next"),
            "{table}"
        );
        let body = table
            .lines()
            .skip(2)
            .take_while(|line| line.starts_with('|'))
            .collect::<Vec<_>>();
        assert_eq!(body.len(), 1, "{table}");
    }

    #[test]
    fn a_redacted_reason_keeps_the_removal_marker_and_nothing_after_it() {
        let table = markdown(&[row(
            RowStatus::CouldNotRun,
            "the output held [removed: a secret this job holds]",
        )]);
        assert!(
            table.contains("[removed: a secret this job holds]"),
            "{table}"
        );
    }

    #[test]
    fn terminal_keeps_the_detail_and_puts_each_field_on_its_own_line() {
        let mut row = row(RowStatus::Pass, "");
        row.detail = "score 0.95, interim policy: one family available".to_string();
        let text = terminal(&[row]);
        assert!(
            text.contains(
                "✅ pass  correctness (score 0.95, interim policy: one family available)"
            ),
            "{text}"
        );
        assert!(text.contains("   checked: Whether"), "{text}");
        assert!(
            text.contains("   reviewer: codex: answered (example-code-1)"),
            "{text}"
        );
        assert!(!text.contains("reason:"), "{text}");
    }

    #[test]
    fn terminal_shows_a_reason_when_there_is_one() {
        let text = terminal(&[row(RowStatus::Fail, "2 blocker findings")]);
        assert!(text.contains("   reason: 2 blocker findings"), "{text}");
    }
}
