//! The journal projections through the real binary: work show, run show and attention.

use osf::journal::{
    self, Actor, BlockedCause, Journal, Payload, RunOutcome, StateChange, WorkItemState,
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
