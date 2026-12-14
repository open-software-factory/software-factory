//! Assembles the metadata section of a reviewer's prompt: the pull request's
//! number, title and body, the base and head commits, the changed files with
//! their line counts, the work item, and the paths of the linked decision
//! records. It holds no diff and no file content: the reviewer runs inside a
//! read-only checkout of the change at the head commit, and reads the diff
//! and the commit log from a file in a read-only folder ([`ChangeFolder`]).
//!
//! A lens that declares `work-item` or `acceptance-criteria` needs the
//! work item. When the pull request links no issue, that input is absent
//! rather than unreadable, and the lens is skipped: it is not counted in the
//! review's score and never fails the review. When an issue is linked but its
//! saved work item cannot be read, or the text has no acceptance criteria,
//! the lens is could-not-run. Nothing here guesses. Every other declared
//! input is read from the checkout by the reviewer. Every path in the text is
//! forward-slash and relative to the repository. Before the text is handed
//! back, `osf scan`'s
//! own rules run over it and redact any match, so a secret in text osf
//! inserts, such as the pull request body or the work item, never reaches a
//! reviewer's prompt.

use crate::config::ScanConfig;
use crate::lenses::{ContextInput, Lens};
use regex::Regex;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The pull request under review, as the code host's event reports it.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
}

impl PullRequest {
    /// Reads the pull request from the JSON file at `path`. The file is either
    /// the number, title and body, or a code host event file, such as the one
    /// `GITHUB_EVENT_PATH` names, which holds them under `pull_request`.
    ///
    /// # Errors
    /// Names the file and the reason when it cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some(inner) = value.get_mut("pull_request").map(serde_json::Value::take) {
            value = inner;
        }
        serde_json::from_value(value).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The pull request a saved work item must belong to: its repository and head commit.
#[derive(Debug, Clone, Copy)]
pub struct WorkItemBinding<'a> {
    pub repository: &'a str,
    pub head: &'a str,
}

/// Where a lens's metadata comes from: the repository, the base it diffs
/// against, the work item file the caller saved, if any, the pull request,
/// if any, and where the trusted `[scan]` redaction settings are read from.
#[derive(Debug, Clone, Copy)]
pub struct Sources<'a> {
    pub root: &'a Path,
    /// Where `redact_secrets` reads the `[scan]` table of `osf.toml` from.
    /// A pull request must not be able to turn off `scan-secret`, or any
    /// other scan rule, and have that loosen what a reviewer's prompt gets
    /// to see. Defaults to `root` when the caller has no separate trusted
    /// tree.
    pub config_root: &'a Path,
    pub base: &'a str,
    pub work_item: Option<&'a Path>,
    pub pull_request: Option<&'a PullRequest>,
    /// The pull request a saved work item must match, when one is known.
    pub work_item_binding: Option<WorkItemBinding<'a>>,
}

/// Why a lens's metadata could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextError {
    /// The lens needs the work item, and the pull request links no issue.
    /// The lens is skipped, not failed and not counted as could-not-run.
    MissingWorkItem(String),
    /// Any other reason: a work item that is linked but unreadable or empty,
    /// no material to diff, git that cannot be read, or redaction rules that
    /// cannot be built.
    Other(String),
}

impl ContextError {
    /// The reason, as a reader sees it.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::MissingWorkItem(reason) | Self::Other(reason) => reason,
        }
    }

    /// Whether the lens should be skipped rather than counted as could-not-run.
    #[must_use]
    pub fn skipped(&self) -> bool {
        matches!(self, Self::MissingWorkItem(_))
    }
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason())
    }
}

/// Builds the metadata section of `lens`'s prompt from `sources`.
///
/// # Errors
/// Names the declared input that could not be found: a work item that was not
/// supplied or cannot be read, a work item with no acceptance heading, or no
/// changed files against the base. A pull request that links no issue is
/// [`ContextError::MissingWorkItem`], which skips the lens; every other
/// failure is [`ContextError::Other`]. Also names the reason when git cannot
/// be read or the redaction rules cannot be built.
pub fn build(lens: &Lens, sources: &Sources) -> Result<String, ContextError> {
    let needs_work_item = lens.context.contains(&ContextInput::WorkItem)
        || lens.context.contains(&ContextInput::AcceptanceCriteria);
    let work_item = if needs_work_item {
        match read_work_item(sources) {
            Ok(text) => Some(text),
            Err(error) => {
                let reason = format!("work-item: {}", error.reason());
                return Err(if matches!(error, WorkItemError::NotLinked(_)) {
                    ContextError::MissingWorkItem(reason)
                } else {
                    ContextError::Other(reason)
                });
            }
        }
    } else if sources.work_item.is_some() {
        // A lens that does not need the work item still shows it when there is one.
        read_work_item(sources).ok()
    } else {
        None
    };
    if lens.context.contains(&ContextInput::AcceptanceCriteria) {
        let body = work_item.as_deref().unwrap_or_default();
        if acceptance_section_text(body).is_none() {
            return Err(ContextError::Other(if acceptance_heading_present(body) {
                "acceptance-criteria: the acceptance criteria section is empty".to_string()
            } else {
                "acceptance-criteria: the work item has no \"Done when\" or \"Acceptance criteria\" heading"
                    .to_string()
            }));
        }
    }

    let mut text = String::new();
    if let Some(pr) = sources.pull_request {
        let _ = write!(
            text,
            "## pull request\nnumber: {}\ntitle: {}\nbody:\n{}\n\n",
            pr.number,
            pr.title,
            pr.body.as_deref().unwrap_or("(none)")
        );
    }
    text.push_str(&commits_section(sources).map_err(ContextError::Other)?);
    text.push_str("\n\n");
    text.push_str(&changed_files_section(sources).map_err(ContextError::Other)?);
    if let Some(body) = &work_item {
        let _ = write!(text, "\n\n## work item\n{body}");
    }
    text.push_str("\n\n");
    text.push_str(&decision_records_section(sources).map_err(ContextError::Other)?);

    let (redacted, redactions) = redact_secrets(sources.root, sources.config_root, &text)
        .map_err(|reason| ContextError::Other(format!("context: {reason}")))?;
    Ok(append_redaction_note(redacted, redactions))
}

/// A folder, read-only while it lives, that holds one file: the commit log and
/// the full diff of the reviewed range. A reviewer reads it with file tools,
/// so it needs no command that runs git. The folder is removed on drop.
#[derive(Debug)]
pub struct ChangeFolder {
    dir: PathBuf,
}

/// The name of the file inside a [`ChangeFolder`].
pub const CHANGE_FILE_NAME: &str = "change.diff";

impl ChangeFolder {
    /// Writes the commit log and `git diff --no-color <base>...<head>` into a
    /// new folder under the OS temp directory, then makes the file and the
    /// folder read-only. Secret redaction covers the text, as it does the prompt.
    ///
    /// # Errors
    /// Names the reason when git cannot be read, the redaction rules cannot
    /// be built, or the folder or file cannot be written.
    pub fn create(sources: &Sources) -> Result<Self, String> {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let log =
            crate::git::log_since(sources.root, sources.base).map_err(|e| format!("log: {e}"))?;
        let diff = crate::git::diff_full_since(sources.root, sources.base)
            .map_err(|e| format!("diff: {e}"))?;
        let text = format!("## commit log\n{log}\n\n## diff\n{diff}");
        let (text, _) = redact_secrets(sources.root, sources.config_root, &text)
            .map_err(|reason| format!("context: {reason}"))?;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir() // osf: temp-dir allowed, one read-only folder per reviewer run
            .join(format!(
                "osf-review-change-{}-{unique}-{n}",
                std::process::id()
            ));
        std::fs::create_dir(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let folder = Self { dir };
        let file = folder.file();
        std::fs::write(&file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        set_read_only(&file, true)?;
        set_read_only(&folder.dir, true)?;
        Ok(folder)
    }

    /// The folder's path.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path of the diff and log file.
    #[must_use]
    pub fn file(&self) -> PathBuf {
        self.dir.join(CHANGE_FILE_NAME)
    }
}

impl Drop for ChangeFolder {
    fn drop(&mut self) {
        let _ = set_read_only(&self.dir, false);
        let _ = set_read_only(&self.file(), false);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Turns `path`'s write permission off or on.
fn set_read_only(path: &Path, read_only: bool) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = match (path.is_dir(), read_only) {
            (true, true) => 0o555,
            (true, false) => 0o700,
            (false, true) => 0o444,
            (false, false) => 0o600,
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("cannot protect {}: {e}", path.display()))
    }
    #[cfg(not(unix))]
    {
        let mut permissions = std::fs::metadata(path)
            .map_err(|e| format!("cannot protect {}: {e}", path.display()))?
            .permissions();
        permissions.set_readonly(read_only);
        std::fs::set_permissions(path, permissions)
            .map_err(|e| format!("cannot protect {}: {e}", path.display()))
    }
}

/// `path`, rendered with forward slashes whatever the platform's own separator is.
fn forward_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn commits_section(sources: &Sources) -> Result<String, String> {
    let base = crate::git::resolve_rev(sources.root, sources.base).map_err(|e| e.to_string())?;
    let head = crate::git::head_sha(sources.root).map_err(|e| e.to_string())?;
    Ok(format!("## commits\nbase: {base}\nhead: {head}"))
}

fn changed_files_section(sources: &Sources) -> Result<String, String> {
    let files =
        crate::git::numstat_since(sources.root, sources.base).map_err(|e| format!("diff: {e}"))?;
    if files.is_empty() {
        return Err("diff: no changed files against the base".to_string());
    }
    let mut out = String::from("## changed files (added, removed)\n");
    let lines: Vec<String> = files
        .iter()
        .map(|f| {
            format!(
                "{} (+{} -{})",
                f.path.replace('\\', "/"),
                f.added,
                f.removed
            )
        })
        .collect();
    out.push_str(&lines.join("\n"));
    Ok(out)
}

// --- the work item and its acceptance criteria -----------------------------

/// Why a lens's work item could not be read.
#[derive(Debug)]
enum WorkItemError {
    /// The pull request links no issue in its own repository.
    NotLinked(String),
    /// The work item was not supplied, or is there but cannot be used.
    Other(String),
}

impl WorkItemError {
    /// The reason, as a reader sees it.
    fn reason(&self) -> &str {
        match self {
            Self::NotLinked(reason) | Self::Other(reason) => reason,
        }
    }
}

/// The work item's saved text, from the file the caller named. A `.json`
/// file is the form `osf review work-item` saves, which holds either the
/// issue's text or the reason the pull request has none. Any other file is
/// the work item's text itself.
fn read_work_item(sources: &Sources) -> Result<String, WorkItemError> {
    let from_environment = || {
        std::env::var("OSF_WORK_ITEM")
            .ok()
            .filter(|text| !text.trim().is_empty())
    };
    let path = sources.work_item;
    let (text, from_env) = match path {
        None => {
            let text = from_environment().ok_or_else(|| {
                WorkItemError::Other(
                    "no work item was given: set OSF_WORK_ITEM, pass --work-item, or link an issue on the pull request's Issue line"
                        .to_string(),
                )
            })?;
            (text, true)
        }
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => (text, false),
            // A caller can pass the body in OSF_WORK_ITEM instead of writing
            // a file. Only a missing file falls back; any other read error
            // stays an error, so an unreadable path never silently becomes
            // the environment's text.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let text = from_environment().ok_or_else(|| {
                    WorkItemError::Other(format!("{}: cannot be read: {e}", forward_slash(path)))
                })?;
                (text, true)
            }
            Err(e) => {
                return Err(WorkItemError::Other(format!(
                    "{}: cannot be read: {e}",
                    forward_slash(path)
                )))
            }
        },
    };
    // The extension says whether a file is the saved-JSON form. Text that
    // came from the environment is always the body itself.
    if !from_env
        && path.is_some_and(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
    {
        if let Some(binding) = sources.work_item_binding {
            let body = sources.pull_request.and_then(|pr| pr.body.as_deref());
            crate::work_item::check_binding(&text, binding.repository, binding.head, body)
                .map_err(WorkItemError::Other)?;
        }
        return match crate::work_item::read_saved_item(&text).map_err(WorkItemError::Other)? {
            crate::work_item::SavedWorkItem::Text(text) => Ok(text),
            crate::work_item::SavedWorkItem::NotLinked(reason) => {
                Err(WorkItemError::NotLinked(reason))
            }
            crate::work_item::SavedWorkItem::Unreadable(reason) => {
                Err(WorkItemError::Other(reason))
            }
        };
    }
    Ok(text)
}

/// How many leading `#` characters open `line` as a heading, when a space follows them.
fn heading_level(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    let is_heading = hashes > 0 && trimmed.as_bytes().get(hashes) == Some(&b' ');
    is_heading.then_some(hashes)
}

/// Whether `line` is a heading naming "Done when" or "Acceptance criteria", case-insensitively.
fn is_acceptance_heading(line: &str) -> bool {
    let Some(level) = heading_level(line) else {
        return false;
    };
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.get(level..) else {
        return false;
    };
    let lower = rest.trim().to_lowercase();
    lower.contains("done when") || lower.contains("acceptance criteria")
}

/// `body` with code, comments and quotes blanked, for heading detection.
fn visible_lines(body: &str) -> Vec<String> {
    crate::work_item::prose(body)
        .lines()
        .map(str::to_string)
        .collect()
}

/// Whether `line` still holds text once its list marker, URLs, tags, entities and empty task boxes are removed.
fn has_text(line: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(
            r"^\s*(?:[-*+]|\d+[.)])\s*|https?://\S*|www\.\S*|<[A-Za-z/][^>]*>|&[A-Za-z0-9#]+;|\[[ xX]\]",
        )
        .expect("pattern compiles")
    });
    pattern
        .replace_all(line, "")
        .chars()
        .any(char::is_alphanumeric)
}

/// Whether `body` holds an acceptance heading outside a code block.
fn acceptance_heading_present(body: &str) -> bool {
    visible_lines(body)
        .iter()
        .any(|line| is_acceptance_heading(line))
}

/// The first acceptance section in `body` that holds text, with the heading and
/// everything under it, up to the next heading at the same or a shallower level.
/// `None` when there is no such heading, or when every matching section holds no text.
fn acceptance_section_text(body: &str) -> Option<String> {
    let lines = visible_lines(body);
    let mut from = 0;
    while let Some(start) = lines
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, line)| is_acceptance_heading(line))
        .map(|(index, _)| index)
    {
        let level = heading_level(lines.get(start)?)?;
        let end = lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, line)| heading_level(line).is_some_and(|found| found <= level))
            .map_or(lines.len(), |(index, _)| index);
        let section = lines.get(start..end)?;
        if section
            .iter()
            .skip(1)
            .any(|line| heading_level(line).is_none() && has_text(line))
        {
            return Some(section.join("\n"));
        }
        from = start + 1;
    }
    None
}

// --- decision records ------------------------------------------------------

/// The paths of the decision records the change touches or links, each
/// marked when this checkout has no such file.
fn decision_records_section(sources: &Sources) -> Result<String, String> {
    let changed =
        crate::git::changed_files(sources.root, sources.base).map_err(|e| e.to_string())?;
    let range = format!("{}...HEAD", sources.base);
    let patch = crate::git::diff_patch(sources.root, &range).map_err(|e| e.to_string())?;

    let mut refs: Vec<String> = changed
        .into_iter()
        .filter(|path| is_decision_record_path(path))
        .collect();
    for found in decision_record_links(&patch) {
        if !refs.contains(&found) {
            refs.push(found);
        }
    }

    if refs.is_empty() {
        return Ok("## decision records\n(none touched or linked by this change)".to_string());
    }
    let lines: Vec<String> = refs
        .iter()
        .map(|path| {
            if crate::git::to_local_path(sources.root, path).is_file() {
                path.clone()
            } else {
                format!("{path} (not found in this checkout)")
            }
        })
        .collect();
    Ok(format!("## decision records\n{}", lines.join("\n")))
}

fn is_decision_record_path(path: &str) -> bool {
    path.starts_with("docs/architecture/decisions/")
        && Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// Every decision record path a diff's own text names, once each.
fn decision_record_links(patch: &str) -> Vec<String> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"docs/architecture/decisions/\d{4}-[A-Za-z0-9-]+\.md")
            .expect("pattern compiles")
    });
    let mut found = Vec::new();
    for hit in pattern.find_iter(patch) {
        let record_path = hit.as_str().to_string();
        if !found.contains(&record_path) {
            found.push(record_path);
        }
    }
    found
}

// --- redaction -----------------------------------------------------------

/// The `[scan]` table of `config_root`'s own `osf.toml`, or the compiled
/// defaults when the file or the table is missing, or a field in it is
/// malformed: a lens's context is always redacted, whether or not a
/// repository has configured anything extra for it to catch.
///
/// # Errors
/// Returns an error when the file cannot be read or parsed, or names an
/// unsupported `adoption_mode`.
fn scan_config(config_root: &Path) -> Result<ScanConfig, String> {
    let Some(value) = crate::config::repo_document(config_root).map_err(|e| e.to_string())? else {
        return Ok(ScanConfig::default());
    };
    Ok(value
        .get("scan")
        .cloned()
        .and_then(|scan| scan.try_into().ok())
        .unwrap_or_default())
}

/// `text`, with every match of `osf scan`'s own rules replaced by a marker
/// naming the rule, and how many lines were replaced. A built-in rule,
/// `scan-secret`, covers well-known token shapes on its own, with no
/// configuration needed; the same rules that stop a secret, a session
/// link or a local path reaching a public repository stop it reaching a
/// reviewer's prompt first. A match with no excerpt of its own (a denied
/// name, a secret shape, or a private-key line) has its whole line
/// replaced; every other rule replaces only the text it matched.
///
/// Crate-visible so every other place a reviewer's own text leaves osf (a
/// verified finding's quote and body, a printed line, a later posted
/// review) redacts it the same way a prompt is redacted here, through this
/// one function.
///
/// The `[scan]` settings themselves come from `config_root`, never `root`:
/// a pull request under review must not be able to turn a rule off in its
/// own `osf.toml` and have that loosen what a reviewer's prompt gets to
/// see. `root` still names the repository the rules run against, for a
/// rule such as `scan-foreign-reference` that reads the repository's own
/// git remote when `config_root` names no owner.
///
/// # Errors
/// Returns an error if a configured denylist pattern or session link prefix
/// is not valid: a context this module cannot trust to be scanned must
/// never be sent unredacted instead.
pub(crate) fn redact_secrets(
    root: &Path,
    config_root: &Path,
    text: &str,
) -> Result<(String, usize), String> {
    let cfg = scan_config(config_root)?;
    let rules = crate::scan::Rules::build(root, &cfg)?;
    let findings = rules.scan_text(text, osf_lint_core::Context::Document);
    if findings.is_empty() {
        return Ok((text.to_string(), 0));
    }
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    for finding in &findings {
        let Some(line) = finding
            .line
            .checked_sub(1)
            .and_then(|index| lines.get_mut(index))
        else {
            continue;
        };
        if finding.excerpt.is_empty() {
            *line = format!("[redacted by {}]", finding.rule);
        } else {
            *line = line.replace(
                finding.excerpt.as_str(),
                &format!("[redacted by {}]", finding.rule),
            );
        }
    }
    Ok((lines.join("\n"), findings.len()))
}

/// Appends a one-line note naming how many lines were redacted, or leaves
/// `text` untouched when nothing was.
fn append_redaction_note(mut text: String, count: usize) -> String {
    if count > 0 {
        let _ = write!(
            text,
            "\n\n[{count} line(s) redacted before this prompt was built]"
        );
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_pull_request_file_may_be_an_event_file_that_nests_the_pull_request() {
        let dir = std::env::temp_dir().join(format!("osf-load-pr-{}", std::process::id())); // osf: temp-dir allowed, a test folder named by this process id and removed at the end
        std::fs::create_dir_all(&dir).expect("temp folder");
        let flat = dir.join("flat.json");
        let event = dir.join("event.json");
        std::fs::write(&flat, r#"{"number":7,"title":"t","body":"b"}"#).expect("write");
        std::fs::write(
            &event,
            r#"{"action":"opened","pull_request":{"number":7,"title":"t","body":"b","draft":false}}"#,
        )
        .expect("write");
        for path in [&flat, &event] {
            let pr = super::PullRequest::load(path).expect("loads");
            assert_eq!((pr.number, pr.title.as_str()), (7, "t"));
            assert_eq!(pr.body.as_deref(), Some("b"));
        }
        std::fs::write(&flat, r#"{"action":"opened"}"#).expect("write");
        assert!(
            super::PullRequest::load(&flat).is_err(),
            "no pull request in it"
        );
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    use super::*;

    /// `body` with every LF rewritten as the CRLF a web editor saves.
    fn crlf(body: &str) -> String {
        body.replace('\n', "\r\n")
    }

    /// The acceptance section and heading flag for `body`, each checked to match its CRLF form.
    fn acceptance_both(body: &str) -> (Option<String>, bool) {
        let as_written = (
            acceptance_section_text(body),
            acceptance_heading_present(body),
        );
        let as_crlf = (
            acceptance_section_text(&crlf(body)),
            acceptance_heading_present(&crlf(body)),
        );
        assert_eq!(as_written, as_crlf, "{body}");
        as_written
    }

    #[test]
    fn heading_level_needs_a_space_after_the_hashes() {
        assert_eq!(heading_level("## Done when"), Some(2));
        assert_eq!(heading_level("##Done when"), None);
        assert_eq!(heading_level("not a heading"), None);
    }

    #[test]
    fn is_acceptance_heading_matches_either_wording_case_insensitively() {
        assert!(is_acceptance_heading("## Done When"));
        assert!(is_acceptance_heading("### acceptance CRITERIA"));
        assert!(!is_acceptance_heading("## Summary"));
    }

    #[test]
    fn acceptance_section_stops_at_the_next_heading_of_the_same_level() {
        let body = "# Title\n\ntext\n\n## Done when\n- one\n- two\n\n## Notes\nmore\n";
        let section = acceptance_both(body).0.expect("heading found");
        assert!(section.contains("- one"));
        assert!(section.contains("- two"));
        assert!(!section.contains("more"));
    }

    #[test]
    fn acceptance_section_is_none_with_no_matching_heading() {
        let body = "# Title\n\nno acceptance heading here\n";
        assert!(acceptance_both(body).0.is_none());
    }

    #[test]
    fn acceptance_section_is_none_when_the_body_ends_with_the_heading() {
        assert!(acceptance_both("# Title\n\n## Done when").0.is_none());
    }

    #[test]
    fn acceptance_section_is_none_when_only_blank_lines_follow_the_heading() {
        assert!(acceptance_both("## Done when\n\n\n   \n").0.is_none());
    }

    #[test]
    fn acceptance_section_is_none_when_only_an_html_comment_follows_the_heading() {
        let body = "## Done when\n<!-- nothing here yet -->\n";
        assert!(acceptance_both(body).0.is_none());
    }

    #[test]
    fn acceptance_section_is_none_when_the_next_heading_follows_at_once() {
        let body = "## Done when\n## Notes\nsome notes\n";
        assert!(acceptance_both(body).0.is_none());
    }

    #[test]
    fn acceptance_section_is_none_for_markup_or_an_empty_list_item() {
        for shape in [
            "-",
            "- [ ]",
            "- [x]",
            "* ",
            "---",
            "<br>",
            "<br/>",
            "&nbsp;",
            "&#8203;",
            "\u{200b}",
            "\u{feff}",
            "### Details",
        ] {
            let body = format!("## Done when\n{shape}\n");
            let (section, present) = acceptance_both(&body);
            assert!(section.is_none(), "{shape:?} gave {section:?}");
            assert!(present, "{shape:?} has no heading");
        }
    }

    #[test]
    fn acceptance_section_is_none_for_a_mix_of_empty_shapes() {
        let body = "## Done when\n-\n- [ ]\n<br>\n&nbsp;\n---\n### Details\n";
        let (section, present) = acceptance_both(body);
        assert!(section.is_none(), "{section:?}");
        assert!(present);
    }

    #[test]
    fn acceptance_section_is_none_for_an_empty_numbered_item() {
        for body in [
            "## Done when\n1.\n",
            "## Done when\n1)\n",
            "## Done when\n1. \n2.\n",
        ] {
            let (section, present) = acceptance_both(body);
            assert!(section.is_none(), "{body:?} gave {section:?}");
            assert!(present, "{body:?} has no heading");
        }
    }

    #[test]
    fn acceptance_section_is_none_for_a_section_holding_only_a_link_or_an_image() {
        for shape in [
            "[https://example.com](https://example.com)",
            "<https://example.com>",
            "https://example.com",
            "- [https://example.com](https://example.com)",
            "![alt text](https://example.com/a.png)",
            "[![alt text](https://example.com/a.png)](https://example.com)",
            "[](https://example.com)",
        ] {
            let body = format!("## Done when\n{shape}\n");
            let (section, present) = acceptance_both(&body);
            assert!(section.is_none(), "{shape:?} gave {section:?}");
            assert!(present, "{shape:?} has no heading");
        }
    }

    #[test]
    fn acceptance_section_is_not_empty_when_a_link_has_words_or_an_item_has_text() {
        for body in [
            "## Done when\n- [the spec](https://example.com)\n",
            "## Done when\n1. ship it\n",
            "## Done when\n- 1\n",
            "## Done when\n1. [https://example.com](https://example.com) ships\n",
        ] {
            let (section, present) = acceptance_both(body);
            assert!(section.is_some(), "{body:?} gave {section:?}");
            assert!(present, "{body:?} has no heading");
        }
    }

    #[test]
    fn acceptance_section_is_none_for_a_mix_of_empty_numbered_and_link_shapes() {
        let body = "## Done when\n1.\n1)\n[https://example.com](https://example.com)\n![alt](https://example.com/a.png)\n";
        let (section, present) = acceptance_both(body);
        assert!(section.is_none(), "{section:?}");
        assert!(present);
    }

    #[test]
    fn acceptance_section_is_not_empty_when_a_shape_holds_text() {
        for body in [
            "## Done when\n- [ ] ship it\n",
            "## Done when\n### Details\n- one\n",
            "## Done when\n- 1\n",
        ] {
            let (section, present) = acceptance_both(body);
            assert!(section.is_some(), "{body:?} gave {section:?}");
            assert!(present, "{body:?} has no heading");
        }
    }

    #[test]
    fn a_later_non_empty_acceptance_heading_is_used() {
        let body = "## Done when\n\n## Acceptance criteria\n- one\n";
        let section = acceptance_both(body).0.expect("section");
        assert!(section.contains("- one"), "{section}");
        let body = "## Acceptance criteria\n<br>\n\n## Done when\n- two\n";
        let section = acceptance_both(body).0.expect("section");
        assert!(section.contains("- two"), "{section}");
    }

    #[test]
    fn acceptance_section_is_none_when_every_matching_heading_is_empty() {
        let body = "## Done when\n<br>\n\n## Acceptance criteria\n- [ ]\n";
        let (section, present) = acceptance_both(body);
        assert!(section.is_none(), "{section:?}");
        assert!(present);
    }

    #[test]
    fn a_heading_inside_a_code_fence_is_not_an_acceptance_heading() {
        let body = "```\n## Done when\n- not a section\n```\n";
        let (section, present) = acceptance_both(body);
        assert!(section.is_none());
        assert!(!present);
    }

    #[test]
    fn acceptance_section_with_one_list_item_still_works() {
        let section = acceptance_both("## Done when\n- one item\n")
            .0
            .expect("section");
        assert!(section.contains("- one item"), "{section}");
    }

    #[test]
    fn a_crlf_acceptance_section_is_read_in_full() {
        let body = "## Done when\r\n- one\r\n- two\r\n\r\n## Notes\r\nmore\r\n";
        let section = acceptance_section_text(body).expect("section");
        assert!(section.contains("- one"), "{section}");
        assert!(section.contains("- two"), "{section}");
        assert!(!section.contains("more"), "{section}");
        assert!(!section.contains('\r'), "{section}");
    }

    #[test]
    fn an_acceptance_heading_after_a_crlf_fenced_block_is_found() {
        let body = "```\r\ncode\r\n```\r\n## Done when\r\n- one\r\n";
        let section = acceptance_section_text(body).expect("section");
        assert!(section.contains("- one"), "{section}");
    }

    #[test]
    fn a_crlf_section_that_holds_a_code_block_is_read() {
        let body = "## Done when\r\n```\r\ncode\r\n```\r\n- one\r\n";
        let section = acceptance_section_text(body).expect("section");
        assert!(section.contains("- one"), "{section}");
    }

    #[test]
    fn decision_record_links_finds_a_referenced_path_once() {
        let patch = "+see docs/architecture/decisions/0016-the-review-check.md and again docs/architecture/decisions/0016-the-review-check.md\n";
        let found = decision_record_links(patch);
        assert_eq!(
            found,
            vec!["docs/architecture/decisions/0016-the-review-check.md".to_string()]
        );
    }

    #[test]
    fn is_decision_record_path_requires_the_decisions_directory_and_extension() {
        assert!(is_decision_record_path(
            "docs/architecture/decisions/0001-thing.md"
        ));
        assert!(!is_decision_record_path("docs/architecture/overview.md"));
        assert!(!is_decision_record_path(
            "docs/architecture/decisions/0001-thing.txt"
        ));
    }

    #[test]
    fn append_redaction_note_is_a_no_op_at_zero() {
        let text = "unchanged".to_string();
        assert_eq!(append_redaction_note(text.clone(), 0), text);
    }

    #[test]
    fn append_redaction_note_names_the_count() {
        let text = append_redaction_note("body".to_string(), 3);
        assert!(text.contains("3 line"), "{text}");
    }

    #[test]
    fn scan_config_refuses_an_unsupported_adoption_mode() {
        let dir = crate::test_support::TempDir::new("osf-context-adoption-bad");
        std::fs::write(dir.join("osf.toml"), "adoption_mode = \"vendored\"\n")
            .expect("osf.toml writes");
        let err = scan_config(&dir).map(|_| ()).expect_err("refused");
        assert!(err.contains("adoption_mode"), "{err}");
        assert!(err.contains("private-factory-repo"), "{err}");
    }

    #[test]
    fn scan_config_stops_on_a_malformed_or_unreadable_osf_toml() {
        let dir = crate::test_support::TempDir::new("osf-context-malformed");
        std::fs::write(dir.join("osf.toml"), "[scan\n").expect("osf.toml writes");
        assert!(scan_config(&dir).is_err(), "a syntax error is an error");
        std::fs::write(dir.join("osf.toml"), [0xff, 0xfe]).expect("osf.toml writes");
        assert!(scan_config(&dir).is_err(), "invalid UTF-8 is an error");
    }

    #[test]
    fn a_missing_work_item_file_falls_back_to_the_environment() {
        let _env = crate::test_support::serial();
        std::env::set_var("OSF_WORK_ITEM", "## Done when\n- one\n");
        let sources = Sources {
            root: Path::new("."),
            config_root: Path::new("."),
            base: "main",
            work_item: Some(Path::new("/nonexistent/osf-work-item.txt")),
            pull_request: None,
            work_item_binding: None,
        };
        let text = read_work_item(&sources).expect("the environment supplies it");
        assert!(text.contains("Done when"), "{text}");
        std::env::remove_var("OSF_WORK_ITEM");
    }

    #[test]
    fn an_unreadable_work_item_path_does_not_fall_back_to_the_environment() {
        let _env = crate::test_support::serial();
        std::env::set_var(
            "OSF_WORK_ITEM",
            "## Done when
- environment text
",
        );
        let dir = crate::test_support::TempDir::new("osf-work-item-directory");
        let sources = Sources {
            root: Path::new("."),
            config_root: Path::new("."),
            base: "main",
            work_item: Some(dir.as_ref()),
            pull_request: None,
            work_item_binding: None,
        };
        let err = read_work_item(&sources).expect_err("a directory is not a work item");
        assert!(
            !err.reason().contains("environment text"),
            "{}",
            err.reason()
        );
        std::env::remove_var("OSF_WORK_ITEM");
    }
}
