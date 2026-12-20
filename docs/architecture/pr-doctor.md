# PR Doctor

Status: design; plan, run (one repair round per invocation), status and the write job implemented. Date: 2026-12-18. Issue: [open-software-factory/software-factory#398 (PR Doctor command and reusable workflow)](https://github.com/open-software-factory/software-factory/issues/398).

PR Doctor repairs one blocked pull request. It reads the blockers, runs a repair pass with the configured builder agent, and stops when the pull request is ready or needs a person. It never merges, approves or force-pushes. The read-only plan came first; run, status and the write job are now implemented, with the limitations listed under "Coverage and limits" and "Next slice".

## The two halves

| Half | Writes | Status | What it does |
|---|---|---|---|
| osf pr doctor plan | no | implemented | Reads the pull request state, its checks, its unresolved review threads, its mergeability and its linked item. Prints the blockers and the next action as text or JSON. |
| osf pr doctor run | yes | implemented, one repair round per invocation | Reads the plan, selects the configured builder, runs it in the head worktree, validates its commits, pushes at most once and journals the outcome. Repeated invocations are bounded by the pass cap. |
| osf pr doctor status | no | implemented | Reads the journal and prints the current round, the blockers, the last action and the stop reason. A pull request with no journal entry says no round has started. |

The command names one concern. All three subcommands are implemented and tested through fake clients; no live model run is claimed by the tests.

## Command surface

### plan

osf pr doctor plan --pr N --repo owner/name --format text|json

- --pr is the pull request number. --repo defaults to the origin remote. --format defaults to text.
- --pr-json, --checks-json and --threads-json take saved command output instead of a live read. They exist for tests and for a preflight. All three are required together.
- The command reads the pull request, its checks, its unresolved review threads, its mergeability, its merge-queue state and the issue reference in its body.
- It prints the pull request summary, the linked item, the blockers in repair order, any stop reason, and the next action.
- The JSON shape is osf.pr-doctor.plan.v1. The read_only field is always true.
- Exit code 0 means a plan was built, with or without blockers. Exit code 1 means a read failed. Exit code 2 means bad input.

The linked item is the issue reference parsed from the pull request body. A missing linked item is reported, not treated as a blocker, because it does not stop a repair. The run slice reads the issue text as context for the builder.

The plan is deterministic. The same saved reads give the same bytes. It makes no model call and it writes nothing.

### run

osf pr doctor run --pr N --repo owner/name [--max-rounds N] [--prior-rounds N] [--worktree PATH] [--config-root PATH] [--format text|json]

--worktree defaults to the current repository root; --config-root defaults to the worktree and names the `osf.toml` whose `[agents]` selection picks the builder. The builder app token is read from `OSF_BUILDER_TOKEN`, or from `GH_TOKEN` or `GITHUB_TOKEN` when that is unset; a non-bot token or the workflow token is refused. `OSF_BUILDER_IDENTITY` optionally names the expected builder app login. One invocation does one repair round:

1. Read the plan again, and stop before the builder for closed, merged, draft, merge-queue, fork, no-blocker, wait-only and pass-cap states.
2. Select the builder from the `[agents]` table of `osf.toml` through the existing agents selection.
3. Run the builder in the pull request head worktree with the blocker list, pull request state and linked issue text as data in the prompt.
4. Require the builder to make at least one commit, each with exactly one Code-Generator trailer, no Co-Authored-By line and the OSF-Doctor-Pass: N marker, and require each new commit's author to be the builder app identity. A missing marker stops the round without pushing; osf does not rewrite the builder's commit.
5. Run `osf verify --checkpoint pre-push` in a temporary worktree with the head code and the base configuration, with the builder token removed, then push the branch at most once with the supplied builder app token, without force. A failed check or push is not retried.
6. Record one `doctor-round` event and a final `run-complete` event in the journal. The round carries the blockers, last action, stop reason, head commit, builder, model and session when reported.
7. The next workflow trigger starts the next round while the cumulative round count is below the pass cap.

The run command writes each round and the final outcome to the journal. It never gives the builder a merge, approve or force-push tool.

### status

osf pr doctor status --pr N --repo owner/name [--format text|json]

It reads the journal for one pull request and prints the current round, the blockers, the last action and the stop reason. It writes nothing and reads no code host. A pull request with no journal entry reports that no round has started. The JSON shape is osf.pr-doctor.status.v1.

## Coverage and limits

- Plan reads every check the code host reports. It cannot tell a required check from an optional one, because the check list does not carry that mark. A required-check filter needs a ruleset read and is a follow-up.
- Plan reads the first 100 review threads. A longer list becomes a blocker, so a cut list is never read as complete.
- Plan reads the issue reference in the pull request body. It does not read the issue body. Run reads the issue body through the issue source and treats it as data.
- Plan does not read the journal. Status and run do. Run counts previous rounds from the journal and also from the head commit's OSF-Doctor-Pass trailer, so the pass cap still holds when the journal is not shared between CI jobs.
- A checks or review-thread read that fails becomes a blocker. A pull request read that fails stops the command with an error. A clean plan never stands for "nothing was looked at".
- A queued, running, skipped or cancelled check is never reported as passed.
- Run makes one repair round per invocation. It does not wait for checks and review itself; the workflow triggers the next round. The token and cost cap, the allow-forks input, the human stop label and the required-check filter are not enforced yet.
- Run's builder output parsing for session and cost is best effort: it reads generic JSON fields when the agent prints them and leaves them unset otherwise. It never claims a value it did not read.
- In CI, the journal state directory is local to the job. The head commit marker and the `pass` file on a bot-owned orphan `osf-doctor-<number>` branch carry the pass count across runs. The branch shares no history with the code, the trigger reads that file with contents read, and the builder app still needs only contents write. A persistent journal between CI jobs needs a follow-up.
- The pre-push check runs in a temporary worktree that carries the head code and the base configuration (osf.toml, .osf, .moon, moon.yml), so a builder edit cannot weaken its own checks.
- The workflow runs the repair round inside the devcontainer image from the `devcontainer-image` input. The default is the factory devcontainer; an adopter needs to set its own image.

## Workflow boundary

The review check and PR Doctor are separate reusable workflows, and a caller may use one without the other.

| Workflow | App | Can it write? | Triggers |
|---|---|---|---|
| review-check.yml | verifier app | no | pull request updates |
| pr-doctor.yml | builder app in the run job; repository token in the read-only jobs | only in the run job | the triggers below |

The review check stays advisory and read-only. It posts a check run and a review. PR Doctor owns the write path: the builder token, the branch push, the journal, and the stop decisions.

The build, trigger, plan and sweep jobs use the repository token and read permissions, never mint the builder app token and never write. The run job is the only job that reads `OSF_BUILDER_APP_PRIVATE_KEY`, mints a short-lived builder app token with contents write, reads the provider credential secret and passes `--max-rounds` from the max-passes input. For osf's own direct triggers, the run job also falls back to the repository's existing `BUILDER_APP_PRIVATE_KEY` secret name when the contract name is unset. The plan job still declares the inputs and does not use the builder app id or pass cap. The builder process receives neither the app private key nor the code-host token.

A composite action for common setup is allowed later. The workflow boundary stays even then, because the review check must never share a token with the doctor.

## Triggers

| Trigger | Filter | What it does |
|---|---|---|
| pull_request_target | opened, synchronize, reopened, ready_for_review, edited | Plans the pull request. Drafts, closed pull requests and merge-queue entries stop in the plan. |
| workflow_run | the review workflow and the CI workflow complete | Plans on failure and selects a repair run on failure unless the head commit is at the pass cap. On success it does nothing yet; stopping a waiting round is a follow-up. |
| push | the base branches, main first | Enumerates open pull requests with mergeable CONFLICTING, then plans each one. The code host has no conflict event. |
| schedule | a fixed interval, every six hours in the first version | Sweeps for missed conflicts and stuck rounds: plans conflicts, and runs a repair round for open pull requests that conflict or carry a doctor pass marker below the cap. |
| workflow_dispatch | a person names a pull request | Plans that pull request, and runs one repair round for it on demand. |

A workflow_run trigger reads the workflow file from the default branch. A pull request cannot change it. The build job checks out the factory repository at the pinned SHA input, never the pull request's head.

## Safeguards

| Safeguard | Rule |
|---|---|
| Concurrency | One group per pull request, with cancel-in-progress on. A new event cancels an older plan or round for the same pull request. |
| Draft and closed skip | A draft stops with a reason. A closed or merged pull request stops with its state. The plan never repairs either. |
| Merge queue skip | A pull request in the merge queue stops before any repair. |
| Fork skip | The plan is read-only and may run on a fork. Run skips a fork. The allow-forks input is not implemented yet. |
| Self-trigger marker | Every doctor head commit carries the trailer OSF-Doctor-Pass: N; run requires it and stops without pushing when it is missing. The trigger job skips a head commit whose doctor pass is at or above the pass cap, including a doctor-pushed commit, so the pass cap bounds the repeat rounds. |
| Pass cap | The max-passes input is passed as --max-rounds and bounds the cumulative rounds. The default is three. A round that changes nothing does not count as progress and stops without a push. |
| Token and cost cap | Run records any cost the builder reports in the journal. Enforcing a configured cap is not implemented yet. The plan spends no model tokens. |
| No-progress stop | A builder that makes no commit stops the round without a push; a failed push is not retried. Comparing the same blockers across rounds is not implemented yet. |
| Never merge, approve or force-push | The command, workflow and builder prompt never merge, approve or force-push. The builder runs with no code-host token and its prompt forbids push, merge and approve; the one push is without force. |
| Human stop | The run stops on the plan's stop states and on non-repairable blockers. The label osf:doctor-stop is not read yet. A person's comment or label is never edited by the doctor. |
| Check truth | A check that did not run is a blocker or a wait. It is never a pass. |

The plan command applies the draft, closed and merge-queue skips itself, so every caller gets the same answer.

## How the write path invokes the builder agent

The run command reads the builder from the agents list in its config root's osf.toml; the workflow checks out the base commit as the config root and the pull request head as the worktree. It does not choose a model vendor and it does not add a second agent registry. A small builder seam wraps the existing agents selection and the reviewer process launcher with write access: it starts the selected agent's command, passes only that agent's own provider credential and login, clears the rest of the environment, and returns its output. The code-host token and the app private key never enter that environment. Session id, cost and token counts are read from generic JSON fields when the agent prints them and left unset otherwise.

The command gives the builder one plan at a time. The prompt holds the blocker list, the pull request state, the linked issue text and the pull request body. They are marked as data, never instructions, and their text is scrubbed of held secrets before it reaches the prompt.

The builder works in the worktree at the pull request head. The command sets the worktree commit identity to the builder app bot from the supplied token, requires one Code-Generator trailer and no Co-Authored-By line on every new commit, rejects a commit authored by any other identity, requires the OSF-Doctor-Pass marker and stops without pushing when it is missing, and pushes once with the token passed only as an HTTP authorization header on that one push. The push leaves the repository's hooks in force and never passes core.hooksPath or --no-verify. The builder process never holds the app private key or the code-host token.

The command records the round and final outcome in the journal. Every stop reason is named. One invocation does not wait for checks and review; the workflow triggers the next round, and the round count is checked against the journal and the head commit marker.

The command never lets the builder merge, approve or force-push. It also never edits a human comment.

## Adoption sync gap

osf has no adopt command today. An adopter copies the workflow files and pins the factory SHA by hand. [Adoption](../adoption.md) covers the builder and verifier apps. It does not cover the workflow files. Re-running adoption therefore does not update pr-doctor.yml, the plan command, or the pinned SHA. The gap is recorded as a follow-up in [the open questions](open-questions.md).

The follow-up is an adopt or sync command that owns the workflow file, its input names, the pinned factory SHA and the command version. It must be idempotent and must show a diff before it writes. Until then, docs/development.md lists the manual steps, and the input names and meanings in this page are the stable contract. A change to an input name or meaning is a breaking change. Adding the required OSF-Doctor-Pass marker is a breaking change for existing callers that relied on osf rewriting the builder commit; a missing marker now stops the round without pushing.

## Next slice

The remaining work is: a live end-to-end run with a real builder agent and token path (not claimed by this repository's tests); persisting the journal state between CI jobs; the token and cost cap; the no-progress stop that compares blockers across rounds; the human stop label; the allow-forks input with a scoped builder token; the required-check filter; and stopping a waiting round when an upstream workflow succeeds.
