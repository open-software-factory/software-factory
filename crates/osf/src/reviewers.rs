//! The reviewer roster, and running one reviewer through its coding-agent
//! command-line tool, headless.
//!
//! osf never holds a model provider's API key. A reviewer is one of the
//! agents in [`crate::agents::AGENTS`], already installed and logged in on
//! this machine; osf only starts it with a prompt and, where the tool
//! supports it, a JSON Schema to constrain its answer. A repository's own
//! `osf.toml` picks the reviewers under `[agents]`.

use crate::agents::{self, Agent};
use crate::answer::{self, Answer};
use crate::lenses::Lens;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt as _;

pub use crate::agents::{ReadOnly, SchemaArg, Switches};

/// One reviewer: an agent, run with its own model family, through a fixed
/// command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Reviewer {
    /// The agent's name.
    pub name: String,
    /// The model family it answers with, from its agent's entry and, for an
    /// agent that runs many families, from its model.
    pub family: String,
    /// Why the family is unknown, when it is. Such a reviewer cannot take
    /// part: its run is could-not-run, with this reason.
    pub family_error: Option<String>,
    /// The argument list to run, in order. `{prompt_file}` is replaced with
    /// the path of a file holding the prompt, for an agent that reads one
    /// from a file rather than from standard input.
    pub command: Vec<String>,
    /// Extra environment from the agent's `[agents.launch]` template.
    pub env: Vec<(String, String)>,
    /// The documented settings that hold this agent to read-only tools.
    /// With `None` the agent has no such mode and is never started.
    pub read_only: Option<ReadOnly>,
    /// The documented switches that make this agent ignore the settings of
    /// the folder it starts in.
    pub clean_copy: Switches,
    /// The flag that introduces the answer schema, when this agent can be
    /// asked to validate its own output against one.
    pub schema_flag: Option<String>,
    /// How `schema_flag`'s value is given. Ignored when `schema_flag` is `None`.
    pub schema_as: SchemaArg,
    /// A JSON pointer to the answer inside the agent's own output
    /// envelope, such as `/structured_output`. Empty when the whole output
    /// is the answer.
    pub answer_pointer: String,
    /// The model this reviewer's agent should use, when pinned. Left
    /// unset, the agent falls back to its own default model.
    pub model: Option<String>,
    /// The flag that introduces `model`'s value on the agent's own
    /// command line, such as `"--model"`. Ignored when `model` is `None`.
    pub model_flag: Option<String>,
    /// The environment variable names that carry this reviewer's own
    /// provider credential. [`run_one`] starts this reviewer with only
    /// these, plus the variables every child needs to run at all; no other
    /// reviewer's credential is ever in its environment.
    pub credential_env: Vec<String>,
    /// The paths, relative to the real home directory, that this agent's
    /// own login needs. [`run_one`] copies only these into the reviewer's
    /// fresh home before it runs; nothing else of the real home, and no other
    /// reviewer's login, goes in. A path that is missing is left out and
    /// named in the run's notes.
    pub login_paths: Vec<String>,
    /// The read-only folder that holds the change's diff and log. It takes
    /// the place of `{review_dir}` in the read-only arguments and environment.
    pub review_dir: Option<PathBuf>,
    /// Whether a launch template supplied this reviewer's command. A
    /// template may carry its own authentication, which osf cannot see, so
    /// the credential preflight does not judge it.
    pub templated: bool,
}

impl Reviewer {
    /// Whether one of this reviewer's own credential variables holds a
    /// non-empty value. The preflight and the launch use this one check.
    fn credential_in_environment(&self) -> bool {
        self.credential_env
            .iter()
            .any(|var| std::env::var(var).is_ok_and(|value| !value.is_empty()))
    }

    /// The note for a reviewer whose credential variables are all empty.
    /// `None` when one is set, or when the reviewer names none.
    fn credential_missing_note(&self) -> Option<String> {
        if self.credential_in_environment() || self.credential_env.is_empty() {
            return None;
        }
        Some(format!(
            "credential variable {} is empty or not set",
            self.credential_env.join(" or ")
        ))
    }

    /// `text` with `{review_dir}` replaced by the review folder's path.
    fn fill(&self, text: &str) -> String {
        match &self.review_dir {
            Some(dir) => text.replace("{review_dir}", &dir.to_string_lossy()),
            None => text.to_string(),
        }
    }

    /// Whether this reviewer sits a change out because its family is one of
    /// `builder_families`: a builder's own family is no independent opinion.
    #[must_use]
    pub fn is_excluded_by(&self, builder_families: &std::collections::BTreeSet<String>) -> bool {
        self.family_error.is_none() && builder_families.contains(&self.family)
    }

    /// Why this reviewer has no way to sign in, when it has none at all.
    ///
    /// A credential variable counts when its value is non-empty. A login
    /// file counts when any one of its paths exists under `real_home`. When
    /// no credential variable is set and every login path is missing, the
    /// reviewer cannot answer, and no retry can change that: a missing key
    /// or login is deterministic. `None` means a named credential is set, a
    /// login file exists, the reviewer is templated, it names neither a
    /// credential variable nor a login path, or the home is unknown so the
    /// login files cannot be judged.
    #[must_use]
    pub fn missing_credentials(&self, real_home: Option<&Path>) -> Option<String> {
        if self.templated {
            return None;
        }
        if self.credential_in_environment() {
            return None;
        }
        if self.credential_env.is_empty() && self.login_paths.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(note) = self.credential_missing_note() {
            parts.push(note);
        }
        // Without a real home the login files' presence is unknown, not
        // absent. The credential variables can still be judged.
        if let Some(home) = real_home {
            let missing: Vec<&str> = self
                .login_paths
                .iter()
                .map(String::as_str)
                .filter(|path| !home.join(path).exists())
                .collect();
            if !self.login_paths.is_empty() && missing.len() != self.login_paths.len() {
                return None;
            }
            if !self.login_paths.is_empty() {
                parts.push(format!("login path {} is missing", missing.join(" or ")));
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("; "))
        }
    }

    /// `agent` as a reviewer running `model`, with `in_container`'s
    /// container mode when osf runs inside the factory container; `None` when
    /// `agent` never reviews.
    fn from_agent(
        agent: &Agent,
        model: Option<&str>,
        template: Option<&agents::LaunchTemplate>,
    ) -> Option<Self> {
        let review = agent.review.as_ref()?;
        let owned = |items: &[&str]| items.iter().map(ToString::to_string).collect();
        let (family, family_error) = match agent.family_for(model) {
            Ok(family) => (family.to_string(), None),
            Err(reason) => (crate::builder::UNKNOWN.to_string(), Some(reason)),
        };
        let read_only = review.in_container.or(review.read_only);
        Some(Reviewer {
            name: agent.name.to_string(),
            family,
            family_error,
            templated: template.is_some(),
            command: template
                .map_or_else(|| owned(agent.command), |template| template.command.clone()),
            env: template
                .map(|template| template.env.clone())
                .unwrap_or_default(),
            read_only,
            clean_copy: review.clean_copy,
            schema_flag: review.schema_flag.map(str::to_string),
            schema_as: review.schema_as,
            answer_pointer: review.answer_pointer.to_string(),
            model: model.map(str::to_string),
            model_flag: review.model_flag.map(str::to_string),
            credential_env: owned(review.credential_env),
            login_paths: owned(review.login_paths),
            review_dir: None,
        })
    }
}

/// One reviewer's outcome for one lens.
#[derive(Debug)]
pub enum Outcome {
    /// The reviewer answered, and the answer validated.
    Answered(Answer),
    /// The reviewer answered twice, and neither answer validated. Counts as missing.
    Invalid(String),
    /// The reviewer's harness could not be started, or exited non-zero.
    CouldNotRun(String),
    /// The reviewer ran past its time. Carried as data, so the caller names
    /// the limit that bound it without reading the reason's wording.
    TimedOut(Timeout),
}

/// How a reviewer's run ended past its time: what osf knows, never what the
/// reviewer printed.
#[derive(Debug, Clone)]
pub struct Timeout {
    pub reviewer: String,
    /// How long the run was given.
    pub waited: Duration,
    /// Whether killing the reviewer's process tree failed.
    pub kill_failed: bool,
    /// The category its partial output points to.
    pub category: crate::failure::Category,
    /// Whether the time ran out before the run could start at all.
    pub before_start: bool,
}

impl Timeout {
    /// The category as a hint to append to a reason; empty when unknown.
    #[must_use]
    pub fn hint(&self) -> String {
        if self.category == crate::failure::Category::Unknown {
            String::new()
        } else {
            format!("; its output points to: {}", self.category.phrase())
        }
    }

    /// The reason with no limit named, as `osf review post` style callers see it.
    fn reason(&self) -> String {
        let name = &self.reviewer;
        if self.before_start {
            format!(
                "reviewer '{name}' timed out after {:?} before it could start again",
                self.waited
            )
        } else if self.kill_failed {
            format!(
                "reviewer '{name}' timed out and could not be stopped{}",
                self.hint()
            )
        } else {
            format!(
                "reviewer '{name}' timed out after {:?} and was stopped{}",
                self.waited,
                self.hint()
            )
        }
    }
}

/// Why one run of a reviewer's command failed.
#[derive(Debug)]
enum Failure {
    Plain(String),
    /// The harness ran and exited with an error; carries what its output says.
    Exited(String, crate::failure::Cause),
    /// The harness ran past its time; carries what its partial output says.
    TimedOut(Timeout, crate::failure::Cause),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Failure::Plain(reason)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Plain(reason) | Failure::Exited(reason, _) => f.write_str(reason),
            Failure::TimedOut(timeout, _) => f.write_str(&timeout.reason()),
        }
    }
}

impl Failure {
    /// The outcome this failure ends an attempt with. Its cause, when it has
    /// one, replaces whatever an earlier run left in `cause`.
    fn into_outcome(self, cause: &mut Option<crate::failure::Cause>) -> Outcome {
        match self {
            Failure::Plain(reason) => Outcome::CouldNotRun(reason),
            Failure::Exited(reason, found) => {
                *cause = Some(found);
                Outcome::CouldNotRun(reason)
            }
            Failure::TimedOut(timeout, found) => {
                *cause = Some(found);
                Outcome::TimedOut(timeout)
            }
        }
    }
}

/// The reviewers `<root>/osf.toml` selects under `[agents]`, in the order it
/// names them, each in its own container mode. None when it names none.
///
/// # Errors
/// Returns an error when `<root>/osf.toml` is not valid TOML, or its
/// `[agents]` table does not match the shape [`agents::resolve`] accepts.
pub fn roster(root: &Path) -> Result<Vec<Reviewer>, String> {
    let selection = agents::selection(root)?;
    Ok(selection
        .reviewers
        .iter()
        .filter_map(|agent| {
            Reviewer::from_agent(agent, selection.model(agent), selection.launch(agent))
        })
        .collect())
}

/// Variable names every reviewer's child needs purely to run its own
/// program and find its own files, carried over from `osf`'s own
/// environment when present: never a credential, so the same names are safe
/// for every reviewer regardless of which one is starting.
#[cfg(unix)]
const RUN_ENV_VARS: &[&str] = &["PATH", "LANG", "LC_ALL", "TMPDIR"];
#[cfg(windows)]
const RUN_ENV_VARS: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "WINDIR",
];

/// A private, empty home directory for one reviewer run. It is removed whole
/// when it is dropped, on every path out of a run: an answer, a failure, a
/// timeout and a command that never starts.
struct RunHome {
    path: PathBuf,
}

impl RunHome {
    fn create() -> Result<Self, String> {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir() // osf: temp-dir allowed, one directory per reviewer run
            .join(format!(
                "osf-review-home-{}-{unique}-{n}",
                std::process::id()
            ));
        std::fs::create_dir(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("cannot protect {}: {e}", path.display()))?;
        }
        let home = Self { path };
        std::fs::create_dir(home.temp())
            .map_err(|e| format!("cannot create {}: {e}", home.temp().display()))?;
        #[cfg(windows)]
        for dir in [home.roaming(), home.local()] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        Ok(home)
    }

    /// The child's own temporary folder, inside its home. Some agents refuse
    /// to set up their sandbox helper when their home sits under the temporary
    /// folder they see, so the child's temporary folder must not hold its home.
    fn temp(&self) -> PathBuf {
        self.path.join("tmp")
    }

    /// Points the child's temporary folder here, after any variable that
    /// carried the parent's own over.
    fn apply_temp(&self, command: &mut Command) {
        command.env("TMPDIR", self.temp());
        #[cfg(windows)]
        command.env("TEMP", self.temp()).env("TMP", self.temp());
    }

    #[cfg(windows)]
    fn roaming(&self) -> PathBuf {
        self.path.join("AppData").join("Roaming")
    }

    #[cfg(windows)]
    fn local(&self) -> PathBuf {
        self.path.join("AppData").join("Local")
    }

    /// Points the child's home and, on Windows, its profile variables here.
    fn apply(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        #[cfg(windows)]
        command
            .env("USERPROFILE", &self.path)
            .env("APPDATA", self.roaming())
            .env("LOCALAPPDATA", self.local());
    }
}

impl RunHome {
    /// Copies each of `paths` from `real_home` into this home, and returns a
    /// note for each one left out because it is missing or not a path inside
    /// the home. A missing path is no error: the reviewer runs without it.
    ///
    /// # Errors
    /// Returns an error when a path exists but cannot be copied.
    fn seed_login(
        &self,
        real_home: Option<&Path>,
        paths: &[String],
    ) -> Result<Vec<String>, String> {
        let mut notes = Vec::new();
        for rel in paths {
            let rel_path = Path::new(rel);
            let inside = !rel.is_empty()
                && rel_path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)));
            if !inside {
                notes.push(format!(
                    "login path \"{rel}\" is not a path inside the home and was left out"
                ));
                continue;
            }
            let copied = match real_home {
                Some(real) => copy_path(&real.join(rel_path), &self.path.join(rel_path))
                    .map_err(|e| format!("cannot copy login path \"{rel}\": {e}"))?,
                None => false,
            };
            if !copied {
                notes.push(format!(
                    "login path \"{rel}\" is missing from the home directory; the reviewer ran without it"
                ));
            }
        }
        Ok(notes)
    }
}

/// The real home directory of the user running `osf`, when it is set.
pub(crate) fn real_home() -> Option<PathBuf> {
    #[cfg(unix)]
    let var = "HOME";
    #[cfg(windows)]
    let var = "USERPROFILE";
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Copies the file or directory at `source` to `dest`, and says whether
/// `source` existed. A symbolic link inside a directory is not followed.
pub(crate) fn copy_path(source: &Path, dest: &Path) -> std::io::Result<bool> {
    let meta = match std::fs::metadata(source) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if meta.is_dir() {
        copy_dir(source, dest)?;
    } else {
        std::fs::copy(source, dest)?;
    }
    Ok(true)
}

fn copy_dir(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = dest.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

impl Drop for RunHome {
    fn drop(&mut self) {
        // `remove_dir_all` does not follow a link: a home replaced by a link
        // loses the link, never the folder it points at.
        if let Err(e) = std::fs::remove_dir_all(&self.path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "osf: could not remove the reviewer home at {}",
                    self.path.display()
                );
            }
        }
    }
}

/// Runs `reviewer` against `prompt` for `lens` in `workdir`, and returns its
/// validated answer.
///
/// An answer that does not validate is asked for once more, with the
/// validation reason appended to the prompt; a second failure is reported
/// [`Outcome::Invalid`] rather than retried again. A harness that cannot
/// start, that runs past `timeout`, or that exits non-zero is
/// [`Outcome::CouldNotRun`], naming the reason. A run past `timeout` is
/// killed through [`crate::process::kill_tree`], the same tree-kill helper
/// `moon.rs` uses, so a coding-agent tool that spawns its own child
/// processes cannot outlive the timeout.
#[must_use]
pub fn run_one(
    reviewer: &Reviewer,
    prompt: &str,
    lens: &Lens,
    workdir: &Path,
    timeout: Duration,
) -> Outcome {
    run_one_noted(reviewer, prompt, lens, workdir, timeout).0
}

/// Runs a coding agent with write access for PR Doctor's builder: the same
/// command, provider credential and fresh home as a reviewer, with no
/// read-only switches and no code-host token in its environment. Returns its
/// standard output on a successful exit, or a reason it could not finish.
///
/// PR Doctor uses this only after selecting the builder from the one agent
/// list in `agents.rs`; the caller owns the worktree and the commit checks.
///
/// # Errors
/// Returns a reason when the agent cannot start, exits non-zero, or runs
/// past `timeout`.
pub fn run_write_agent(
    reviewer: &Reviewer,
    prompt: &str,
    workdir: &Path,
    timeout: Duration,
) -> Result<String, String> {
    let real_home = real_home();
    let mut notes = Vec::new();
    run_child(
        reviewer,
        prompt,
        "",
        workdir,
        timeout,
        real_home.as_deref(),
        &mut notes,
    )
    .map_err(|failure| failure.to_string())
}

/// [`run_one`], the run's notes (one for each of the reviewer's declared
/// `login_paths` that was missing, so it ran without it), and, when the last
/// run of the harness failed, the [`crate::failure::Cause`] its output gives.
/// The cause holds raw reviewer text, so the caller redacts it before saving.
#[must_use]
pub fn run_one_noted(
    reviewer: &Reviewer,
    prompt: &str,
    lens: &Lens,
    workdir: &Path,
    timeout: Duration,
) -> (Outcome, Vec<String>, Option<crate::failure::Cause>) {
    let mut notes = Vec::new();
    let mut cause = None;
    let outcome = run_with_retry(
        reviewer, prompt, lens, workdir, timeout, &mut notes, &mut cause,
    );
    (outcome, notes, cause)
}

fn run_with_retry(
    reviewer: &Reviewer,
    prompt: &str,
    lens: &Lens,
    workdir: &Path,
    timeout: Duration,
    notes: &mut Vec<String>,
    cause: &mut Option<crate::failure::Cause>,
) -> Outcome {
    let real_home = real_home();
    let real_home = real_home.as_deref();
    let started = std::time::Instant::now();
    if reviewer.read_only.is_none() {
        return Outcome::CouldNotRun(format!(
            "reviewer '{}' has no read-only mode",
            reviewer.name
        ));
    }
    // The first run and its retry share `timeout`.
    let left = || {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            Err(Timeout {
                reviewer: reviewer.name.clone(),
                waited: timeout,
                kill_failed: false,
                category: crate::failure::Category::Unknown,
                before_start: true,
            })
        } else {
            Ok(remaining)
        }
    };
    let schema = answer::schema_for(lens);
    let remaining = match left() {
        Ok(remaining) => remaining,
        Err(timeout) => return Outcome::TimedOut(timeout),
    };
    let raw = match run_child(
        reviewer, prompt, &schema, workdir, remaining, real_home, notes,
    ) {
        Ok(text) => text,
        Err(failure) => return failure.into_outcome(cause),
    };
    match validate_stage(&raw, reviewer, lens) {
        Ok(answer) => Outcome::Answered(answer),
        Err(reason) => {
            let retry_prompt = format!("{prompt}\n\nThe previous answer was invalid: {reason}");
            let remaining = match left() {
                Ok(remaining) => remaining,
                Err(timeout) => return Outcome::TimedOut(timeout),
            };
            match run_child(
                reviewer,
                &retry_prompt,
                &schema,
                workdir,
                remaining,
                real_home,
                notes,
            ) {
                Ok(raw) => match validate_stage(&raw, reviewer, lens) {
                    Ok(answer) => Outcome::Answered(answer),
                    Err(reason) => Outcome::Invalid(reason),
                },
                Err(failure) => failure.into_outcome(cause),
            }
        }
    }
}

/// `raw`'s answer text, pulled out of `reviewer.answer_pointer` when it
/// names one, then validated against `lens`.
fn validate_stage(raw: &str, reviewer: &Reviewer, lens: &Lens) -> Result<Answer, String> {
    let text = extract_pointer(raw, &reviewer.answer_pointer)?;
    answer::extract_and_validate(&text, lens)
}

/// `raw`, unchanged, when `pointer` is empty; otherwise the JSON value at
/// `pointer` inside `raw`'s own envelope, re-serialised as text so
/// [`answer::extract_and_validate`] can parse it the same way either path.
///
/// # Errors
/// Names the pointer when `raw` is not valid JSON, or holds nothing at
/// `pointer`.
fn extract_pointer(raw: &str, pointer: &str) -> Result<String, String> {
    if pointer.is_empty() {
        return Ok(raw.to_string());
    }
    let envelope: serde_json::Value = serde_json::from_str(raw.trim()).map_err(|e| {
        format!(
            "the answer envelope is not valid JSON at line {} column {}",
            e.line(),
            e.column()
        )
    })?;
    let found = envelope
        .pointer(pointer)
        .ok_or_else(|| format!("the answer envelope has nothing at \"{pointer}\""))?;
    serde_json::to_string(found).map_err(|_| format!("cannot read the value at \"{pointer}\""))
}

/// `program` as given on Unix. On Windows, a bare name is looked up on `PATH`
/// with each `PATHEXT` extension, because `Command` only adds `.exe` and an
/// agent installed with npm is a `.cmd` file.
#[cfg(windows)]
fn resolve_program(program: &str) -> std::ffi::OsString {
    let bare =
        Path::new(program).extension().is_none() && Path::new(program).components().count() == 1;
    let (true, Some(path)) = (bare, std::env::var_os("PATH")) else {
        return program.into();
    };
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    for dir in std::env::split_paths(&path) {
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return candidate.into_os_string();
            }
        }
    }
    program.into()
}

#[cfg(not(windows))]
fn resolve_program(program: &str) -> std::ffi::OsString {
    program.into()
}

/// `program` with `rest`, started in `workdir` with the allow-listed
/// environment and a fresh [`RunHome`], which must outlive the child. The
/// reviewer's template environment is applied first, so the fresh home and
/// the allow-listed variables always take precedence over it.
fn prepare_command(
    reviewer: &Reviewer,
    program: &str,
    rest: &[String],
    workdir: &Path,
    real_home: Option<&Path>,
) -> Result<(Command, RunHome, Vec<String>), String> {
    let home = RunHome::create()?;
    // A key in the environment is enough to sign in, so no login file is copied where a read tool could reach it.
    let key_in_environment = reviewer.credential_in_environment();
    let mut notes = if key_in_environment {
        Vec::new()
    } else {
        home.seed_login(real_home, &reviewer.login_paths)?
    };
    if let Some(note) = reviewer.credential_missing_note() {
        notes.push(note);
    }
    let mut command = Command::new(resolve_program(program));
    command.args(rest).current_dir(workdir).env_clear();
    // The template env comes first, so the fresh home below always wins:
    // a template must never point the child at the caller's own home.
    for (name, value) in &reviewer.env {
        command.env(name, reviewer.fill(value));
    }
    home.apply(&mut command);
    let read_only_env = reviewer.read_only.iter().flat_map(|mode| mode.env);
    for (name, value) in read_only_env.chain(reviewer.clean_copy.env) {
        command.env(name, reviewer.fill(value));
    }
    for var in RUN_ENV_VARS
        .iter()
        .copied()
        .chain(reviewer.credential_env.iter().map(String::as_str))
    {
        if let Ok(value) = std::env::var(var) {
            command.env(var, value);
        }
    }
    home.apply_temp(&mut command);
    Ok((command, home, notes))
}

/// One attempt at running `reviewer`'s harness to completion: its captured
/// standard output on a successful exit, or the reason it does not count as
/// one.
///
/// The child starts with an allow-listed environment: only [`RUN_ENV_VARS`]
/// (the variables any program needs to run at all, such as `PATH`), its own
/// fresh home directory holding only `reviewer.login_paths` copied from
/// `real_home`, and `reviewer.credential_env` (that reviewer's own provider
/// credential, by name). Every other reviewer's credential and login, and
/// `osf`'s own `GH_TOKEN`, stay out, whatever else is set on `osf`'s own
/// process. A missing login path adds a note to `notes`, once.
/// Why a reviewer that exited with an error failed: its name, exit code,
/// seconds run, and the category its output points to, never that output.
fn exit_reason(
    reviewer: &Reviewer,
    code: Option<i32>,
    elapsed: Duration,
    stdout: &str,
    stderr: &str,
) -> String {
    let code = code.map_or_else(|| "no exit code".to_string(), |c| c.to_string());
    format!(
        "reviewer '{}' exited with code {code} after {:.1} s: {}",
        reviewer.name,
        elapsed.as_secs_f64(),
        crate::failure::classify(stdout, stderr).phrase()
    )
}

/// The text a pipe-draining thread read, or nothing when it never started.
fn joined(reader: Option<std::thread::JoinHandle<String>>) -> String {
    reader
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default()
}

fn run_child(
    reviewer: &Reviewer,
    prompt: &str,
    schema: &str,
    workdir: &Path,
    timeout: Duration,
    real_home: Option<&Path>,
    notes: &mut Vec<String>,
) -> Result<String, Failure> {
    let prompt_file = write_temp_file("osf-review-prompt", prompt)?;
    let schema_file = write_temp_file("osf-review-schema", schema)?;
    let cleanup = || {
        let _ = std::fs::remove_file(&prompt_file);
        let _ = std::fs::remove_file(&schema_file);
    };

    let args = build_args(reviewer, &prompt_file, &schema_file, schema);
    let Some((program, rest)) = args.split_first() else {
        cleanup();
        return Err(format!("reviewer '{}' has an empty command", reviewer.name).into());
    };

    let (mut command, _home, home_notes) =
        match prepare_command(reviewer, program, rest, workdir, real_home) {
            Ok(prepared) => prepared,
            Err(e) => {
                cleanup();
                return Err(e.into());
            }
        };
    for note in home_notes {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);

    let started = std::time::Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            cleanup();
            return Err(format!("cannot run reviewer '{}': {e}", reviewer.name).into());
        }
    };

    // Every pipe is drained, and the prompt written, on its own thread,
    // started before `wait_timeout` below: a harness that never reads its
    // stdin, given a prompt bigger than the pipe's own buffer, would
    // otherwise block a synchronous write forever, on the same thread that
    // is supposed to be enforcing `timeout`. `wait_timeout` alone then
    // governs the whole run; the writer unblocks (with an error) once the
    // timeout branch below kills the child and its pipe closes.
    let stdout_reader = child
        .stdout
        .take()
        .map(|mut pipe| std::thread::spawn(move || read_all(&mut pipe)));
    let stderr_reader = child
        .stderr
        .take()
        .map(|mut pipe| std::thread::spawn(move || read_all(&mut pipe)));
    let prompt_owned = prompt.to_string();
    let stdin_writer = child
        .stdin
        .take()
        .map(|mut stdin| std::thread::spawn(move || stdin.write_all(prompt_owned.as_bytes())));

    let status = match child.wait_timeout(timeout) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let killed = crate::process::kill_tree(&child);
            let _ = child.kill();
            let _ = child.wait();
            let partial_out = joined(stdout_reader);
            let partial_err = joined(stderr_reader);
            let _ = stdin_writer.map(std::thread::JoinHandle::join);
            cleanup();
            let cause = crate::failure::cause(&partial_out, &partial_err);
            return Err(Failure::TimedOut(
                Timeout {
                    reviewer: reviewer.name.clone(),
                    waited: timeout,
                    kill_failed: killed.is_err(),
                    category: crate::failure::classify(&partial_out, &partial_err),
                    before_start: false,
                },
                cause,
            ));
        }
        Err(e) => {
            cleanup();
            return Err(format!("cannot wait for reviewer '{}': {e}", reviewer.name).into());
        }
    };

    // Joined so the writer thread always finishes cleanly, but never
    // inspected: a harness that exits before reading the whole prompt (or
    // never reads it at all, the way this crate's own fake harness does)
    // closes its end of the pipe under it, and a broken-pipe write error
    // from that is not a sign the harness failed. Its own exit status,
    // checked below, is the only thing that decides that.
    let _stdin_result = stdin_writer.map(|h| {
        h.join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the stdin writer thread panicked")))
    });
    let stdout_text = joined(stdout_reader);
    // Reviewer text never reaches osf's output, the journal or a posted
    // review: `failure::classify` reads it and returns only a category. A
    // failed attempt's `failure::cause` keeps its tail for the run artifact
    // alone, and the caller redacts it first.
    let stderr_text = joined(stderr_reader);
    cleanup();

    if !status.success() {
        let reason = exit_reason(
            reviewer,
            status.code(),
            started.elapsed(),
            &stdout_text,
            &stderr_text,
        );
        return Err(Failure::Exited(
            reason,
            crate::failure::cause(&stdout_text, &stderr_text),
        ));
    }
    Ok(stdout_text)
}

/// `reviewer.command`, with `{prompt_file}` replaced by `prompt_file`'s
/// path, `schema_flag`/its value appended when the reviewer declares one,
/// and `model_flag`/`model` appended when both are set. The schema value is `schema_file`, or `schema` when inlined.
fn build_args(
    reviewer: &Reviewer,
    prompt_file: &Path,
    schema_file: &Path,
    schema: &str,
) -> Vec<String> {
    let prompt_path = prompt_file.to_string_lossy().into_owned();
    let mut args: Vec<String> = reviewer
        .command
        .iter()
        .map(|token| {
            if token == "{prompt_file}" {
                prompt_path.clone()
            } else {
                token.clone()
            }
        })
        .collect();
    if let Some(read_only) = &reviewer.read_only {
        args.extend(read_only.args.iter().map(|arg| reviewer.fill(arg)));
    }
    args.extend(
        reviewer
            .clean_copy
            .args
            .iter()
            .map(|arg| reviewer.fill(arg)),
    );
    if let Some(flag) = &reviewer.schema_flag {
        args.push(flag.clone());
        args.push(match reviewer.schema_as {
            SchemaArg::Path => schema_file.to_string_lossy().into_owned(),
            SchemaArg::Inline => schema.to_string(),
        });
    }
    if let (Some(flag), Some(model)) = (&reviewer.model_flag, &reviewer.model) {
        args.push(flag.clone());
        args.push(model.clone());
    }
    args
}

/// A file unique to this process and this call, under the OS temp
/// directory, holding `content`.
fn write_temp_file(prefix: &str, content: &str) -> Result<PathBuf, String> {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir() // osf: temp-dir allowed, one file per reviewer run
        .join(format!("{prefix}-{}-{unique}", std::process::id()));
    std::fs::write(&path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Reads a pipe to the end, discarding a read error's content but not its
/// occurrence: a partial read is still worth the caller having.
fn read_all(pipe: &mut impl std::io::Read) -> String {
    let mut buf = String::new();
    let _ = std::io::Read::read_to_string(pipe, &mut buf);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn reviewer(name: &str, command: Vec<&str>) -> Reviewer {
        Reviewer {
            name: name.to_string(),
            family: "test-family".to_string(),
            family_error: None,
            command: command.into_iter().map(str::to_string).collect(),
            env: Vec::new(),
            read_only: Some(ReadOnly {
                args: &[],
                env: &[],
            }),
            clean_copy: Switches {
                args: &[],
                env: &[],
            },
            schema_flag: None,
            schema_as: SchemaArg::default(),
            answer_pointer: String::new(),
            model: None,
            model_flag: None,
            credential_env: Vec::new(),
            login_paths: Vec::new(),
            review_dir: None,
            templated: false,
        }
    }

    /// Prints the child's `HOME` and every file under it, in order.
    #[cfg(unix)]
    fn file_lister(login_paths: &[&str]) -> Reviewer {
        let mut r = reviewer(
            "file-lister",
            vec![
                "sh",
                "-c",
                "printf '%s|' \"$HOME\"; cd \"$HOME\" && find . -type f | sort | tr '\\n' ' '",
            ],
        );
        r.login_paths = login_paths.iter().map(ToString::to_string).collect();
        r
    }

    #[test]
    fn missing_credentials_names_the_key_and_the_login_path() {
        let home = crate::test_support::TempDir::new("osf-reviewers-preflight");
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = vec!["OSF_TEST_PREFLIGHT_KEY".to_string()];
        r.login_paths = vec![".preflight/auth.json".to_string()];
        let reason = r
            .missing_credentials(Some(home.as_ref()))
            .expect("no credential");
        assert!(reason.contains("OSF_TEST_PREFLIGHT_KEY"), "{reason}");
        assert!(reason.contains(".preflight/auth.json"), "{reason}");
        let file = home.join(".preflight/auth.json");
        std::fs::create_dir_all(file.parent().expect("parent")).expect("dir creates");
        std::fs::write(&file, "{}").expect("file writes");
        assert_eq!(r.missing_credentials(Some(home.as_ref())), None);
    }

    #[test]
    fn a_set_credential_variable_alone_passes_the_preflight() {
        let _env = crate::test_support::serial();
        std::env::set_var("OSF_TEST_PREFLIGHT_SET", "value");
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = vec!["OSF_TEST_PREFLIGHT_SET".to_string()];
        r.login_paths = vec![".nope/auth.json".to_string()];
        let home = crate::test_support::TempDir::new("osf-reviewers-preflight-env");
        assert_eq!(r.missing_credentials(Some(home.as_ref())), None);
        std::env::remove_var("OSF_TEST_PREFLIGHT_SET");
    }

    #[test]
    fn a_templated_reviewer_is_not_judged_by_the_preflight() {
        let mut r = reviewer("preflight", vec!["true"]);
        r.templated = true;
        r.credential_env = vec!["OSF_TEST_PREFLIGHT_UNSET".to_string()];
        r.login_paths = vec![".nope/auth.json".to_string()];
        let home = crate::test_support::TempDir::new("osf-reviewers-preflight-templated");
        assert_eq!(r.missing_credentials(Some(home.as_ref())), None);
    }

    #[test]
    fn an_empty_credential_variable_is_treated_as_unset() {
        let _env = crate::test_support::serial();
        std::env::set_var("OSF_TEST_PREFLIGHT_EMPTY", "");
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = vec!["OSF_TEST_PREFLIGHT_EMPTY".to_string()];
        let home = crate::test_support::TempDir::new("osf-reviewers-preflight-empty");
        assert!(r.missing_credentials(Some(home.as_ref())).is_some());
        std::env::remove_var("OSF_TEST_PREFLIGHT_EMPTY");
    }

    #[test]
    fn a_credential_variable_is_judged_when_the_home_is_unknown() {
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = vec!["OSF_TEST_PREFLIGHT_NOHOME".to_string()];
        r.login_paths = vec![".nope/auth.json".to_string()];
        let reason = r
            .missing_credentials(None)
            .expect("the variable is still judged");
        assert!(reason.contains("OSF_TEST_PREFLIGHT_NOHOME"), "{reason}");
        assert!(!reason.contains(".nope/auth.json"), "{reason}");
    }

    #[test]
    fn login_paths_alone_are_unknown_when_the_home_is_unknown() {
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = Vec::new();
        r.login_paths = vec![".nope/auth.json".to_string()];
        assert_eq!(r.missing_credentials(None), None);
    }

    #[test]
    fn one_present_login_path_of_two_passes_the_preflight() {
        let home = crate::test_support::TempDir::new("osf-reviewers-preflight-many");
        let mut r = reviewer("preflight", vec!["true"]);
        r.credential_env = Vec::new();
        r.login_paths = vec![".one/auth.json".to_string(), ".two/auth.json".to_string()];
        let reason = r
            .missing_credentials(Some(home.as_ref()))
            .expect("no login file exists yet");
        assert!(
            reason.contains(".one/auth.json") && reason.contains(".two/auth.json"),
            "{reason}"
        );
        let second = home.join(".two/auth.json");
        std::fs::create_dir_all(second.parent().expect("parent")).expect("dir creates");
        std::fs::write(&second, "{}").expect("file writes");
        assert_eq!(r.missing_credentials(Some(home.as_ref())), None);
        std::fs::remove_file(&second).expect("file removes");
        let first = home.join(".one/auth.json");
        std::fs::create_dir_all(first.parent().expect("parent")).expect("dir creates");
        std::fs::write(&first, "{}").expect("file writes");
        assert_eq!(r.missing_credentials(Some(home.as_ref())), None);
    }

    /// A stand-in real home holding two harnesses' logins and an unrelated file.
    #[cfg(unix)]
    fn stand_in_home() -> crate::test_support::TempDir {
        let home = crate::test_support::TempDir::new("osf-reviewers-real-home");
        for (path, text) in [
            (".a-login/auth.json", "login-a"),
            (".b-login/auth.json", "login-b"),
            (".unrelated", "other"),
        ] {
            let file = home.join(path);
            std::fs::create_dir_all(file.parent().expect("parent")).expect("dir creates");
            std::fs::write(file, text).expect("file writes");
        }
        home
    }

    #[cfg(unix)]
    fn run_lister(
        reviewer: &Reviewer,
        real_home: &Path,
    ) -> (String, Vec<String>, Result<(), String>) {
        let mut notes = Vec::new();
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only lists its HOME
        let out = run_child(
            reviewer,
            "",
            answer::SCHEMA,
            &workdir,
            Duration::from_secs(30),
            Some(real_home),
            &mut notes,
        );
        match out {
            Ok(text) => (text, notes, Ok(())),
            Err(e) => (String::new(), notes, Err(e.to_string())),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_reviewers_home_holds_only_its_own_declared_login() {
        let real = stand_in_home();
        let (out, notes, result) = run_lister(&file_lister(&[".a-login/auth.json"]), &real);
        result.expect("the lister runs");
        let (home, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "./.a-login/auth.json");
        assert!(notes.is_empty(), "{notes:?}");
        assert!(
            !Path::new(home).exists(),
            "the home is removed after the run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_login_directory_is_copied_whole_and_the_real_home_is_left_alone() {
        let real = stand_in_home();
        let (out, _notes, result) = run_lister(&file_lister(&[".b-login"]), &real);
        result.expect("the lister runs");
        let (_, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "./.b-login/auth.json");
        let kept = std::fs::read_to_string(real.join(".b-login/auth.json")).expect("source reads");
        assert_eq!(kept, "login-b");
    }

    #[cfg(unix)]
    #[test]
    fn no_login_file_is_copied_when_the_reviewers_key_is_in_the_environment() {
        let real = stand_in_home();
        let mut lister = file_lister(&[".a-login/auth.json"]);
        lister.credential_env = vec!["OSF_TEST_LOGIN_SKIP_KEY".to_string()];
        std::env::set_var("OSF_TEST_LOGIN_SKIP_KEY", "a-key-held-in-the-environment");
        let (out, notes, result) = run_lister(&lister, &real);
        std::env::remove_var("OSF_TEST_LOGIN_SKIP_KEY");
        result.expect("the lister runs");
        let (_, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "");
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_empty_or_unset_key_is_noted_by_name() {
        let real = stand_in_home();
        let mut lister = file_lister(&[]);
        lister.credential_env = vec!["OSF_TEST_EMPTY_KEY".to_string()];
        std::env::set_var("OSF_TEST_EMPTY_KEY", "");
        let (_, notes, result) = run_lister(&lister, &real);
        std::env::remove_var("OSF_TEST_EMPTY_KEY");
        result.expect("the lister runs");
        assert!(
            notes
                .iter()
                .any(|n| n == "credential variable OSF_TEST_EMPTY_KEY is empty or not set"),
            "{notes:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unset_key_note_does_not_claim_no_credential_when_a_login_was_seeded() {
        let real = stand_in_home();
        let mut lister = file_lister(&[".a-login/auth.json"]);
        lister.credential_env = vec!["OSF_TEST_UNSET_KEY".to_string()];
        std::env::remove_var("OSF_TEST_UNSET_KEY");
        let (out, notes, result) = run_lister(&lister, &real);
        result.expect("the lister runs");
        let (_, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "./.a-login/auth.json", "the login was seeded");
        assert!(
            notes
                .iter()
                .any(|n| n == "credential variable OSF_TEST_UNSET_KEY is empty or not set"),
            "{notes:?}"
        );
        assert!(
            notes.iter().all(|n| !n.contains("no credential")),
            "{notes:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_clean_copy_environment_and_arguments_reach_the_child() {
        let mut r = reviewer(
            "switch-reporter",
            vec![
                "sh",
                "-c",
                "printf '%s|%s' \"$IGNORE_PROJECT\" \"$1\"",
                "sh",
            ],
        );
        r.clean_copy = Switches {
            args: &["--ignore-project"],
            env: &[("IGNORE_PROJECT", "yes")],
        };
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only prints a variable
        let out = run_child(
            &r,
            "",
            answer::SCHEMA,
            &workdir,
            Duration::from_secs(30),
            None,
            &mut Vec::new(),
        )
        .expect("the reporter runs");
        assert_eq!(out, "yes|--ignore-project");
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_login_path_is_noted_and_is_not_an_error() {
        let real = stand_in_home();
        let lister = file_lister(&[".a-login/auth.json", ".gone/auth.json"]);
        let (out, notes, result) = run_lister(&lister, &real);
        result.expect("a missing path is not an error");
        let (home, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "./.a-login/auth.json");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes.iter().all(|n| n.contains(".gone/auth.json")),
            "{notes:?}"
        );
        assert!(
            !Path::new(home).exists(),
            "the home is removed after the run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_login_path_outside_the_home_is_noted_and_never_copied() {
        let real = stand_in_home();
        let lister = file_lister(&["../escape", "/etc/hostname", ""]);
        let (out, notes, result) = run_lister(&lister, &real);
        result.expect("the lister runs");
        let (_, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "");
        assert_eq!(notes.len(), 3, "{notes:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_unknown_real_home_notes_every_login_path_as_missing() {
        let mut notes = Vec::new();
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only lists its HOME
        let out = run_child(
            &file_lister(&[".a-login/auth.json"]),
            "",
            answer::SCHEMA,
            &workdir,
            Duration::from_secs(30),
            None,
            &mut notes,
        )
        .expect("the lister runs");
        let (_, files) = out.split_once('|').expect("home and files");
        assert_eq!(files.trim(), "");
        assert_eq!(notes.len(), 1, "{notes:?}");
    }

    /// Prints the child's `HOME` and how many entries that directory holds.
    #[cfg(unix)]
    fn home_reporter() -> Reviewer {
        reviewer(
            "home-reporter",
            vec![
                "sh",
                "-c",
                "printf '%s|%s' \"$HOME\" \"$(ls -A \"$HOME\" | grep -v '^tmp$' | wc -l)\"",
            ],
        )
    }

    #[cfg(unix)]
    #[test]
    fn each_reviewer_run_gets_its_own_fresh_empty_home() {
        let parent_home = std::env::var("HOME").unwrap_or_default();
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only prints its HOME
        let mut homes = Vec::new();
        for _ in 0..2 {
            let out = run_child(
                &home_reporter(),
                "",
                answer::SCHEMA,
                &workdir,
                Duration::from_secs(30),
                None,
                &mut Vec::new(),
            )
            .expect("the reporter runs");
            let (home, count) = out.split_once('|').expect("home and count");
            assert_ne!(home, parent_home);
            assert_eq!(
                count.trim(),
                "0",
                "the home starts empty, apart from the child's own temporary folder"
            );
            assert!(
                !Path::new(home).exists(),
                "the home is removed after the run"
            );
            homes.push(home.to_string());
        }
        assert_eq!(homes.len(), 2);
        assert_ne!(homes.first(), homes.get(1));
    }

    #[test]
    fn with_no_agents_table_there_is_no_reviewer() {
        let r = roster(&std::env::temp_dir()).expect("roster"); // osf: temp-dir allowed, no osf.toml is read from it here
        assert_eq!(r, Vec::<Reviewer>::new());
    }

    fn agent(name: &str) -> &'static Agent {
        agents::AGENTS
            .iter()
            .find(|a| a.name == name)
            .expect("agent is in the list")
    }

    #[test]
    fn a_reviewer_uses_its_launch_override() {
        let agent = agents::AGENTS
            .iter()
            .find(|a| {
                a.review
                    .as_ref()
                    .is_some_and(|r| r.read_only.is_some() || r.in_container.is_some())
            })
            .expect("a reviewer that can run");
        let root = crate::test_support::TempDir::new("osf-reviewer-launch");
        std::fs::write(
            root.join("osf.toml"),
            format!(
                "[agents]\nreviewers = [\"{name}\"]\n\n[agents.launch.{name}]\ncommand = [\"my-command\", \"--review\"]\nenv = {{ A = \"B\" }}\n",
                name = agent.name
            ),
        )
        .expect("write osf.toml");
        let roster = roster(&root).expect("roster");
        assert_eq!(roster.len(), 1);
        let reviewer = roster.first().expect("one reviewer");
        assert_eq!(reviewer.command, vec!["my-command", "--review"]);
        assert_eq!(reviewer.env, vec![("A".to_string(), "B".to_string())]);
    }

    #[test]
    fn a_launch_env_reaches_the_child_command() {
        let mut r = reviewer("a-reviewer", vec!["x"]);
        r.env = vec![("A".to_string(), "B".to_string())];
        let (command, _home, _notes) =
            prepare_command(&r, "x", &[], Path::new("/tmp"), None).expect("prepares");
        let mut found = false;
        for (name, value) in command.get_envs() {
            if name == "A" && value == Some(std::ffi::OsStr::new("B")) {
                found = true;
            }
        }
        assert!(found, "the template env reaches the child");
    }

    #[test]
    fn a_launch_env_cannot_replace_the_fresh_home() {
        let mut r = reviewer("a-reviewer", vec!["x"]);
        r.env = vec![("HOME".to_string(), "/caller-home".to_string())];
        let (command, home, _notes) =
            prepare_command(&r, "x", &[], Path::new("/tmp"), None).expect("prepares");
        let mut found = false;
        for (name, value) in command.get_envs() {
            if name == "HOME" {
                found = value == Some(home.path.as_os_str());
            }
        }
        assert!(found, "the fresh home wins over the template env");
    }

    #[test]
    fn a_launch_env_value_sees_the_review_dir() {
        let mut r = reviewer("a-reviewer", vec!["x"]);
        r.review_dir = Some(PathBuf::from("/review"));
        r.env = vec![("A".to_string(), "{review_dir}".to_string())];
        let (command, _home, _notes) =
            prepare_command(&r, "x", &[], Path::new("/tmp"), None).expect("prepares");
        let mut got = None;
        for (name, value) in command.get_envs() {
            if name == "A" {
                got = value.map(|v| v.to_string_lossy().into_owned());
            }
        }
        assert_eq!(got.as_deref(), Some("/review"));
    }

    #[test]
    fn a_launch_env_cannot_override_a_read_only_setting() {
        let mut r = reviewer("a-reviewer", vec!["x"]);
        r.read_only = Some(ReadOnly {
            args: &[],
            env: &[("A", "read-only")],
        });
        r.env = vec![("A".to_string(), "template".to_string())];
        let (command, _home, _notes) =
            prepare_command(&r, "x", &[], Path::new("/tmp"), None).expect("prepares");
        let mut got = None;
        for (name, value) in command.get_envs() {
            if name == "A" {
                got = value.map(|v| v.to_string_lossy().into_owned());
            }
        }
        assert_eq!(got.as_deref(), Some("read-only"));
    }

    #[test]
    fn a_launch_env_cannot_override_an_allow_listed_variable() {
        if let Ok(path) = std::env::var("PATH") {
            let mut r = reviewer("a-reviewer", vec!["x"]);
            r.env = vec![("PATH".to_string(), "/bad".to_string())];
            let (command, _home, _notes) =
                prepare_command(&r, "x", &[], Path::new("/tmp"), None).expect("prepares");
            let mut got = None;
            for (name, value) in command.get_envs() {
                if name == "PATH" {
                    got = value.map(|v| v.to_string_lossy().into_owned());
                }
            }
            assert_eq!(got.as_deref(), Some(path.as_str()));
        }
    }

    #[test]
    fn the_codex_reviewer_runs_with_its_own_sandbox_off() {
        let r = Reviewer::from_agent(agent("codex"), None, None).expect("codex reviews");
        let args = build_args(&r, Path::new("/tmp/p"), Path::new("/tmp/s"), answer::SCHEMA);
        assert!(args.contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
        assert!(!args.contains(&"--sandbox".to_string()));
    }

    #[test]
    fn the_roster_is_built_from_the_agent_list_in_the_order_osf_toml_names_it() {
        let root = crate::test_support::TempDir::new("osf-reviewers-roster-select");
        std::fs::write(
            root.join("osf.toml"),
            "[agents]\nreviewers = [\"codex\", \"dsh\"]\n[agents.models]\ncodex = \"o4-mini\"\n",
        )
        .expect("osf.toml writes");
        let r = roster(&root).expect("roster");
        let names: Vec<&str> = r.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["codex", "dsh"]);
        let codex = r.first().expect("codex entry");
        assert_eq!(codex.family, "openai");
        assert_eq!(codex.command, vec!["codex", "exec"]);
        assert_eq!(codex.model.as_deref(), Some("o4-mini"));
        assert_eq!(codex.login_paths, vec![".codex/auth.json"]);
        assert_eq!(r.get(1).expect("dsh entry").model, None);
    }

    fn roster_with_model(agent: &str, model: Option<&str>) -> Reviewer {
        let root = crate::test_support::TempDir::new("osf-reviewers-roster-family");
        let models = model.map_or_else(String::new, |m| {
            format!("[agents.models]\n{agent} = \"{m}\"\n")
        });
        std::fs::write(
            root.join("osf.toml"),
            format!("[agents]\nreviewers = [\"{agent}\"]\n{models}"),
        )
        .expect("osf.toml writes");
        roster(&root).expect("roster").remove(0)
    }

    #[test]
    fn a_many_family_reviewer_takes_its_family_from_its_model() {
        let r = roster_with_model("opencode", Some("openrouter/qwen/qwen3-coder-next"));
        assert_eq!((r.family.as_str(), r.family_error), ("qwen", None));
    }

    #[test]
    fn a_many_family_reviewer_on_a_claude_model_is_anthropic_and_sits_out_an_anthropic_build() {
        let r = roster_with_model("opencode", Some("openrouter/anthropic/claude-sonnet-5"));
        assert_eq!(r.family, "anthropic");
        let builders = std::collections::BTreeSet::from(["anthropic".to_string()]);
        assert!(r.is_excluded_by(&builders));
        let other = std::collections::BTreeSet::from(["openai".to_string()]);
        assert!(!r.is_excluded_by(&other));
    }

    #[test]
    fn a_many_family_reviewer_on_an_unknown_model_has_no_family_and_a_reason() {
        let r = roster_with_model("opencode", Some("acme/frobnicator-1"));
        let reason = r.family_error.expect("a reason");
        assert!(reason.contains("acme/frobnicator-1"), "{reason}");
        let unset = roster_with_model("opencode", None);
        assert!(unset.family_error.is_some());
    }

    #[test]
    fn an_agent_the_list_does_not_hold_is_refused_with_its_name() {
        let root = crate::test_support::TempDir::new("osf-reviewers-roster-unknown");
        std::fs::write(
            root.join("osf.toml"),
            "[agents]\nreviewers = [\"copilot\"]\n",
        )
        .expect("osf.toml writes");
        let e = roster(&root).expect_err("an unknown reviewer is refused");
        assert!(e.contains("unknown agent \"copilot\""), "{e}");
    }
    #[test]
    fn build_args_substitutes_the_prompt_file_and_appends_the_schema_flag() {
        let mut r = reviewer("fake", vec!["fake", "{prompt_file}"]);
        r.schema_flag = Some("--schema".to_string());
        r.schema_as = SchemaArg::Path;
        let args = build_args(
            &r,
            Path::new("/tmp/prompt.txt"),
            Path::new("/tmp/schema.json"),
            answer::SCHEMA,
        );
        assert_eq!(
            args,
            vec!["fake", "/tmp/prompt.txt", "--schema", "/tmp/schema.json"]
        );
    }

    #[test]
    fn build_args_appends_the_model_flag_and_value_when_both_are_set() {
        let mut r = reviewer("fake", vec!["fake"]);
        r.model_flag = Some("--model".to_string());
        r.model = Some("claude-sonnet-5".to_string());
        let args = build_args(
            &r,
            Path::new("/tmp/prompt.txt"),
            Path::new("/tmp/schema.json"),
            answer::SCHEMA,
        );
        assert_eq!(args, vec!["fake", "--model", "claude-sonnet-5"]);
    }

    #[test]
    fn build_args_omits_the_model_flag_when_no_model_is_set() {
        let mut r = reviewer("fake", vec!["fake"]);
        r.model_flag = Some("--model".to_string());
        let args = build_args(
            &r,
            Path::new("/tmp/prompt.txt"),
            Path::new("/tmp/schema.json"),
            answer::SCHEMA,
        );
        assert_eq!(args, vec!["fake"]);
    }

    #[test]
    fn build_args_inlines_the_schema_it_is_given() {
        let mut r = reviewer("fake", vec!["fake"]);
        r.schema_flag = Some("--json-schema".to_string());
        r.schema_as = SchemaArg::Inline;
        let args = build_args(
            &r,
            Path::new("/tmp/prompt.txt"),
            Path::new("/tmp/schema.json"),
            "{\"given\":true}",
        );
        assert_eq!(args, vec!["fake", "--json-schema", "{\"given\":true}"]);
    }

    #[test]
    fn build_args_puts_the_read_only_arguments_right_after_the_command() {
        let mut r = reviewer("fake", vec!["fake", "exec"]);
        r.read_only = Some(ReadOnly {
            args: &["--sandbox", "read-only"],
            env: &[],
        });
        r.schema_flag = Some("--schema".to_string());
        let args = build_args(&r, Path::new("/tmp/p"), Path::new("/tmp/s"), answer::SCHEMA);
        assert_eq!(
            args,
            vec![
                "fake",
                "exec",
                "--sandbox",
                "read-only",
                "--schema",
                "/tmp/s"
            ]
        );
    }

    #[test]
    fn build_args_puts_the_clean_copy_switches_after_the_read_only_arguments() {
        let mut r = reviewer("fake", vec!["fake", "exec"]);
        r.read_only = Some(ReadOnly {
            args: &["--sandbox", "read-only"],
            env: &[],
        });
        r.clean_copy = Switches {
            args: &["--ignore-user-config"],
            env: &[],
        };
        let args = build_args(&r, Path::new("/tmp/p"), Path::new("/tmp/s"), answer::SCHEMA);
        assert_eq!(
            args,
            vec![
                "fake",
                "exec",
                "--sandbox",
                "read-only",
                "--ignore-user-config"
            ]
        );
    }

    #[test]
    fn the_review_folder_fills_its_placeholder_in_the_read_only_arguments() {
        let mut r = reviewer("fake", vec!["fake"]);
        r.read_only = Some(ReadOnly {
            args: &["--add-dir", "{review_dir}"],
            env: &[],
        });
        r.review_dir = Some(PathBuf::from("/tmp/review-folder"));
        let args = build_args(&r, Path::new("/tmp/p"), Path::new("/tmp/s"), answer::SCHEMA);
        assert_eq!(args, vec!["fake", "--add-dir", "/tmp/review-folder"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_read_only_environment_reaches_the_child() {
        let mut r = reviewer(
            "env-reporter",
            vec!["sh", "-c", "printf '%s' \"$MODE_FLAG\""],
        );
        r.read_only = Some(ReadOnly {
            args: &[],
            env: &[("MODE_FLAG", "locked")],
        });
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only prints a variable
        let out = run_child(
            &r,
            "",
            answer::SCHEMA,
            &workdir,
            Duration::from_secs(30),
            None,
            &mut Vec::new(),
        )
        .expect("the reporter runs");
        assert_eq!(out, "locked");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_reviewer_names_its_exit_code_time_and_category_but_not_its_text() {
        let r = reviewer(
            "synthetic",
            vec![
                "sh",
                "-c",
                "echo '{\"type\":\"error\",\"message\":\"Missing Authentication header sk-SECRET123\",\"statusCode\":401}'; exit 1",
            ],
        );
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the child only prints
        let err = run_child(
            &r,
            "",
            answer::SCHEMA,
            &workdir,
            Duration::from_secs(30),
            None,
            &mut Vec::new(),
        )
        .expect_err("the reviewer fails")
        .to_string();
        assert!(
            err.starts_with("reviewer 'synthetic' exited with code 1 after "),
            "{err}"
        );
        assert!(
            err.contains("the provider rejected the credential"),
            "{err}"
        );
        assert!(
            !err.contains("SECRET123") && !err.contains("Missing"),
            "{err}"
        );
    }

    #[test]
    fn the_home_is_gone_after_a_normal_run_and_after_a_failed_spawn() {
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, nothing is written there
                                            // This test program itself, asked to list no tests, starts and exits on
                                            // every platform; the other program does not exist.
        let this_program = std::env::current_exe()
            .expect("the test program has a path")
            .to_string_lossy()
            .into_owned();
        let runs = [
            (this_program.as_str(), true),
            ("osf-no-such-program-for-this-test", false),
        ];
        let args: Vec<String> = ["--list", "--exact", "osf-no-such-test-name"]
            .iter()
            .map(ToString::to_string)
            .collect();
        for (program, starts) in runs {
            let r = reviewer("synthetic", vec![program]);
            let (mut command, home, _) =
                prepare_command(&r, program, &args, &workdir, None).expect("prepares");
            let path = home.path.clone();
            assert!(path.exists(), "the home exists while the run is prepared");
            let spawned = command.spawn();
            assert_eq!(spawned.is_ok(), starts, "{program}");
            if let Ok(mut child) = spawned {
                let _ = child.wait();
            }
            drop(home);
            assert!(!path.exists(), "the home must be gone: {program}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_home_replaced_by_a_link_loses_the_link_and_not_the_folder_it_points_at() {
        let outside = crate::test_support::TempDir::new("osf-reviewers-outside");
        let decoy = outside.join("auth.json");
        std::fs::write(&decoy, "decoy").expect("decoy");
        let home = RunHome::create().expect("home");
        let path = home.path.clone();
        std::fs::remove_dir_all(&path).expect("the harness removes its home");
        std::os::unix::fs::symlink(&*outside, &path).expect("link");
        drop(home);
        assert!(decoy.exists(), "a file outside the home must survive");
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "the link is gone"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_reviewer_with_no_read_only_mode_never_starts() {
        let marker = crate::test_support::TempDir::new("osf-reviewers-no-read-only");
        let started = marker.join("started");
        let mut r = reviewer(
            "no-sandbox",
            vec!["sh", "-c", &format!("touch '{}'", started.display())],
        );
        r.read_only = None;
        let lens: Lens = toml::from_str(include_str!("../defaults/review-lenses/correctness.toml"))
            .expect("shipped lens parses");
        let workdir = std::env::temp_dir(); // osf: temp-dir allowed, the harness never starts
        match run_one(&r, "prompt", &lens, &workdir, Duration::from_secs(30)) {
            Outcome::CouldNotRun(reason) => {
                assert!(reason.contains("no read-only mode"), "{reason}");
            }
            other => panic!("expected could-not-run, got {other:?}"),
        }
        assert!(!started.exists(), "the harness must never start");
    }

    #[test]
    fn extract_pointer_returns_the_raw_text_when_no_pointer_is_set() {
        assert_eq!(
            extract_pointer("{\"a\":1}", "").expect("no pointer"),
            "{\"a\":1}"
        );
    }

    #[test]
    fn extract_pointer_pulls_the_named_field_out_of_the_envelope() {
        let envelope = r#"{"structured_output":{"lens":"x"},"other":1}"#;
        let extracted = extract_pointer(envelope, "/structured_output").expect("pointer resolves");
        assert_eq!(extracted, r#"{"lens":"x"}"#);
    }

    #[test]
    fn extract_pointer_names_the_pointer_when_nothing_is_there() {
        let e =
            extract_pointer(r#"{"other":1}"#, "/structured_output").expect_err("missing pointer");
        assert!(e.contains("/structured_output"), "{e}");
    }

    #[test]
    fn extract_pointer_names_the_pointer_when_the_envelope_is_not_json() {
        let e =
            extract_pointer("not json at all", "/structured_output").expect_err("not JSON at all");
        assert!(e.contains("JSON"), "{e}");
    }
}
