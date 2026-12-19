//! Characterization tests for the three `osf` commands that will move behind
//! a forge interface: `review post`, `pr status apply`, and `pr status
//! refresh`. A fake `gh` shell script sits first on `PATH`; nothing here
//! reaches the network or a real `gh`.
//! Added coverage: update call list, failed-edit text, too-long advisory, empty stderr.

mod common;

use common::{isolated_home, run_osf_with_env, TempRepo};
use osf::review::{review_marker, Comment};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

/// One fake `gh` for every test: it logs each call's argv, saves the stdin of
/// each `api` call, and answers from the fixture files the test writes.
const FAKE_GH_SCRIPT: &str = r#"#!/usr/bin/env bash
set -euo pipefail
dir="${FAKE_GH_DIR:?FAKE_GH_DIR is set by the test}"
calls="$dir/calls"
stdin_dir="$dir/stdin"
if [ "$1" = "pr" ] && [ "$2" = "diff" ]; then
  printf '%s\n' 'diff --git a/src/lib.rs b/src/lib.rs' '--- a/src/lib.rs' '+++ b/src/lib.rs' '@@ -1,1 +1,10 @@' ' a' '+b' '+c' '+d' '+e' '+f' '+g' '+h' '+i' '+j'
  exit 0
fi
printf '%s\n' "$*" >> "$calls"

if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  case "$*" in
    *"--json headRefOid")
      printf '%s\n' '{"headRefOid":"cafe1234"}'
      exit 0
      ;;
    *"--json body -q .body")
      if [ -f "$dir/view-body-fail" ]; then
        cat "$dir/view-body-fail" >&2
        exit 1
      fi
      cat "$dir/body"
      exit 0
      ;;
    *"--json body,baseRefName,headRefName")
      cat "$dir/pr-info.json"
      exit 0
      ;;
    *"--json reviewDecision,reviews,comments")
      printf '%s\n' '{"reviewDecision":"","reviews":[],"comments":[]}'
      exit 0
      ;;
  esac
fi

if [ "$1" = "pr" ] && [ "$2" = "checks" ]; then
  if [ -f "$dir/checks-fail" ]; then
    cat "$dir/checks-fail" >&2
    exit 1
  fi
  if [ -f "$dir/checks.json" ]; then
    cat "$dir/checks.json"
    exit 0
  fi
fi

if [ "$1" = "pr" ] && [ "$2" = "edit" ]; then
  if [ -f "$dir/edit-fail" ]; then
    cat "$dir/edit-fail" >&2
    exit 1
  fi
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--body-file" ]; then
      cp "$arg" "$dir/out"
      exit 0
    fi
    prev="$arg"
  done
fi

if [ "$1" = "api" ] && [ "$2" = "graphql" ]; then
  printf '%s\n' 'osf[bot]'
  exit 0
fi

if [ "$1" = "api" ] && [ "$2" = "--paginate" ] && [ "$3" = "--slurp" ]; then
  case "$*" in
    *"/pulls/"*"/reviews"*)
      n=0
      if [ -f "$dir/reviews-count" ]; then
        n=$(cat "$dir/reviews-count")
      fi
      n=$((n + 1))
      printf '%s' "$n" > "$dir/reviews-count"
      if [ -f "$dir/reviews-$n.json" ]; then
        cat "$dir/reviews-$n.json"
      elif [ -f "$dir/reviews.json" ]; then
        cat "$dir/reviews.json"
      else
        printf '%s\n' '[[]]'
      fi
      ;;
    *)
      if [ -f "$dir/issue-comments.json" ]; then
        cat "$dir/issue-comments.json"
      else
        printf '%s\n' '[[]]'
      fi
      ;;
  esac
  exit 0
fi

if [ "$1" = "api" ] && [ "$2" = "--method" ] && [ "$3" = "POST" ]; then
  n=0
  if [ -f "$dir/summary-count" ]; then
    n=$(cat "$dir/summary-count")
  fi
  n=$((n + 1))
  printf '%s' "$n" > "$dir/summary-count"
  cat > "$stdin_dir/summary-$n.json"
  if [ -f "$dir/summary-create-fail" ]; then
    cat "$dir/summary-create-fail" >&2
    exit 1
  fi
  printf '%s\n' '[[{"id":100,"body":"<!-- osf-review-summary -->","user":{"login":"osf[bot]","type":"Bot"},"html_url":"https://example.invalid/c/100"}]]' > "$dir/issue-comments.json"
  printf '%s\n' '{"id":100,"body":"<!-- osf-review-summary -->","user":{"login":"osf[bot]","type":"Bot"},"html_url":"https://example.invalid/c/100"}'
  exit 0
fi

if [ "$1" = "api" ] && [ "$2" = "--method" ] && [ "$3" = "PATCH" ]; then
  n=0
  if [ -f "$dir/summary-count" ]; then
    n=$(cat "$dir/summary-count")
  fi
  n=$((n + 1))
  printf '%s' "$n" > "$dir/summary-count"
  cat > "$stdin_dir/summary-$n.json"
  if [ -f "$dir/summary-update-fail" ]; then
    cat "$dir/summary-update-fail" >&2
    exit 1
  fi
  printf '%s\n' '{"id":100,"body":"<!-- osf-review-summary -->","user":{"login":"osf[bot]","type":"Bot"},"html_url":"https://example.invalid/c/100"}'
  exit 0
fi

if [ "$1" = "api" ] && [ "$2" = "-X" ] && [ "$3" = "POST" ]; then
  n=0
  if [ -f "$dir/api-count" ]; then
    n=$(cat "$dir/api-count")
  fi
  n=$((n + 1))
  printf '%s' "$n" > "$dir/api-count"
  cat > "$stdin_dir/api-$n.json"
  if [ "$n" = "1" ] && [ -f "$dir/api-fail" ]; then
    cat "$dir/api-fail" >&2
    exit 1
  fi
  if [ "$n" = "1" ]; then
    printf '%s\n' '{"id":42,"state":"CHANGES_REQUESTED","html_url":"https://example.invalid/r/42"}'
  else
    printf '%s\n' '{"id":43,"state":"COMMENTED","html_url":"https://example.invalid/r/43"}'
  fi
  exit 0
fi

echo "fake gh: unrecognized args" >&2
exit 1
"#;

const FINDINGS_JSON: &str = r#"[
  {"id":"cor-01","path":"src/lib.rs","line":10,"severity":"major","action":"should-fix","body":"Fix the loop."},
  {"id":"hyg-01","path":"AGENTS.md","severity":"minor","action":"maybe-fix","body":"Add a note."}
]"#;
const SUMMARY_MARKDOWN: &str = "Summary line.\n";
const MANAGED_SUMMARY_BODY: &str = "Summary line.\n\n**Findings outside the diff**\n- **hyg-01** (minor, maybe-fix) `AGENTS.md`: Add a note.";
const REVIEW_POINTER: &str = "The review summary is kept in [the managed summary comment](https://example.invalid/c/100) and is updated in place.";
const DRY_RUN_POINTER: &str = "The review summary is kept in the managed summary comment on this pull request and is updated in place.";
const COMMENT_BODY: &str = "**cor-01** · major · should-fix\n\nFix the loop.";

fn default_review_comments() -> Vec<Comment> {
    vec![Comment {
        path: "src/lib.rs".to_string(),
        line: 10,
        body: COMMENT_BODY.to_string(),
    }]
}

fn default_review_marker() -> String {
    review_marker("cafe1234", &default_review_comments())
}

const APPLY_BODY: &str = "Existing text.\n";
const STATUS_BLOCK: &str = concat!(
    "<!-- osf:status:start head=abc1234 -->\n",
    "### Status at `abc1234`\n",
    "\n",
    "| Check | Result | Details |\n",
    "|---|---|---|\n",
    "| **CI** | ✅ passed | all 1 passed |\n",
    "<!-- osf:status:end -->\n",
);
const PASSING_CHECKS: &str = r#"[{"name":"lint","state":"SUCCESS","bucket":"pass"}]"#;
const FAILING_CHECKS: &str = r#"[{"name":"lint","state":"SUCCESS","bucket":"pass"},{"name":"rust","state":"FAILURE","bucket":"fail"}]"#;

/// A fake `gh` on its own `PATH` entry, plus the calls log, saved `api`
/// stdin, and the answer files the script reads.
struct FakeGh {
    dir: PathBuf,
    body: PathBuf,
    pr_info: PathBuf,
    out: PathBuf,
    calls: PathBuf,
    stdin_dir: PathBuf,
}

impl FakeGh {
    fn new(name: &str, initial_body: &str) -> Self {
        let base = std::env::temp_dir(); // osf: temp-dir allowed, unique per test name
        let dir = base.join(format!("osf-forge-callers-{name}"));
        let _ = fs::remove_dir_all(&dir);
        let stdin_dir = dir.join("stdin");
        fs::create_dir_all(&stdin_dir).expect("fake gh stdin dir creates");
        let script = dir.join("gh");
        fs::write(&script, FAKE_GH_SCRIPT).expect("fake gh script writes");
        let mut perms = fs::metadata(&script)
            .expect("fake gh metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("fake gh chmod");
        let fake = FakeGh {
            body: dir.join("body"),
            pr_info: dir.join("pr-info.json"),
            out: dir.join("out"),
            calls: dir.join("calls"),
            stdin_dir,
            dir,
        };
        fake.set_body(initial_body);
        fake
    }

    /// Writes the description the fake `gh pr view` answers with, both to the
    /// plain body file and to the `body,baseRefName,headRefName` JSON file.
    fn set_body(&self, body: &str) {
        fs::write(&self.body, body).expect("body fixture writes");
        let info = serde_json::json!({
            "body": body,
            "baseRefName": "main",
            "headRefName": "feature",
        });
        fs::write(&self.pr_info, info.to_string()).expect("pr info fixture writes");
    }

    fn set_checks(&self, json: &str) {
        fs::write(self.dir.join("checks.json"), json).expect("checks fixture writes");
    }

    fn fail_checks(&self, stderr: &str) {
        fs::write(self.dir.join("checks-fail"), stderr).expect("checks failure fixture writes");
    }

    fn fail_body_view(&self, stderr: &str) {
        fs::write(self.dir.join("view-body-fail"), stderr).expect("body failure fixture writes");
    }

    fn fail_edit(&self, stderr: &str) {
        fs::write(self.dir.join("edit-fail"), stderr).expect("edit failure fixture writes");
    }

    fn fail_first_api(&self, stderr: &str) {
        fs::write(self.dir.join("api-fail"), stderr).expect("api failure fixture writes");
    }

    fn set_issue_comments(&self, json: &str) {
        fs::write(self.dir.join("issue-comments.json"), json).expect("comments fixture writes");
    }

    fn fail_summary_update(&self, stderr: &str) {
        fs::write(self.dir.join("summary-update-fail"), stderr)
            .expect("summary update failure fixture writes");
    }

    fn set_reviews(&self, json: &str) {
        fs::write(self.dir.join("reviews.json"), json).expect("reviews fixture writes");
    }

    fn set_review_page(&self, page: u32, json: &str) {
        fs::write(self.dir.join(format!("reviews-{page}.json")), json)
            .expect("reviews page fixture writes");
    }

    fn run_osf(&self, workdir: &Path, home: &Path, args: &[&str]) -> Output {
        let ambient = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{ambient}", self.dir.display());
        let fake_dir = self.dir.to_str().expect("fake gh dir is utf-8");
        run_osf_with_env(
            workdir,
            home,
            &[("PATH", path.as_str()), ("FAKE_GH_DIR", fake_dir)],
            args,
        )
    }

    fn calls(&self) -> String {
        fs::read_to_string(&self.calls).unwrap_or_default()
    }

    fn saved_stdin(&self, call: usize) -> String {
        fs::read_to_string(self.stdin_dir.join(format!("api-{call}.json")))
            .expect("gh api saved its stdin")
    }

    fn saved_summary_stdin(&self, call: usize) -> String {
        fs::read_to_string(self.stdin_dir.join(format!("summary-{call}.json")))
            .expect("the fake gh saved the summary stdin")
    }

    fn written_body(&self) -> String {
        fs::read_to_string(&self.out).expect("gh pr edit wrote an out file")
    }
}

impl Drop for FakeGh {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        stdout_text(output),
        stderr_text(output)
    );
}

/// Writes the shared findings and summary fixtures and drives `osf review
/// post` against the fake, with any extra flags appended.
fn review_post(fake: &FakeGh, home: &Path, extra: &[&str]) -> Output {
    let findings = fake.dir.join("findings.json");
    let summary = fake.dir.join("summary.md");
    fs::write(&findings, FINDINGS_JSON).expect("findings fixture writes");
    fs::write(&summary, SUMMARY_MARKDOWN).expect("summary fixture writes");
    let mut args = vec![
        "review",
        "post",
        "open-software-factory/demo",
        "7",
        findings.to_str().expect("a utf-8 path"),
        summary.to_str().expect("a utf-8 path"),
    ];
    args.extend_from_slice(extra);
    fake.run_osf(&fake.dir, home, &args)
}

/// The same as [`review_post`], but writes `summary` instead of the shared one.
fn review_post_with_summary(fake: &FakeGh, home: &Path, summary: &str, extra: &[&str]) -> Output {
    let findings = fake.dir.join("findings.json");
    let summary_path = fake.dir.join("summary.md");
    fs::write(&findings, FINDINGS_JSON).expect("findings fixture writes");
    fs::write(&summary_path, summary).expect("summary fixture writes");
    let mut args = vec![
        "review",
        "post",
        "open-software-factory/demo",
        "7",
        findings.to_str().expect("a utf-8 path"),
        summary_path.to_str().expect("a utf-8 path"),
    ];
    args.extend_from_slice(extra);
    fake.run_osf(&fake.dir, home, &args)
}

fn expected_comments() -> serde_json::Value {
    serde_json::json!([
        {"path":"src/lib.rs","line":10,"side":"RIGHT","body":COMMENT_BODY}
    ])
}

fn expected_payload(body: &str, event: &str) -> serde_json::Value {
    serde_json::json!({
        "commit_id": "cafe1234",
        "body": body,
        "event": event,
        "comments": expected_comments(),
    })
}

#[test]
fn review_post_posts_one_native_review() {
    let fake = FakeGh::new("review-post-native", "");
    let home = isolated_home("forge-review-native");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    let marker = default_review_marker();
    assert_eq!(
        stdout_text(&output),
        concat!(
            "posted review 42: CHANGES_REQUESTED, https://example.invalid/r/42\n",
            "osf review post: REQUEST_CHANGES with 1 inline comment(s) on open-software-factory/demo#7 at cafe1234\n",
        )
    );
    assert_eq!(stderr_text(&output), "");
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json headRefOid\n",
            "api graphql -f query={viewer{login}} --jq .data.viewer.login\n",
            "api --paginate --slurp repos/open-software-factory/demo/issues/7/comments\n",
            "api --method POST repos/open-software-factory/demo/issues/7/comments --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
        )
    );
    let saved: serde_json::Value =
        serde_json::from_str(&fake.saved_stdin(1)).expect("saved stdin is JSON");
    assert_eq!(
        saved,
        expected_payload(&format!("{marker}\n\n{REVIEW_POINTER}"), "REQUEST_CHANGES")
    );
    let summary: serde_json::Value =
        serde_json::from_str(&fake.saved_summary_stdin(1)).expect("summary stdin is JSON");
    assert_eq!(
        summary,
        serde_json::json!({
            "body": format!("<!-- osf-review-summary -->\n{MANAGED_SUMMARY_BODY}")
        })
    );
}

#[test]
fn a_second_post_updates_the_same_summary_comment() {
    let fake = FakeGh::new("review-post-second", "");
    let home = isolated_home("forge-review-second");
    let first = review_post(&fake, &home, &[]);
    assert_ok(&first);
    let second = review_post(&fake, &home, &[]);
    assert_ok(&second);
    let calls = fake.calls();
    let creates = calls
        .lines()
        .filter(|line| {
            line.starts_with("api --method POST repos/open-software-factory/demo/issues/7/comments")
        })
        .count();
    let patches = calls
        .lines()
        .filter(|line| {
            line.starts_with(
                "api --method PATCH repos/open-software-factory/demo/issues/comments/100",
            )
        })
        .count();
    assert_eq!(creates, 1, "one summary comment was created: {calls}");
    assert_eq!(patches, 1, "the second round updated it: {calls}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fake.saved_summary_stdin(2))
            .expect("the update stdin is JSON"),
        serde_json::json!({
            "body": format!("<!-- osf-review-summary -->\n{MANAGED_SUMMARY_BODY}")
        })
    );
}

#[test]
fn a_human_comment_with_the_marker_is_never_edited() {
    let fake = FakeGh::new("review-post-human-comment", "");
    fake.set_issue_comments(
        r#"[[{"id":9,"body":"<!-- osf-review-summary -->\nnot the factory's","user":{"login":"a-person","type":"User"},"html_url":"https://example.invalid/c/9"}]]"#,
    );
    let home = isolated_home("forge-review-human-comment");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    let calls = fake.calls();
    assert!(
        calls.lines().any(|line| line
            .starts_with("api --method POST repos/open-software-factory/demo/issues/7/comments")),
        "the factory creates its own comment: {calls}"
    );
    assert!(
        !calls
            .lines()
            .any(|line| line.starts_with("api --method PATCH")),
        "the human comment is never edited: {calls}"
    );
}

#[test]
fn a_vanished_summary_is_created_again() {
    let fake = FakeGh::new("review-post-vanished", "");
    let home = isolated_home("forge-review-vanished");
    let first = review_post(&fake, &home, &[]);
    assert_ok(&first);
    fake.set_issue_comments("[[]]");
    let second = review_post(&fake, &home, &[]);
    assert_ok(&second);
    let calls = fake.calls();
    let creates = calls
        .lines()
        .filter(|line| {
            line.starts_with("api --method POST repos/open-software-factory/demo/issues/7/comments")
        })
        .count();
    assert_eq!(creates, 2, "a vanished summary is created again: {calls}");
    assert!(
        !calls
            .lines()
            .any(|line| line.starts_with("api --method PATCH")),
        "nothing is updated when the summary is gone: {calls}"
    );
}

#[test]
fn an_update_failure_is_reported_and_creates_no_duplicate() {
    let fake = FakeGh::new("review-post-update-fails", "");
    let home = isolated_home("forge-review-update-fails");
    let first = review_post(&fake, &home, &[]);
    assert_ok(&first);
    fake.fail_summary_update("gh: could not update the summary (HTTP 500)\n");
    let second = review_post(&fake, &home, &[]);
    assert_eq!(second.status.code(), Some(1));
    assert!(
        stderr_text(&second).contains("could not update the summary"),
        "{}",
        stderr_text(&second)
    );
    let calls = fake.calls();
    let creates = calls
        .lines()
        .filter(|line| {
            line.starts_with("api --method POST repos/open-software-factory/demo/issues/7/comments")
        })
        .count();
    assert_eq!(
        creates, 1,
        "the failed update created no duplicate: {calls}"
    );
}

#[test]
fn review_post_falls_back_to_an_advisory_comment_on_a_self_review_refusal() {
    let fake = FakeGh::new("review-post-fallback", "");
    fake.fail_first_api("gh: Review cannot be requested on your own pull request (HTTP 422)\n");
    let home = isolated_home("forge-review-fallback");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    let marker = default_review_marker();
    assert_eq!(
        stdout_text(&output),
        concat!(
            "posted comment 43: COMMENTED, https://example.invalid/r/43\n",
            "osf review post: COMMENT (advisory REQUEST_CHANGES) with 1 inline comment(s) on open-software-factory/demo#7 at cafe1234\n",
        )
    );
    assert_eq!(
        stderr_text(&output),
        "osf review post: GitHub refuses REQUEST_CHANGES from the pull request's own author; posting as COMMENT with the verdict marked advisory. reviewDecision stays empty until the reviewer has its own identity.\n"
    );
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json headRefOid\n",
            "api graphql -f query={viewer{login}} --jq .data.viewer.login\n",
            "api --paginate --slurp repos/open-software-factory/demo/issues/7/comments\n",
            "api --method POST repos/open-software-factory/demo/issues/7/comments --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
        )
    );
    let advisory_body = format!(
        "**Verdict (advisory): REQUEST_CHANGES** — posted as a comment, because the reviewer and the author share one GitHub identity.\n\n{marker}\n\n{REVIEW_POINTER}"
    );
    let saved: serde_json::Value =
        serde_json::from_str(&fake.saved_stdin(2)).expect("second stdin is JSON");
    assert_eq!(
        saved.get("event").and_then(serde_json::Value::as_str),
        Some("COMMENT")
    );
    assert_eq!(saved, expected_payload(&advisory_body, "COMMENT"));
}

#[test]
fn review_post_reports_a_post_failure_with_exit_1() {
    let fake = FakeGh::new("review-post-failure", "");
    fake.fail_first_api("gh: rate limited (HTTP 403)\n");
    let home = isolated_home("forge-review-failure");
    let output = review_post(&fake, &home, &[]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(stderr_text(&output), "osf: gh: rate limited (HTTP 403)\n");
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json headRefOid\n",
            "api graphql -f query={viewer{login}} --jq .data.viewer.login\n",
            "api --paginate --slurp repos/open-software-factory/demo/issues/7/comments\n",
            "api --method POST repos/open-software-factory/demo/issues/7/comments --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
        )
    );
}

#[test]
fn review_post_treats_a_5xx_that_committed_the_review_as_posted() {
    let fake = FakeGh::new("review-post-5xx-committed", "");
    fake.fail_first_api("gh: Server Error (HTTP 502)\n");
    let marker = default_review_marker();
    fake.set_review_page(1, "[[]]");
    fake.set_review_page(
        2,
        &format!(
            r#"[[{{"id":42,"state":"CHANGES_REQUESTED","html_url":"https://example.invalid/r/42","commit_id":"cafe1234","body":"{marker}\n\n{REVIEW_POINTER}","user":{{"login":"osf[bot]"}}}}]]"#
        ),
    );
    let home = isolated_home("forge-review-5xx-committed");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    assert_eq!(
        stdout_text(&output),
        concat!(
            "posted review 42: CHANGES_REQUESTED, https://example.invalid/r/42\n",
            "osf review post: REQUEST_CHANGES with 1 inline comment(s) on open-software-factory/demo#7 at cafe1234\n",
        )
    );
    let calls = fake.calls();
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line
                == "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -")
            .count(),
        1,
        "one POST, no duplicate: {calls}"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line
                == "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews")
            .count(),
        2,
        "looked up before posting and after the 5xx: {calls}"
    );
}

#[test]
fn review_post_reuses_an_existing_review_with_the_same_payload() {
    let fake = FakeGh::new("review-post-existing", "");
    let marker = default_review_marker();
    fake.set_reviews(&format!(
        r#"[[{{"id":99,"state":"CHANGES_REQUESTED","html_url":"https://example.invalid/r/99","commit_id":"cafe1234","body":"{marker}\n\n{REVIEW_POINTER}","user":{{"login":"osf[bot]"}}}}]]"#
    ));
    let home = isolated_home("forge-review-existing");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    assert!(
        stdout_text(&output).contains("posted review 99: CHANGES_REQUESTED"),
        "{}",
        stdout_text(&output)
    );
    let calls = fake.calls();
    assert!(
        !calls.contains("api -X POST repos/open-software-factory/demo/pulls/7/reviews"),
        "no second review posted: {calls}"
    );
}

#[test]
fn review_post_does_not_reuse_an_existing_review_with_a_different_verdict() {
    let fake = FakeGh::new("review-post-different-verdict", "");
    let marker = default_review_marker();
    fake.set_reviews(&format!(
        r#"[[{{"id":99,"state":"APPROVED","html_url":"https://example.invalid/r/99","commit_id":"cafe1234","body":"{marker}\n\n{REVIEW_POINTER}","user":{{"login":"osf[bot]"}}}}]]"#
    ));
    let home = isolated_home("forge-review-different-verdict");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    assert!(
        stdout_text(&output).contains("posted review 42: CHANGES_REQUESTED"),
        "{}",
        stdout_text(&output)
    );
    let calls = fake.calls();
    assert!(
        calls.contains("api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -"),
        "a review with another verdict is not reused: {calls}"
    );
}

#[test]
fn review_post_does_not_reuse_an_existing_review_with_different_comments() {
    let fake = FakeGh::new("review-post-different-comments", "");
    let other_marker = review_marker(
        "cafe1234",
        &[Comment {
            path: "src/lib.rs".to_string(),
            line: 10,
            body: "**cor-01** · major · should-fix\n\ndifferent body.".to_string(),
        }],
    );
    fake.set_reviews(&format!(
        r#"[[{{"id":99,"state":"CHANGES_REQUESTED","html_url":"https://example.invalid/r/99","commit_id":"cafe1234","body":"{other_marker}\n\n{REVIEW_POINTER}","user":{{"login":"osf[bot]"}}}}]]"#
    ));
    let home = isolated_home("forge-review-different-comments");
    let output = review_post(&fake, &home, &[]);
    assert_ok(&output);
    assert!(
        stdout_text(&output).contains("posted review 42: CHANGES_REQUESTED"),
        "{}",
        stdout_text(&output)
    );
    let calls = fake.calls();
    assert!(
        calls.contains("api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -"),
        "a review with other inline comments is not reused: {calls}"
    );
}

#[test]
fn review_post_caps_inline_comments_and_lists_the_overflow_in_the_review_body() {
    let fake = FakeGh::new("review-post-overflow", "");
    let findings: Vec<serde_json::Value> = (1..=35)
        .map(|n| {
            serde_json::json!({
                "id": format!("in-{n}"),
                "path": "src/lib.rs",
                "line": 10,
                "severity": "major",
                "action": "should-fix",
                "body": format!("body of in-{n}"),
            })
        })
        .collect();
    let findings_path = fake.dir.join("overflow-findings.json");
    let summary_path = fake.dir.join("overflow-summary.md");
    fs::write(
        &findings_path,
        serde_json::to_string(&findings).expect("findings serialize"),
    )
    .expect("overflow findings write");
    fs::write(&summary_path, SUMMARY_MARKDOWN).expect("overflow summary writes");
    let home = isolated_home("forge-review-overflow");
    let output = fake.run_osf(
        &fake.dir,
        &home,
        &[
            "review",
            "post",
            "open-software-factory/demo",
            "7",
            findings_path.to_str().expect("findings path"),
            summary_path.to_str().expect("summary path"),
        ],
    );
    assert_ok(&output);
    assert!(
        stdout_text(&output).contains("REQUEST_CHANGES with 30 inline comment(s)"),
        "{}",
        stdout_text(&output)
    );
    let review: serde_json::Value =
        serde_json::from_str(&fake.saved_stdin(1)).expect("review stdin is JSON");
    let comments = review
        .get("comments")
        .and_then(serde_json::Value::as_array)
        .expect("a comments array");
    assert_eq!(comments.len(), 30);
    let body = review
        .get("body")
        .and_then(serde_json::Value::as_str)
        .expect("a review body");
    let comments: Vec<Comment> = (1..=30)
        .map(|n| Comment {
            path: "src/lib.rs".to_string(),
            line: 10,
            body: format!("**in-{n}** · major · should-fix\n\nbody of in-{n}"),
        })
        .collect();
    assert!(
        body.starts_with(&review_marker("cafe1234", &comments)),
        "{body}"
    );
    assert!(
        body.contains("Findings moved out of inline comments"),
        "{body}"
    );
    assert!(body.contains("in-31"), "{body}");
    assert!(body.contains("in-35"), "{body}");
    assert!(body.len() <= 2000, "{}", body.len());
}

#[test]
fn review_post_dry_run_posts_nothing() {
    let fake = FakeGh::new("review-post-dry-run", "");
    let home = isolated_home("forge-review-dry-run");
    let output = review_post(&fake, &home, &["--dry-run"]);
    assert_ok(&output);
    let marker = default_review_marker();
    let pretty = serde_json::to_string_pretty(&expected_payload(
        &format!("{marker}\n\n{DRY_RUN_POINTER}"),
        "REQUEST_CHANGES",
    ))
    .expect("the payload serializes");
    let expected_stdout = format!(
        concat!(
            "osf review post: dry run — REQUEST_CHANGES with 1 inline comment(s) on ",
            "open-software-factory/demo#7 at cafe1234\n",
            "review summary comment: created when absent, updated in place when present\n",
            "<!-- osf-review-summary -->\n{}\n{}\n",
        ),
        MANAGED_SUMMARY_BODY, pretty
    );
    assert_eq!(stdout_text(&output), expected_stdout);
    assert_eq!(stderr_text(&output), "");
    assert_eq!(
        fake.calls(),
        "pr view 7 --repo open-software-factory/demo --json headRefOid\n"
    );
}

/// Writes the shared apply fixture: the block file and the fake's body.
fn apply_fixture(fake: &FakeGh) -> String {
    let block = fake.dir.join("block.md");
    fs::write(&block, STATUS_BLOCK).expect("block fixture writes");
    block.to_str().expect("a utf-8 path").to_string()
}

fn apply_args<'a>(block: &'a str, extra: &'a [&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "pr",
        "status",
        "apply",
        "--repo",
        "open-software-factory/demo",
        "--pr",
        "7",
        "--block",
        block,
    ];
    args.extend_from_slice(extra);
    args
}

#[test]
fn status_apply_reads_then_writes_the_block() {
    let fake = FakeGh::new("status-apply-write", APPLY_BODY);
    let block = apply_fixture(&fake);
    let home = isolated_home("forge-status-apply-write");
    let output = fake.run_osf(&fake.dir, &home, &apply_args(&block, &[]));
    assert_ok(&output);
    assert_eq!(
        stdout_text(&output),
        "osf pr status apply: applied to open-software-factory/demo#7\n"
    );
    assert_eq!(stderr_text(&output), "");
    assert_eq!(fake.written_body(), format!("{STATUS_BLOCK}\n{APPLY_BODY}"));
    let calls = fake.calls();
    let mut lines = calls.lines();
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body -q .body")
    );
    let edit = lines.next().expect("an edit call followed the view");
    assert!(
        edit.starts_with("pr edit 7 --repo open-software-factory/demo --body-file "),
        "{edit}"
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn status_apply_a_failed_view_stops_before_the_edit() {
    let fake = FakeGh::new("status-apply-view-fail", APPLY_BODY);
    let block = apply_fixture(&fake);
    fake.fail_body_view("gh: not found\n");
    let home = isolated_home("forge-status-apply-view-fail");
    let output = fake.run_osf(&fake.dir, &home, &apply_args(&block, &[]));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr view failed for open-software-factory/demo#7; nothing was changed\n"
    );
    assert_eq!(
        fake.calls(),
        "pr view 7 --repo open-software-factory/demo --json body -q .body\n"
    );
}

#[test]
fn status_apply_dry_run_prints_without_editing() {
    let fake = FakeGh::new("status-apply-dry-run", APPLY_BODY);
    let block = apply_fixture(&fake);
    let home = isolated_home("forge-status-apply-dry-run");
    let output = fake.run_osf(&fake.dir, &home, &apply_args(&block, &["--dry-run"]));
    assert_ok(&output);
    assert_eq!(
        stdout_text(&output),
        format!("{STATUS_BLOCK}\n{APPLY_BODY}")
    );
    assert_eq!(stderr_text(&output), "");
    assert_eq!(
        fake.calls(),
        "pr view 7 --repo open-software-factory/demo --json body -q .body\n"
    );
}

/// A throwaway repository with one commit and one uncommitted file, so
/// `changeset risk` has a change to assess against `--base HEAD`.
fn refresh_repo(name: &str) -> (TempRepo, String) {
    let repo = TempRepo::new(name);
    repo.write("notes.txt", "the tracked file\n");
    let head = repo.commit("initial");
    repo.write("change.md", "an uncommitted change\n");
    (repo, head)
}

fn run_refresh(repo: &TempRepo, fake: &FakeGh, home: &Path) -> Output {
    fake.run_osf(
        &repo.dir,
        home,
        &[
            "pr",
            "status",
            "refresh",
            "--repo",
            "open-software-factory/demo",
            "--pr",
            "7",
            "--base",
            "HEAD",
        ],
    )
}

#[test]
fn status_refresh_updates_with_a_failing_check() {
    let (repo, head) = refresh_repo("refresh-failing-check");
    let fake = FakeGh::new("refresh-failing-check", "PR body.\n");
    fake.set_checks(FAILING_CHECKS);
    let home = isolated_home("forge-refresh-failing-check");
    let output = run_refresh(&repo, &fake, &home);
    assert_ok(&output);
    assert_eq!(stdout_text(&output), "osf pr status refresh: updated\n");
    let body = fake.written_body();
    let start = format!("<!-- osf:status:start head={head} -->");
    assert!(body.starts_with(start.as_str()), "{body}");
    assert!(
        body.contains("| **CI** | ❌ failed | 1 of 2 passed, failed: rust (FAILURE) |"),
        "{body}"
    );
}

#[test]
fn status_refresh_waits_when_no_checks_are_reported() {
    let (repo, _head) = refresh_repo("refresh-no-checks");
    let fake = FakeGh::new("refresh-no-checks", "PR body.\n");
    fake.fail_checks("no checks reported on the 'feature' branch\n");
    let home = isolated_home("forge-refresh-no-checks");
    let output = run_refresh(&repo, &fake, &home);
    assert_ok(&output);
    assert_eq!(stdout_text(&output), "osf pr status refresh: updated\n");
    let body = fake.written_body();
    assert!(
        body.contains("| **CI** | ⏳ waiting | no checks reported yet |"),
        "{body}"
    );
}

#[test]
fn status_refresh_fails_on_a_real_checks_error() {
    let (repo, _head) = refresh_repo("refresh-checks-error");
    let fake = FakeGh::new("refresh-checks-error", "PR body.\n");
    fake.fail_checks("HTTP 502\n");
    let home = isolated_home("forge-refresh-checks-error");
    let output = run_refresh(&repo, &fake, &home);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr checks failed for open-software-factory/demo#7: HTTP 502\n"
    );
    assert!(!fake.calls().lines().any(|line| line.starts_with("pr edit")));
}

#[test]
fn status_refresh_leaves_an_unchanged_block_alone() {
    let (repo, _head) = refresh_repo("refresh-unchanged");
    let fake = FakeGh::new("refresh-unchanged", "PR body.\n");
    fake.set_checks(PASSING_CHECKS);
    let home = isolated_home("forge-refresh-unchanged");
    let first = run_refresh(&repo, &fake, &home);
    assert_ok(&first);
    assert_eq!(stdout_text(&first), "osf pr status refresh: updated\n");
    fake.set_body(&fake.written_body());
    let second = run_refresh(&repo, &fake, &home);
    assert_ok(&second);
    assert_eq!(stdout_text(&second), "osf pr status refresh: unchanged\n");
    assert_eq!(stderr_text(&second), "");
    let edits = fake
        .calls()
        .lines()
        .filter(|line| line.starts_with("pr edit"))
        .count();
    assert_eq!(edits, 1);
}

#[test]
fn status_refresh_pins_the_gh_call_list_on_an_update() {
    let (repo, _head) = refresh_repo("refresh-call-list");
    let fake = FakeGh::new("refresh-call-list", "PR body.\n");
    fake.set_checks(PASSING_CHECKS);
    let home = isolated_home("forge-refresh-call-list");
    let output = run_refresh(&repo, &fake, &home);
    assert_ok(&output);
    assert_eq!(stdout_text(&output), "osf pr status refresh: updated\n");
    assert_eq!(stderr_text(&output), "");
    let calls = fake.calls();
    let mut lines = calls.lines();
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body,baseRefName,headRefName")
    );
    assert_eq!(
        lines.next(),
        Some("pr checks 7 --repo open-software-factory/demo --json name,state,bucket")
    );
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json reviewDecision,reviews,comments")
    );
    // The write step reads the description itself, one extra view on an update.
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body -q .body")
    );
    let edit = lines.next().expect("an edit call followed the view");
    assert!(
        edit.starts_with("pr edit 7 --repo open-software-factory/demo --body-file "),
        "{edit}"
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn status_apply_a_failed_edit_reports_the_gh_text() {
    let fake = FakeGh::new("status-apply-edit-fail", APPLY_BODY);
    let block = apply_fixture(&fake);
    fake.fail_edit("gh: Validation Failed (HTTP 422)\n");
    let home = isolated_home("forge-status-apply-edit-fail");
    let output = fake.run_osf(&fake.dir, &home, &apply_args(&block, &[]));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr edit failed for open-software-factory/demo#7: gh: Validation Failed (HTTP 422)\n"
    );
    let calls = fake.calls();
    let mut lines = calls.lines();
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body -q .body")
    );
    let edit = lines.next().expect("an edit call followed the view");
    assert!(
        edit.starts_with("pr edit 7 --repo open-software-factory/demo --body-file "),
        "{edit}"
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn status_refresh_a_failed_edit_reports_the_gh_text() {
    let (repo, _head) = refresh_repo("refresh-edit-fail");
    let fake = FakeGh::new("refresh-edit-fail", "PR body.\n");
    fake.set_checks(PASSING_CHECKS);
    fake.fail_edit("gh: Validation Failed (HTTP 422)\n");
    let home = isolated_home("forge-refresh-edit-fail");
    let output = run_refresh(&repo, &fake, &home);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr edit failed for open-software-factory/demo#7: gh: Validation Failed (HTTP 422)\n"
    );
    let calls = fake.calls();
    let mut lines = calls.lines();
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body,baseRefName,headRefName")
    );
    assert_eq!(
        lines.next(),
        Some("pr checks 7 --repo open-software-factory/demo --json name,state,bucket")
    );
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json reviewDecision,reviews,comments")
    );
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body -q .body")
    );
    let edit = lines.next().expect("an edit call followed the view");
    assert!(
        edit.starts_with("pr edit 7 --repo open-software-factory/demo --body-file "),
        "{edit}"
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn a_long_summary_stays_in_the_managed_comment_while_the_advisory_posts() {
    let fake = FakeGh::new("review-post-advisory-too-long", "");
    fake.fail_first_api("gh: Review cannot be requested on your own pull request (HTTP 422)\n");
    let home = isolated_home("forge-review-advisory-too-long");
    let summary = "x".repeat(1900);
    let output = review_post_with_summary(&fake, &home, &summary, &[]);
    let marker = default_review_marker();
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_text(&output);
    assert!(
        stdout.contains("posted comment 43: COMMENTED, https://example.invalid/r/43"),
        "{stdout}"
    );
    assert!(
        stdout.contains("COMMENT (advisory REQUEST_CHANGES) with 1 inline comment(s)"),
        "{stdout}"
    );
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains("GitHub refuses REQUEST_CHANGES"),
        "{stderr}"
    );
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json headRefOid\n",
            "api graphql -f query={viewer{login}} --jq .data.viewer.login\n",
            "api --paginate --slurp repos/open-software-factory/demo/issues/7/comments\n",
            "api --method POST repos/open-software-factory/demo/issues/7/comments --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
        )
    );
    let managed: serde_json::Value =
        serde_json::from_str(&fake.saved_summary_stdin(1)).expect("summary stdin is JSON");
    let body = managed
        .get("body")
        .and_then(serde_json::Value::as_str)
        .expect("the summary body is a string");
    assert!(
        body.starts_with("<!-- osf-review-summary -->\nxxxxxxxxxx"),
        "the managed comment carries the marker and the summary: {body:?}"
    );
    assert!(
        body.contains("(summary shortened to fit)"),
        "the managed comment is cut to the review body budget: {body:?}"
    );
    let review: serde_json::Value =
        serde_json::from_str(&fake.saved_stdin(2)).expect("the review stdin is JSON");
    assert_eq!(
        review.get("body").and_then(serde_json::Value::as_str),
        Some(format!(
            "**Verdict (advisory): REQUEST_CHANGES** — posted as a comment, because the reviewer \
             and the author share one GitHub identity.\n\n{marker}\n\n{REVIEW_POINTER}"
        ))
        .as_deref()
    );
}

#[test]
fn review_post_reports_a_failure_with_empty_stderr() {
    let fake = FakeGh::new("review-post-empty-stderr", "");
    fake.fail_first_api("");
    let home = isolated_home("forge-review-empty-stderr");
    let output = review_post(&fake, &home, &[]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(stderr_text(&output), "osf: \n");
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json headRefOid\n",
            "api graphql -f query={viewer{login}} --jq .data.viewer.login\n",
            "api --paginate --slurp repos/open-software-factory/demo/issues/7/comments\n",
            "api --method POST repos/open-software-factory/demo/issues/7/comments --input -\n",
            "api --paginate --slurp repos/open-software-factory/demo/pulls/7/reviews\n",
            "api -X POST repos/open-software-factory/demo/pulls/7/reviews --input -\n",
        )
    );
}

#[test]
fn status_refresh_fails_on_an_empty_checks_error() {
    let (repo, _head) = refresh_repo("refresh-empty-checks-error");
    let fake = FakeGh::new("refresh-empty-checks-error", "PR body.\n");
    fake.fail_checks("");
    let home = isolated_home("forge-refresh-empty-checks-error");
    let output = run_refresh(&repo, &fake, &home);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr checks failed for open-software-factory/demo#7: \n"
    );
    assert_eq!(
        fake.calls(),
        concat!(
            "pr view 7 --repo open-software-factory/demo --json body,baseRefName,headRefName\n",
            "pr checks 7 --repo open-software-factory/demo --json name,state,bucket\n",
        )
    );
}

#[test]
fn status_apply_a_failed_edit_with_empty_stderr() {
    let fake = FakeGh::new("status-apply-edit-empty-stderr", APPLY_BODY);
    let block = apply_fixture(&fake);
    fake.fail_edit("");
    let home = isolated_home("forge-status-apply-edit-empty-stderr");
    let output = fake.run_osf(&fake.dir, &home, &apply_args(&block, &[]));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout_text(&output), "");
    assert_eq!(
        stderr_text(&output),
        "osf: gh pr edit failed for open-software-factory/demo#7: \n"
    );
    let calls = fake.calls();
    let mut lines = calls.lines();
    assert_eq!(
        lines.next(),
        Some("pr view 7 --repo open-software-factory/demo --json body -q .body")
    );
    let edit = lines.next().expect("an edit call followed the view");
    assert!(
        edit.starts_with("pr edit 7 --repo open-software-factory/demo --body-file "),
        "{edit}"
    );
    assert_eq!(lines.next(), None);
}
