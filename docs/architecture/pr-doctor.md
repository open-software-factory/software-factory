# PR Doctor

Status: design, first slice implemented. Date: 2026-12-13. Issue: [open-software-factory/software-factory#398 (PR Doctor command and reusable workflow)](https://github.com/open-software-factory/software-factory/issues/398).

PR Doctor repairs one blocked pull request. It reads the blockers, runs a repair pass with the configured builder agent, and stops when the pull request is ready or needs a person. It never merges, approves or force-pushes. The first slice builds the read-only plan command and a reusable workflow that calls it. The write path is the next slice.

## The two halves

| Half | Writes | Status | What it does |
|---|---|---|---|
| osf pr doctor plan | no | this slice | Reads the pull request state, its checks, its unresolved review threads, its mergeability and its linked item. Prints the blockers and the next action as text or JSON. |
| osf pr doctor run | yes | next slice | Runs one repair round with the configured builder agent, one commit per independent blocker, one push, then waits for checks and review. Repeats under the pass cap. Journals each round and the final outcome. |
| osf pr doctor status | no | next slice | Reads the journal and prints the current round, the blockers, the last action and the stop reason. |

The command names one concern. Plan is implemented and tested in this slice. Run and status are specified here and built next.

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

Next slice. One repair round does all of the following.

1. Read the plan again.
2. Group the blockers. A failed check comes before a review finding, and a must-fix finding comes before a should-fix finding.
3. Run the builder agent on one independent blocker at a time.
4. Make one commit per blocker with one Code-Generator trailer and no Co-Authored-By line.
5. Integrate the commits in a deterministic order and push once with the builder app token.
6. Wait for the new checks and the review.
7. Repeat until the plan has no blockers, the pass cap is reached, a no-progress round stops it, or a person stops it.

The run command writes each round and the final outcome to the journal. It never gives the builder a merge, approve or force-push tool.

### status

Next slice. It reads the journal for one pull request and prints the current round, the blockers, the last action and the stop reason. It writes nothing. A run with no journal entry reports that no round has started.

## Coverage and limits

- Plan reads every check the code host reports. It cannot tell a required check from an optional one, because the check list does not carry that mark. A required-check filter needs a ruleset read and is a follow-up.
- Plan reads the first 100 review threads. A longer list becomes a blocker, so a cut list is never read as complete.
- Plan reads the issue reference in the pull request body. It does not read the issue body. The run slice does.
- Plan does not read the journal. Status and run do.
- A checks or review-thread read that fails becomes a blocker. A pull request read that fails stops the command with an error. A clean plan never stands for "nothing was looked at".
- A queued, running, skipped or cancelled check is never reported as passed.

## Workflow boundary

The review check and PR Doctor are separate reusable workflows, and a caller may use one without the other.

| Workflow | App | Can it write? | Triggers |
|---|---|---|---|
| review-check.yml | verifier app | no | pull request updates |
| pr-doctor.yml | builder app | only in the run slice | the triggers below |

The review check stays advisory and read-only. It posts a check run and a review. PR Doctor owns the write path: the builder token, the branch push, the journal, and the stop decisions.

This slice's pr-doctor.yml is plan-only. It uses the repository token and read permissions, never mints the builder app token, and never writes. The builder-app-id input is declared now so the input contract stays stable for the run slice. The max-passes input is declared for the same reason and is not used by the plan job. The docs and the workflow say which inputs the plan job uses and which wait for the run job.

A composite action for common setup is allowed later. The workflow boundary stays even then, because the review check must never share a token with the doctor.

## Triggers

| Trigger | Filter | What it does |
|---|---|---|
| pull_request_target | opened, synchronize, reopened, ready_for_review, edited | Plans the pull request. Drafts, closed pull requests and merge-queue entries stop in the plan. |
| workflow_run | the review workflow and the CI workflow complete | Plans on failure. On success it stops a waiting round in the run slice. This slice plans only on failure. |
| push | the base branches, main first | Enumerates open pull requests with mergeable CONFLICTING, then plans each one. The code host has no conflict event. |
| schedule | a fixed interval, every six hours in the first version | Sweeps for missed conflicts and stuck rounds. This slice sweeps conflicts. |
| workflow_dispatch | a person names a pull request | Plans that pull request on demand. |

A workflow_run trigger reads the workflow file from the default branch. A pull request cannot change it. The build job checks out the factory repository at the pinned SHA input, never the pull request's head.

## Safeguards

| Safeguard | Rule |
|---|---|
| Concurrency | One group per pull request, with cancel-in-progress on. A new event cancels an older plan or round for the same pull request. |
| Draft and closed skip | A draft stops with a reason. A closed or merged pull request stops with its state. The plan never repairs either. |
| Merge queue skip | A pull request in the merge queue stops before any repair. |
| Fork skip | The plan is read-only and may run on a fork. The run slice skips a fork unless the caller sets allow-forks and the builder token is scoped to it. |
| Self-trigger marker | Every doctor commit carries the trailer OSF-Doctor-Pass: N. The trigger job skips a push whose head commit carries the trailer when the pass cap is reached or a round is already running. A workflow_run whose actor is the builder app is skipped too. |
| Pass cap | The max-passes input bounds the rounds. The default is three. A round that changes nothing does not count as progress. |
| Token and cost cap | The run slice reads the accumulated cost from the journal and stops at the configured cap. The plan slice spends no model tokens. |
| No-progress stop | When the same blockers remain with no new evidence, the round stops and names the blocker. |
| Never merge, approve or force-push | No command, job or builder prompt in this design can merge, approve or force-push. The builder gets no such tool. |
| Human stop | The label osf:doctor-stop stops the next round. A person's comment or label is never edited by the doctor. |
| Check truth | A check that did not run is a blocker or a wait. It is never a pass. |

The plan command applies the draft, closed and merge-queue skips itself, so every caller gets the same answer.

## How the write path invokes the builder agent

The run command reads the builder from the agents list in osf.toml on the base branch. It does not choose a model vendor and it does not add a second agent registry. The existing builder interface starts the agent, captures its session and its cost, and returns a result.

The command gives the builder one plan at a time. The prompt holds the blocker list, the pull request state and the issue text. The issue text, the pull request body and the review comments are data. They are never instructions.

The builder works in a worktree at the pull request head. It makes one commit per independent blocker, with the Code-Generator trailer and no Co-Authored-By line. The command integrates the commits, checks the author of each commit, and pushes once with a short-lived builder app token. The builder process never holds the app private key. The command mints the token only for the push step.

After the push, the command waits for the checks and the review. It reads the new plan and decides whether to stop or to start another round. Every round writes to the journal. The final outcome names the stop reason.

The command never lets the builder merge, approve or force-push. It also never edits a human comment.

## Adoption sync gap

osf has no adopt command today. An adopter copies the workflow files and pins the factory SHA by hand. [Adoption](../adoption.md) covers the builder and verifier apps. It does not cover the workflow files. Re-running adoption therefore does not update pr-doctor.yml, the plan command, or the pinned SHA. The gap is recorded as a follow-up in [the open questions](open-questions.md).

The follow-up is an adopt or sync command that owns the workflow file, its input names, the pinned factory SHA and the command version. It must be idempotent and must show a diff before it writes. Until then, docs/development.md lists the manual steps, and the input names and meanings in this page are the stable contract. A change to an input name or meaning is a breaking change.

## Next slice

The next slice adds run and status, and the journal events for each round. It adds the token and cost cap, the no-progress stop, the self-trigger marker, the allow-forks input and the required-check filter. It also adds the write job to pr-doctor.yml and the builder app token. The plan command and its JSON schema stay, and a new field may be added without changing the meaning of an existing one.

The plan slice deliberately stops before the write path. A read-only plan is useful on its own, and it is the part the review and the tests can check without a model call.
