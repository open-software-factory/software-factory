//! The factory's named jobs, in one list.
//!
//! A job is one repeatable unit of work a person or a platform workflow can
//! start, such as develop or review. This module holds only the names, the
//! entry points and the recorded proof against agents. It starts nothing and
//! reads no configuration, journal or forge.
//!
//! Coverage: the list names the jobs this repository ships an entry point for.
//! It does not prove that a job has run end to end; the `proven` rows hold only
//! recorded evidence, and an empty row means no proof is recorded, never that
//! the job cannot run.

/// One recorded end-to-end proof of a job against an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proven {
    /// The agent name, a member of [`crate::agents::AGENTS`].
    pub agent: &'static str,
    /// The model the proof used, when it is recorded.
    pub model: Option<&'static str>,
    /// Where the proof is recorded, such as an issue, a pull request or a run.
    pub evidence: &'static str,
}

/// One named factory job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    /// The job name a person uses.
    pub name: &'static str,
    /// One sentence saying what the job does.
    pub summary: &'static str,
    /// The skill an agent follows to run it, relative to the repository root.
    pub skill: Option<&'static str>,
    /// The osf command that runs its fixed steps.
    pub command: Option<&'static str>,
    /// End-to-end proofs recorded so far. Empty means none is recorded.
    pub proven: &'static [Proven],
}

/// Every named job in this repository, in the order this project lists them.
///
/// Develop and review stay separate jobs. The list grows only as existing jobs
/// gain an entry point, and every proof row reads the same agent list as the
/// rest of osf.
pub const JOBS: &[Job] = &[
    Job {
        name: "develop",
        summary: "Take one provided work item to reviewable, stacked pull requests.",
        skill: Some("skills/develop/SKILL.md"),
        command: None,
        proven: &[],
    },
    Job {
        name: "review",
        summary: "Review one pull request with the configured reviewers and post the result.",
        skill: None,
        command: Some("osf review run"),
        proven: &[],
    },
    Job {
        name: "pr-doctor",
        summary: "Repair one blocked pull request in rounds bounded by the pass cap.",
        skill: Some("skills/pr-doctor/SKILL.md"),
        command: Some("osf pr doctor"),
        proven: &[],
    },
];
