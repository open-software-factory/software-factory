//! The pr doctor plan command's own line: three saved reads go in, one plan
//! comes out, and the command never reaches a code host or writes anything.

use std::path::{Path, PathBuf};
use std::process::Command;

fn osf(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osf"));
    cmd.args(args);
    cmd.env_remove("OSF_CONFIG");
    cmd
}

fn osf_with_state(args: &[&str], state: &Path) -> Command {
    let mut cmd = osf(args);
    cmd.env("OSF_STATE_DIR", state);
    cmd
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("osf-pr-doctor-{name}-{}", std::process::id())); // osf: temp-dir allowed, a throwaway plan fixture
    std::fs::create_dir_all(&dir).expect("create the scratch folder");
    dir
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("write the fixture");
    path
}

fn pr_json(state: &str, draft: bool, mergeable: &str) -> String {
    serde_json::json!({
        "number": 398,
        "state": state,
        "isDraft": draft,
        "mergeable": mergeable,
        "baseRefName": "main",
        "headRefName": "feat/pr-doctor-command",
        "body": "Issue: #398",
        "url": "https://example.invalid/open-software-factory/software-factory/pull/398",
    })
    .to_string()
}

fn checks_json() -> String {
    serde_json::json!([
        {"name": "ci", "state": "FAILURE", "bucket": "fail"},
        {"name": "lint", "state": "SUCCESS", "bucket": "pass"}
    ])
    .to_string()
}

fn threads_json(resolved: bool) -> String {
    serde_json::json!({
        "data": {"repository": {"pullRequest": {
            "isInMergeQueue": false,
            "reviewThreads": {
                "pageInfo": {"hasNextPage": false},
                "nodes": [{
                    "isResolved": resolved,
                    "isOutdated": false,
                    "path": "src/lib.rs",
                    "line": 7,
                    "comments": {"nodes": [{"body": "Fix this."}]}
                }]
            }
        }}}
    })
    .to_string()
}

fn plan_args(dir: &Path, pr: &str, pr_json: &str, checks: &str, threads: &str) -> Vec<String> {
    let pr_path = write(dir, "pr.json", pr_json);
    let checks_path = write(dir, "checks.json", checks);
    let threads_path = write(dir, "threads.json", threads);
    vec![
        "pr".to_string(),
        "doctor".to_string(),
        "plan".to_string(),
        "--repo".to_string(),
        "open-software-factory/software-factory".to_string(),
        "--pr".to_string(),
        pr.to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--pr-json".to_string(),
        pr_path.display().to_string(),
        "--checks-json".to_string(),
        checks_path.display().to_string(),
        "--threads-json".to_string(),
        threads_path.display().to_string(),
    ]
}

fn run(args: &[String]) -> std::process::Output {
    osf(&args.iter().map(String::as_str).collect::<Vec<_>>())
        .output()
        .expect("runs osf")
}

fn field<'a>(value: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    value
        .get(name)
        .unwrap_or_else(|| panic!("the plan has no {name}: {value}"))
}

#[test]
fn the_plan_prints_json_with_every_blocker_and_the_next_action() {
    let dir = scratch("blockers");
    let args = plan_args(
        &dir,
        "398",
        &pr_json("OPEN", false, "CONFLICTING"),
        &checks_json(),
        &threads_json(false),
    );
    let output = run(&args);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let plan: serde_json::Value = serde_json::from_str(&stdout).expect("the plan is JSON");
    assert_eq!(field(&plan, "schema"), "osf.pr-doctor.plan.v1");
    assert_eq!(field(&plan, "read_only"), true);
    assert_eq!(field(field(&plan, "pull_request"), "number"), 398);
    assert_eq!(field(field(&plan, "linked_item"), "kind"), "linked");
    let kinds: Vec<&str> = field(&plan, "blockers")
        .as_array()
        .expect("blockers is an array")
        .iter()
        .map(|blocker| field(blocker, "kind").as_str().expect("a kind"))
        .collect();
    assert_eq!(
        kinds,
        vec!["merge-conflict", "failed-check", "unresolved-thread"]
    );
    assert!(field(&plan, "next_action")
        .as_str()
        .expect("a next action")
        .contains("rebase"));
}

#[test]
fn a_clean_plan_has_no_blockers_and_says_ready() {
    let dir = scratch("clean");
    let checks = serde_json::json!([
        {"name": "ci", "state": "SUCCESS", "bucket": "pass"}
    ])
    .to_string();
    let args = plan_args(
        &dir,
        "398",
        &pr_json("OPEN", false, "MERGEABLE"),
        &checks,
        &threads_json(true),
    );
    let output = run(&args);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(output.status.code(), Some(0));
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).expect("the plan is JSON");
    assert_eq!(field(&plan, "blockers"), &serde_json::json!([]));
    assert_eq!(
        field(&plan, "next_action"),
        "ready for a person to review and merge"
    );
    assert_eq!(field(&plan, "stop"), &serde_json::Value::Null);
}

#[test]
fn a_draft_and_a_closed_pull_request_stop_in_the_json() {
    for (state, draft, kind) in [("OPEN", true, "draft"), ("CLOSED", false, "closed")] {
        let dir = scratch(&format!("{kind}-stop"));
        let args = plan_args(
            &dir,
            "398",
            &pr_json(state, draft, "MERGEABLE"),
            &checks_json(),
            &threads_json(false),
        );
        let output = run(&args);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(output.status.code(), Some(0));
        let plan: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("the plan is JSON");
        assert_eq!(field(field(&plan, "stop"), "kind"), kind);
    }
}

#[test]
fn the_text_plan_names_the_blockers_and_the_next_action() {
    let dir = scratch("text");
    let mut args = plan_args(
        &dir,
        "398",
        &pr_json("OPEN", false, "CONFLICTING"),
        &checks_json(),
        &threads_json(false),
    );
    let at = args
        .iter()
        .position(|arg| arg == "json")
        .expect("the format value");
    *args.get_mut(at).expect("the format value is in range") = "text".to_string();
    let output = run(&args);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("PR Doctor plan for open-software-factory/software-factory#398"),
        "{stdout}"
    );
    assert!(stdout.contains("merge conflict against main"), "{stdout}");
    assert!(
        stdout.contains("next action: rebase the branch onto main"),
        "{stdout}"
    );
}

#[test]
fn a_saved_plan_for_another_pull_request_exits_one() {
    let dir = scratch("wrong-number");
    let args = plan_args(
        &dir,
        "399",
        &pr_json("OPEN", false, "MERGEABLE"),
        &checks_json(),
        &threads_json(false),
    );
    let output = run(&args);
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not 399"), "{stderr}");
}

#[test]
fn a_missing_saved_read_exits_two() {
    let args = vec![
        "pr".to_string(),
        "doctor".to_string(),
        "plan".to_string(),
        "--repo".to_string(),
        "open-software-factory/software-factory".to_string(),
        "--pr".to_string(),
        "398".to_string(),
        "--pr-json".to_string(),
        "/nonexistent/pr.json".to_string(),
        "--checks-json".to_string(),
        "/nonexistent/checks.json".to_string(),
        "--threads-json".to_string(),
        "/nonexistent/threads.json".to_string(),
    ];
    let output = run(&args);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn status_with_no_journal_says_no_round_has_started_and_writes_nothing() {
    let dir = scratch("status-empty");
    let state = dir.join("state");
    std::fs::create_dir_all(&state).expect("create state dir");
    let args = [
        "pr",
        "doctor",
        "status",
        "--repo",
        "open-software-factory/software-factory",
        "--pr",
        "398",
        "--format",
        "json",
    ];
    let output = osf_with_state(&args, &state).output().expect("runs osf");
    assert_eq!(output.status.code(), Some(0));
    let status: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the status is JSON");
    assert_eq!(field(&status, "schema"), "osf.pr-doctor.status.v1");
    assert_eq!(field(&status, "started"), false);
    assert_eq!(field(&status, "round"), &serde_json::Value::Null);
    assert_eq!(field(&status, "blockers"), &serde_json::json!([]));
    assert!(
        !state.join("runs").exists(),
        "status writes no journal file"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn status_reads_the_latest_doctor_round_and_stop_reason() {
    use osf::journal::{Actor, DoctorRound, EventDraft, Journal, Payload};

    let dir = scratch("status-round");
    let state = dir.join("state");
    let journal = Journal::open(&state, "run-1").expect("opens journal");
    journal
        .with_work_item("github:open-software-factory/software-factory#398".to_string())
        .append_draft(EventDraft {
            actor: Actor::system("osf pr doctor"),
            timestamp_ms: 1,
            cost: None,
            payload: Payload::DoctorRound(DoctorRound {
                round: 2,
                blockers: vec!["check ci failed (FAILURE)".to_string()],
                action: "pushed 1 commit(s) to feat/pr-doctor-run".to_string(),
                stop_reason: Some("pushed; waiting for the checks and review".to_string()),
                head_commit: Some("abc123".to_string()),
                builder: Some("example-agent".to_string()),
                model: None,
                session_id: None,
            }),
        })
        .expect("appends the round");
    let args = [
        "pr",
        "doctor",
        "status",
        "--repo",
        "open-software-factory/software-factory",
        "--pr",
        "398",
        "--format",
        "json",
    ];
    let output = osf_with_state(&args, &state).output().expect("runs osf");
    assert_eq!(output.status.code(), Some(0));
    let status: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the status is JSON");
    assert_eq!(field(&status, "started"), true);
    assert_eq!(field(&status, "round"), 2);
    assert_eq!(
        field(&status, "last_action"),
        "pushed 1 commit(s) to feat/pr-doctor-run"
    );
    assert_eq!(
        field(&status, "stop_reason"),
        "pushed; waiting for the checks and review"
    );
    assert_eq!(
        field(&status, "blockers"),
        &serde_json::json!(["check ci failed (FAILURE)"])
    );
    std::fs::remove_dir_all(&dir).ok();
}
