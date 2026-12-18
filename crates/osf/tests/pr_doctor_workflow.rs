//! Checks on the PR Doctor workflow: the plan and sweep stay read-only, the
//! write job alone mints the builder token, and the self-trigger guards are
//! present.

use std::path::PathBuf;

fn workflow_text() -> String {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/pr-doctor.yml");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn jobs(text: &str) -> Vec<(String, String)> {
    let mut jobs: Vec<(String, String)> = Vec::new();
    let mut in_jobs = false;
    for line in text.lines() {
        if line == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        let is_job_key = line.starts_with("  ")
            && !line.starts_with("   ")
            && line.trim_end().ends_with(':')
            && !line.trim_start().starts_with('#');
        if is_job_key {
            jobs.push((line.trim().trim_end_matches(':').to_string(), String::new()));
        } else if let Some((_, body)) = jobs.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    jobs
}

fn job_body(text: &str, id: &str) -> String {
    jobs(text)
        .into_iter()
        .find(|(job, _)| job == id)
        .unwrap_or_else(|| panic!("no job named {id}"))
        .1
}

#[test]
fn the_plan_and_sweep_jobs_stay_read_only_and_mint_no_token() {
    let text = workflow_text();
    for id in ["build", "trigger", "plan", "sweep"] {
        let body = job_body(&text, id);
        assert!(
            !body.contains("create-github-app-token"),
            "job {id} must not mint a token"
        );
        assert!(
            !body.contains("OSF_BUILDER_TOKEN"),
            "job {id} must not receive the builder token"
        );
        assert!(
            !body.contains("OSF_BUILDER_APP_PRIVATE_KEY"),
            "job {id} must not read the builder app key"
        );
        assert!(
            !body.contains(": write"),
            "job {id} must hold read-only permissions"
        );
    }
}

#[test]
fn only_the_run_job_mints_the_builder_token_and_holds_the_secret() {
    let text = workflow_text();
    assert_eq!(text.matches("create-github-app-token").count(), 1);
    let run = job_body(&text, "run");
    assert!(run.contains("create-github-app-token"), "{run}");
    assert!(
        run.contains("app-id: ${{ inputs.builder-app-id || vars.OSF_BUILDER_APP_ID }}"),
        "{run}"
    );
    assert!(
        run.contains("private-key: ${{ secrets.OSF_BUILDER_APP_PRIVATE_KEY }}"),
        "{run}"
    );
    assert!(run.contains("permission-contents: write"), "{run}");
    assert!(run.contains("OSF_BUILDER_TOKEN: ${{ steps.builder-token.outputs.token }}"));
    assert_eq!(
        text.matches("secrets.OSF_BUILDER_APP_PRIVATE_KEY").count(),
        1,
        "only the run job reads the builder app key"
    );
    assert_eq!(
        text.matches("secrets.OSF_BUILDER_PROVIDER_CREDENTIAL")
            .count(),
        4,
        "the provider credential is mapped only in the run job"
    );
}

#[test]
fn the_trigger_job_has_the_self_trigger_marker_and_actor_skip() {
    let text = workflow_text();
    let trigger = job_body(&text, "trigger");
    assert!(trigger.contains("OSF-Doctor-Pass"), "{trigger}");
    assert!(trigger.contains("\"[bot]\""), "{trigger}");
    assert!(trigger.contains("workflow_run"), "{trigger}");
    assert!(trigger.contains("schedule"), "{trigger}");
    assert!(trigger.contains("workflow_dispatch"), "{trigger}");
    assert!(trigger.contains("MAX_PASSES"), "{trigger}");
    assert!(trigger.contains("has_prs"), "{trigger}");
}

#[test]
fn the_run_job_uses_the_stable_inputs_and_the_head_worktree() {
    let text = workflow_text();
    let run = job_body(&text, "run");
    assert!(run.contains("needs: [build, trigger]"), "{run}");
    assert!(run.contains("matrix: ${{ fromJSON(needs.trigger.outputs.matrix) }}"));
    assert!(
        run.contains("--max-rounds \"${{ inputs.max-passes || 3 }}\""),
        "{run}"
    );
    assert!(
        run.contains("--worktree \"${{ github.workspace }}/pr\""),
        "{run}"
    );
    assert!(
        run.contains("--config-root \"${{ github.workspace }}/base\""),
        "{run}"
    );
    assert!(run.contains("repository: ${{ matrix.head_repo }}"), "{run}");
    assert!(run.contains("ref: ${{ matrix.head_sha }}"), "{run}");
    assert!(run.contains("persist-credentials: false"), "{run}");
    assert!(run.contains("OSF_BUILDER_IDENTITY"), "{run}");
}

#[test]
fn no_job_merges_approves_or_force_pushes() {
    let text = workflow_text();
    for forbidden in [
        "gh pr merge",
        "gh pr review",
        "--approve",
        "--force",
        "force-with-lease",
        "git push --force",
    ] {
        assert!(!text.contains(forbidden), "found `{forbidden}`");
    }
}

#[test]
fn concurrency_is_per_pull_request_and_cancels_stale_work() {
    let text = workflow_text();
    assert!(text.contains("cancel-in-progress: true"));
    assert!(
        text.contains("group: pr-doctor-${{ github.repository }}-${{ github.event.pull_request.number || github.event.workflow_run.pull_requests[0].number || github.event.inputs.pr || github.run_id }}")
    );
    let run = job_body(&text, "run");
    assert!(
        run.contains("group: pr-doctor-run-${{ github.repository }}-${{ matrix.pr }}"),
        "{run}"
    );
}

#[test]
fn every_job_starts_with_harden_runner_and_every_action_is_pinned() {
    let text = workflow_text();
    for (id, body) in jobs(&text) {
        let first_action = body
            .lines()
            .find(|line| line.trim_start().starts_with("uses: "))
            .unwrap_or_else(|| panic!("job {id} uses an action"));
        assert!(
            first_action.contains("step-security/harden-runner@"),
            "job {id} starts with the egress step: {first_action}"
        );
        assert!(
            body.contains("egress-policy: block"),
            "job {id} blocks egress"
        );
    }
    for line in text
        .lines()
        .filter(|l| l.trim_start().starts_with("uses:") || l.contains("- uses:"))
    {
        let at = line
            .split('@')
            .nth(1)
            .unwrap_or_else(|| panic!("unpinned: {line}"));
        let sha: String = at.chars().take_while(char::is_ascii_hexdigit).collect();
        assert_eq!(sha.len(), 40, "pin by full commit SHA: {line}");
    }
}
