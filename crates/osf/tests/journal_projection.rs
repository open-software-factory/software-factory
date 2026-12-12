//! The journal projections through the real binary: work show, run show and attention.

use osf::journal::{
    self, Actor, Attention, BlockedCause, EvidenceGrade, Journal, Payload, RunOutcome, StateChange,
    WorkItemState,
};
use std::process::Command;

const ITEM: &str = "github:open-software-factory/example#1";

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id())); // osf: temp-dir allowed, one state directory per test process
    std::fs::create_dir_all(&dir).expect("temp dir creates");
    dir
}

fn run(state: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_osf"))
        .args(args)
        .env("OSF_STATE_DIR", state)
        .output()
        .expect("osf runs")
}

fn blocked_run(dir: &std::path::Path) {
    journal::start_run(
        dir,
        "run-1",
        ITEM,
        &Actor::system("test"),
        Some("a title".to_string()),
        None,
    )
    .expect("run starts");
    let mut journal = Journal::open_append(dir, "run-1").expect("append opens");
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
    drop(journal);
    journal::complete_run(dir, "run-1", RunOutcome::Blocked, "needs a person")
        .expect("run completes");
}

#[test]
fn work_show_prints_the_state_and_recap() {
    let dir = temp_dir("osf-cli-work-show");
    blocked_run(&dir);
    let output = run(&dir, &["work", "show", ITEM]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("work: github:open-software-factory/example#1"),
        "{text}"
    );
    assert!(text.contains("state: blocked"), "{text}");
    assert!(text.contains("recap:"), "{text}");
    assert!(text.contains("needs a person"), "{text}");
}

#[test]
fn run_show_folds_events_and_raw_prints_json() {
    let dir = temp_dir("osf-cli-run-show");
    blocked_run(&dir);
    let output = run(&dir, &["run", "show", "run-1"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("run started: a title"), "{text}");
    assert!(text.contains("state: blocked"), "{text}");
    assert!(
        text.contains("run complete: blocked - needs a person"),
        "{text}"
    );
    let raw = run(&dir, &["run", "show", "run-1", "--raw"]);
    assert!(raw.status.success(), "{raw:?}");
    assert!(
        String::from_utf8_lossy(&raw.stdout).contains("\"event_type\""),
        "{raw:?}"
    );
}

#[test]
fn attention_lists_the_blocked_item() {
    let dir = temp_dir("osf-cli-attention");
    blocked_run(&dir);
    let output = run(&dir, &["attention"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("run-1"), "{text}");
    assert!(text.contains("human"), "{text}");
}

#[test]
fn a_broken_chain_is_reported_and_the_command_fails() {
    let dir = temp_dir("osf-cli-broken");
    blocked_run(&dir);
    let path = dir.join("runs/run-1.jsonl");
    let mut text = std::fs::read_to_string(&path).expect("journal reads");
    text.push_str("{\"not\":\"an event\"}\n");
    std::fs::write(&path, text).expect("corrupt journal writes");
    let output = run(&dir, &["work", "show", ITEM]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        !String::from_utf8_lossy(&output.stderr).is_empty(),
        "{output:?}"
    );
}

#[test]
fn run_complete_records_the_cause_for_the_recap() {
    let dir = temp_dir("osf-cli-real-cause");
    journal::start_run(&dir, "run-cause", ITEM, &Actor::system("test"), None, None)
        .expect("run starts");
    let completed = run(
        &dir,
        &[
            "run",
            "complete",
            "--run",
            "run-cause",
            "--outcome",
            "blocked",
            "--cause",
            "dependency",
            "--summary",
            "waiting on the API",
        ],
    );
    assert!(completed.status.success(), "{completed:?}");
    let show = run(&dir, &["work", "show", ITEM]);
    assert!(show.status.success(), "{show:?}");
    let show = String::from_utf8_lossy(&show.stdout);
    assert!(show.contains("cause: dependency"), "{show}");
    assert!(show.contains("blocked: dependency"), "{show}");
    let block = show.split("recap:\n").nth(1).expect("recap block");
    let recap = run(&dir, &["work", "recap", ITEM]);
    assert!(recap.status.success(), "{recap:?}");
    assert_eq!(
        block.trim_end(),
        String::from_utf8_lossy(&recap.stdout).trim_end(),
        "{show}"
    );
}

#[test]
fn a_real_blocked_run_is_blocked_without_a_state_change() {
    let dir = temp_dir("osf-cli-real-blocked");
    journal::start_run(&dir, "run-real", ITEM, &Actor::system("test"), None, None)
        .expect("run starts");
    journal::complete_run(&dir, "run-real", RunOutcome::Blocked, "waiting on a person")
        .expect("run completes");
    let show = run(&dir, &["work", "show", ITEM]);
    assert!(show.status.success(), "{show:?}");
    let text = String::from_utf8_lossy(&show.stdout);
    assert!(text.contains("state: blocked"), "{text}");
    let attention = run(&dir, &["attention"]);
    assert!(attention.status.success(), "{attention:?}");
    assert!(
        String::from_utf8_lossy(&attention.stdout).contains("run-real"),
        "{attention:?}"
    );
}

#[test]
fn a_later_completed_run_clears_an_older_blocked_run() {
    let dir = temp_dir("osf-cli-later-run");
    journal::start_run(&dir, "run-a", ITEM, &Actor::system("test"), None, None)
        .expect("run a starts");
    journal::complete_run(&dir, "run-a", RunOutcome::Blocked, "waiting").expect("run a completes");
    journal::start_run(&dir, "run-b", ITEM, &Actor::system("test"), None, None)
        .expect("run b starts");
    let mut journal = Journal::open_append(&dir, "run-b").expect("append opens");
    journal
        .append(
            &Actor::system("test"),
            2,
            Payload::StateChange(StateChange {
                from: Some(WorkItemState::Blocked),
                to: WorkItemState::InProgress,
                cause: None,
            }),
        )
        .expect("state appends");
    drop(journal);
    journal::complete_run(&dir, "run-b", RunOutcome::Completed, "done").expect("run b completes");
    let attention = run(&dir, &["attention"]);
    assert!(attention.status.success(), "{attention:?}");
    assert!(
        String::from_utf8_lossy(&attention.stdout).trim().is_empty(),
        "{attention:?}"
    );
}

#[test]
fn a_held_run_without_a_complete_is_attention() {
    let dir = temp_dir("osf-cli-held");
    journal::start_run(&dir, "run-held", ITEM, &Actor::system("test"), None, None)
        .expect("run starts");
    let mut journal = Journal::open_append(&dir, "run-held").expect("append opens");
    journal
        .append(
            &Actor::system("test"),
            2,
            Payload::Attention(Attention {
                cause: "dependency".to_string(),
                summary: "needs the API\nand a key".to_string(),
                grade: EvidenceGrade::Observed,
            }),
        )
        .expect("attention appends");
    drop(journal);
    let output = run(&dir, &["attention", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let line = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(line.trim()).expect("valid json");
    assert_eq!(
        value.get("cause").and_then(serde_json::Value::as_str),
        Some("dependency"),
        "{value}"
    );
    assert_eq!(
        value.get("run").and_then(serde_json::Value::as_str),
        Some("run-held"),
        "{value}"
    );
    assert_eq!(
        value.get("summary").and_then(serde_json::Value::as_str),
        Some("needs the API and a key"),
        "{value}"
    );
}

#[test]
fn work_recap_puts_the_blocked_cause_first_and_writes_the_file() {
    let dir = temp_dir("osf-cli-recap");
    blocked_run(&dir);
    let output = run(&dir, &["work", "recap", ITEM]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.starts_with("blocked: human\n  needs a person ["),
        "{text}"
    );
    let path = dir.join("recap.md");
    let written = run(
        &dir,
        &["work", "recap", ITEM, "--out", &path.to_string_lossy()],
    );
    assert!(written.status.success(), "{written:?}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("recap reads"),
        format!("{text}")
    );
}

#[test]
fn work_recap_matches_the_work_show_recap_block() {
    let dir = temp_dir("osf-cli-recap-match");
    blocked_run(&dir);
    let show = run(&dir, &["work", "show", ITEM]);
    assert!(show.status.success(), "{show:?}");
    let show = String::from_utf8_lossy(&show.stdout);
    let block = show.split("recap:\n").nth(1).expect("recap block");
    let recap = run(&dir, &["work", "recap", ITEM]);
    assert!(recap.status.success(), "{recap:?}");
    assert_eq!(
        block.trim_end(),
        String::from_utf8_lossy(&recap.stdout).trim_end(),
        "{show}"
    );
}

#[test]
fn work_recap_uses_an_explicit_cause() {
    let dir = temp_dir("osf-cli-recap-cause");
    journal::start_run(&dir, "run-1", ITEM, &Actor::system("test"), None, None)
        .expect("run starts");
    journal::complete_run(
        &dir,
        "run-1",
        RunOutcome::Blocked,
        "cannot reach the tracker",
    )
    .expect("run completes");
    let output = run(&dir, &["work", "recap", ITEM, "--cause", "capacity"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.starts_with("blocked: capacity\n  cannot reach the tracker ["),
        "{text}"
    );
}
