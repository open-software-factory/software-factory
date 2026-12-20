//! Minimal git plumbing: shells out to the `git` binary the same way a
//! person would, so `osf scan` and `osf verify` see exactly what git sees.
//! Every function takes the directory to run in, so a test can point it at
//! a throwaway repository instead of the real one.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Git could not run, or the command it ran failed. Distinct from git
/// running fine and reporting that there is nothing to see.
#[derive(Debug)]
pub struct GitError(String);

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

/// Removes every inherited `GIT_*` variable from `command`, so a git call aimed at one directory is never redirected by a caller's own `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE`.
pub fn scrub_git_env(command: &mut Command) {
    for (key, _) in std::env::vars() {
        if key.starts_with("GIT_") {
            command.env_remove(key);
        }
    }
}

/// The variable naming which index file git reads. Tests name it through this constant, so no test code spells the variable out.
pub(crate) const INDEX_FILE_VAR: &str = "GIT_INDEX_FILE";

/// The `GIT_*` variables that tell git which repository to use, as opposed
/// to `GIT_INDEX_FILE`, which only names which index to read once the
/// repository is already settled.
const LOCATING_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// Removes only the `GIT_*` variables that name which repository to use, and leaves `GIT_INDEX_FILE` and everything else alone, for a child such as moon that finds its repository from its working directory and runs git itself.
pub(crate) fn scrub_locating_git_env(command: &mut Command) {
    for var in LOCATING_VARS {
        command.env_remove(var);
    }
}

/// `dir`'s own `.git` directory, absolute, resolved with every locating
/// variable already removed so the answer is `dir`'s and not a caller's.
/// This is also the correct answer from inside a linked worktree: git
/// resolves it to that worktree's own `<main>/.git/worktrees/<name>`.
fn absolute_git_dir(dir: &Path) -> Option<PathBuf> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["rev-parse", "--absolute-git-dir"]);
    for var in LOCATING_VARS {
        command.env_remove(var);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(PathBuf::from(text.trim()))
}

/// Whether `a` and `b` name the same path component, case-insensitively on
/// Windows (where the filesystem itself is), byte-for-byte elsewhere.
fn path_component_matches(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Whether every component of `parent` is a prefix of `child`'s own
/// components, in order: `child` is `parent` itself or somewhere under it.
fn path_contains(parent: &Path, child: &Path) -> bool {
    let mut child_components = child.components();
    for parent_component in parent.components() {
        match child_components.next() {
            Some(c) if path_component_matches(parent_component.as_os_str(), c.as_os_str()) => {}
            _ => return false,
        }
    }
    true
}

/// Whether `index_file` lies inside `dir`'s own git directory: the only
/// case that makes it the index a caller working in `dir` is entitled to
/// read. Canonicalises both sides first, so a symlink or a case difference
/// never causes a false negative on Windows.
fn index_file_is_within_dirs_git_dir(index_file: &std::ffi::OsStr, dir: &Path) -> bool {
    let Some(git_dir) = absolute_git_dir(dir) else {
        return false;
    };
    let Ok(git_dir) = std::fs::canonicalize(&git_dir) else {
        return false;
    };
    let Ok(index_file) = std::fs::canonicalize(Path::new(index_file)) else {
        return false;
    };
    path_contains(&git_dir, &index_file)
}

/// Removes the repository-locating `GIT_*` variables from `command`, so a
/// git call aimed at `dir` finds its repository from `dir`, never from a
/// caller's own inherited `GIT_DIR`/`GIT_WORK_TREE`. An inherited
/// `GIT_INDEX_FILE` is kept only when its own absolute path lies inside
/// `dir`'s own git directory (a pre-commit hook's `git commit -a` sets
/// exactly that, so the staged-content scan can still read it); otherwise
/// it is removed, since a path outside `dir`'s own git directory names some
/// other repository's index and cannot be read against `dir`'s objects.
/// Also forces `LC_ALL=C` and removes `LANGUAGE`, so git's own messages are
/// stable English text a caller can match, whatever locale is inherited.
pub fn scrub_git_env_for_dir(command: &mut Command, dir: &Path) {
    scrub_with_index(command, dir, std::env::var_os(INDEX_FILE_VAR));
}

/// [`scrub_git_env_for_dir`] with the inherited `GIT_INDEX_FILE` passed in, so a test never has to set a process-wide variable.
fn scrub_with_index(command: &mut Command, dir: &Path, index_file: Option<std::ffi::OsString>) {
    scrub_locating_git_env(command);
    if let Some(index_file) = index_file {
        if !index_file_is_within_dirs_git_dir(&index_file, dir) {
            command.env_remove(INDEX_FILE_VAR);
        }
    }
    command.env("LC_ALL", "C");
    command.env_remove("LANGUAGE");
}

fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    run_with_index(dir, args, std::env::var_os(INDEX_FILE_VAR))
}

fn run_with_index(
    dir: &Path,
    args: &[&str],
    index_file: Option<std::ffi::OsString>,
) -> Result<Vec<u8>, GitError> {
    let mut command = Command::new("git");
    command.current_dir(dir).args(args);
    if let Some(f) = &index_file {
        command.env(INDEX_FILE_VAR, f);
    }
    scrub_with_index(&mut command, dir, index_file);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(GitError(format!(
        "git {} failed: {}",
        args.iter()
            .map(|arg| if arg.starts_with("http.extraheader=") {
                "http.extraheader=<redacted>"
            } else {
                arg
            })
            .collect::<Vec<_>>()
            .join(" "),
        stderr.trim()
    )))
}

fn run_text(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    run(dir, args).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn split_nul(raw: &[u8]) -> Vec<String> {
    raw.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Every path git tracks, optionally under one subtree.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn tracked_files(dir: &Path, under: Option<&Path>) -> Result<Vec<String>, GitError> {
    let mut args = vec!["ls-files".to_string(), "-z".to_string()];
    if let Some(p) = under {
        args.push(p.to_string_lossy().replace('\\', "/"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run(dir, &refs).map(|raw| split_nul(&raw))
}

/// The best common ancestor of `a` and `b`: the point they diverged from.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `a` and `b` share no
/// common ancestor. Git reports that case with an empty stderr, so the
/// message here names the likely cause instead of repeating nothing.
pub fn merge_base(dir: &Path, a: &str, b: &str) -> Result<String, GitError> {
    let mut command = Command::new("git");
    command.current_dir(dir).args(["merge-base", a, b]);
    scrub_git_env_for_dir(&mut command, dir);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.trim().is_empty() {
        return Err(GitError(format!(
            "no common ancestor between {a} and {b}; fetch full history (for example a shallow clone)"
        )));
    }
    Err(GitError(format!(
        "git merge-base {a} {b} failed: {}",
        stderr.trim()
    )))
}

/// Every commit hash in `range`, oldest first.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `range` does not resolve.
pub fn commit_hashes(dir: &Path, range: &str) -> Result<Vec<String>, GitError> {
    let text = run_text(dir, &["log", "--format=%H", "--reverse", range])?;
    Ok(text.lines().map(str::to_string).collect())
}

/// Whether `hash` is a merge commit that introduces nothing of its own: it
/// has exactly two parents, `git merge-tree --write-tree` merges them with no
/// conflict, and the tree that gives is the merge commit's own tree. A
/// conflict resolved either way, a dropped change and an extra edit all make
/// the trees differ or the merge conflict.
///
/// Anything else is `false`, so a caller fails closed: more than two
/// parents, a merge that conflicts, and a git too old for `merge-tree
/// --write-tree` (before 2.38) or one that errors. A commit with fewer than
/// two parents is never a merge.
///
/// # Errors
/// Returns an error if git cannot read `hash`'s parents or tree in `dir`.
pub fn is_clean_merge(dir: &Path, hash: &str) -> Result<bool, GitError> {
    let line = run_text(dir, &["rev-list", "--parents", "-n", "1", hash])?;
    let ids: Vec<&str> = line.split_whitespace().collect();
    let [_, first, second] = ids.as_slice() else {
        return Ok(false);
    };
    let tree = run_text(dir, &["rev-parse", &format!("{hash}^{{tree}}")])?;
    let Some(merged) = merge_tree_in_scratch_store(dir, first, second)? else {
        return Ok(false);
    };
    Ok(merged.lines().next().map(str::trim) == Some(tree.trim()))
}

/// `path` as one entry of `GIT_ALTERNATE_OBJECT_DIRECTORIES`, a list split on
/// `:` (`;` on Windows). git reads an entry in double quotes C-style, so a
/// path holding the separator, a quote or a backslash is quoted and escaped.
fn alternate_entry(path: &str) -> String {
    let separator = if cfg!(windows) { ';' } else { ':' };
    if !path.contains([separator, '"', '\\']) {
        return path.to_string();
    }
    let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// The output of `git merge-tree --write-tree <first> <second>`, or `None`
/// when it conflicts or fails. The merge writes its objects, and a checkout
/// may be read-only, so they go to a scratch object store that is removed
/// afterwards, while the repository's own objects are only read through an
/// alternate.
fn merge_tree_in_scratch_store(
    dir: &Path,
    first: &str,
    second: &str,
) -> Result<Option<String>, GitError> {
    let objects = run_text(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    )?;
    let base = std::env::temp_dir(); // osf: temp-dir allowed, unique per call (pid and time) and removed after
    let scratch = base.join(format!(
        "osf-merge-tree-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&scratch)
        .map_err(|e| GitError(format!("cannot create {}: {e}", scratch.display())))?;
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["merge-tree", "--write-tree", first, second]);
    scrub_git_env_for_dir(&mut command, dir);
    command.env("GIT_OBJECT_DIRECTORY", &scratch).env(
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        alternate_entry(objects.trim()),
    );
    let output = command.output();
    let removed = std::fs::remove_dir_all(&scratch);
    let output = output.map_err(|e| GitError(format!("cannot run git: {e}")))?;
    removed.map_err(|e| GitError(format!("cannot remove {}: {e}", scratch.display())))?;
    if output.status.success() {
        Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
    } else {
        Ok(None)
    }
}

/// One commit's full message.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `hash` does not resolve.
pub fn commit_message(dir: &Path, hash: &str) -> Result<String, GitError> {
    run_text(dir, &["log", "-1", "--format=%B", hash])
}

/// One commit's author email.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `hash` does not resolve.
pub fn commit_author_email(dir: &Path, hash: &str) -> Result<String, GitError> {
    run_text(dir, &["log", "-1", "--format=%ae", hash]).map(|t| t.trim().to_string())
}

/// `HEAD`'s full commit message.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn head_message(dir: &Path) -> Result<String, GitError> {
    run_text(dir, &["log", "-1", "--format=%B", "HEAD"])
}

/// Creates a detached worktree at `path` from `HEAD`.
///
/// # Errors
/// Returns an error if git cannot create the worktree.
pub fn worktree_add(dir: &Path, path: &Path) -> Result<(), GitError> {
    run(
        dir,
        &[
            "worktree",
            "add",
            "--detach",
            path.to_string_lossy().as_ref(),
            "HEAD",
        ],
    )
    .map(|_| ())
}

/// Removes a linked worktree at `path`.
///
/// # Errors
/// Returns an error if git cannot remove the worktree.
pub fn worktree_remove(dir: &Path, path: &Path) -> Result<(), GitError> {
    run(
        dir,
        &[
            "worktree",
            "remove",
            "--force",
            path.to_string_lossy().as_ref(),
        ],
    )
    .map(|_| ())
}

/// Fetches `refspec` from `remote` into `FETCH_HEAD`.
///
/// # Errors
/// Returns an error if git cannot fetch.
pub fn fetch_ref(dir: &Path, remote: &Path, refspec: &str) -> Result<(), GitError> {
    run(
        dir,
        &[
            "fetch",
            "--no-tags",
            remote.to_string_lossy().as_ref(),
            refspec,
        ],
    )
    .map(|_| ())
}

/// Pushes `refspec` to `remote` in `dir` with `token` passed only as an
/// `http.extraheader` on this one command, never in the URL, a git config
/// file, or a file on disk. There is no force option: a non-fast-forward push
/// is refused by git.
///
/// # Errors
/// Returns an error if git cannot run in `dir` or the push fails.
pub fn push_with_token(
    dir: &Path,
    remote: &str,
    refspec: &str,
    token: &str,
) -> Result<(), GitError> {
    let credential = crate::assets::base64_encode(&format!("x-access-token:{token}"));
    let header = format!("http.extraheader=AUTHORIZATION: basic {credential}");
    run(dir, &["-c", &header, "push", "--quiet", remote, refspec])
        .map(|_| ())
        .map_err(|_| GitError("git push failed".to_string()))
}

/// Paths staged for commit: added, copied, modified or renamed. A deleted
/// path is never scanned, since there is no content left to check.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn staged_files(dir: &Path) -> Result<Vec<String>, GitError> {
    staged_files_with_index(dir, std::env::var_os(INDEX_FILE_VAR))
}

fn staged_files_with_index(
    dir: &Path,
    index_file: Option<std::ffi::OsString>,
) -> Result<Vec<String>, GitError> {
    run_with_index(
        dir,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--diff-filter=ACMR",
        ],
        index_file,
    )
    .map(|raw| split_nul(&raw))
}

/// How one path changed between `base` and `head`. A rename is its own
/// case, carrying both paths, rather than a deletion paired with an
/// unrelated addition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangedPath {
    Added(String),
    Modified(String),
    Deleted(String),
    Renamed { from: String, to: String },
}

impl ChangedPath {
    /// The path to read at `base`, or `None` when the change added it.
    #[must_use]
    pub fn base_path(&self) -> Option<&str> {
        match self {
            ChangedPath::Added(_) => None,
            ChangedPath::Modified(p) | ChangedPath::Deleted(p) => Some(p),
            ChangedPath::Renamed { from, .. } => Some(from),
        }
    }

    /// The path to read at `head`, or `None` when the change deleted it.
    #[must_use]
    pub fn head_path(&self) -> Option<&str> {
        match self {
            ChangedPath::Deleted(_) => None,
            ChangedPath::Added(p) | ChangedPath::Modified(p) => Some(p),
            ChangedPath::Renamed { to, .. } => Some(to),
        }
    }

    /// The path this change is best named by: `head`'s, when there is one,
    /// else `base`'s, so a plain deletion still names something.
    #[must_use]
    pub fn display_path(&self) -> &str {
        self.head_path().or_else(|| self.base_path()).unwrap_or("")
    }
}

/// Every path that differs between `base` and `head`, at their merge base:
/// the change this range actually introduces, not whatever `base` itself
/// has gained or lost on its own since the two diverged. A renamed path is
/// reported once, as [`ChangedPath::Renamed`], carrying both its old and
/// new name, rather than as a deletion plus an unrelated addition.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` or
/// `head` does not resolve.
pub fn diff_name_status_between(
    dir: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<ChangedPath>, GitError> {
    let range = format!("{base}...{head}");
    let raw = run(dir, &["diff", "--name-status", "-M", "-z", &range])?;
    let mut tokens = split_nul(&raw).into_iter();
    let mut out = Vec::new();
    while let Some(status) = tokens.next() {
        if let Some(change) = changed_path_from_status(&status, &mut tokens) {
            out.push(change);
        }
    }
    Ok(out)
}

/// Builds one [`ChangedPath`] from a `git diff --name-status -M -z` status
/// token (such as `M` or `R100`) and the path token(s) that follow it in
/// the same NUL-separated stream: one for every status but a rename or a
/// copy, which carry two. A type change (`T`, such as a file replaced by a
/// symlink at the same path) is treated like `M`: the path is compared at
/// both revisions, so content that stops being parseable there is reported
/// as unparsed rather than silently dropped. `None` for a status this
/// build has no case for, so one unrecognised entry never stops the rest
/// being read.
fn changed_path_from_status(
    status: &str,
    tokens: &mut impl Iterator<Item = String>,
) -> Option<ChangedPath> {
    match status.as_bytes().first()? {
        b'A' => Some(ChangedPath::Added(tokens.next()?)),
        b'M' | b'T' => Some(ChangedPath::Modified(tokens.next()?)),
        b'D' => Some(ChangedPath::Deleted(tokens.next()?)),
        b'R' => Some(ChangedPath::Renamed {
            from: tokens.next()?,
            to: tokens.next()?,
        }),
        b'C' => {
            tokens.next()?;
            Some(ChangedPath::Added(tokens.next()?))
        }
        _ => None,
    }
}

/// Paths that differ between `base` and `HEAD`: added, copied, modified or
/// renamed. A `base` that is a tree, such as the empty tree, is compared
/// directly, since a tree has no merge base with `HEAD`.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` does not resolve.
pub fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>, GitError> {
    let range = format!("{base}...HEAD");
    let mut args = vec!["diff", "--name-only", "-z", "--diff-filter=ACMR"];
    if is_tree(dir, base) {
        args.extend([base, "HEAD"]);
    } else {
        args.push(&range);
    }
    run(dir, &args).map(|raw| split_nul(&raw))
}

/// Every commit hash in `base..HEAD`, oldest first; every commit reachable
/// from `HEAD` when `base` is a tree, such as the empty tree.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` does not resolve.
pub fn commits_since(dir: &Path, base: &str) -> Result<Vec<String>, GitError> {
    if is_tree(dir, base) {
        return commit_hashes(dir, "HEAD");
    }
    commit_hashes(dir, &format!("{base}..HEAD"))
}

/// The content of `path` as staged in the index right now.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `path` is not staged.
pub fn staged_content(dir: &Path, path: &str) -> Result<Vec<u8>, GitError> {
    run(dir, &["show", &format!(":{path}")])
}

/// The blob hash git would commit for `path` if the index were committed
/// right now: the stage-0 entry `git ls-files --stage` already carries,
/// cheaper than hashing the staged content itself and just as sensitive to
/// an index-only change nothing on disk shows.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `path` is not staged.
pub fn staged_blob_hash(dir: &Path, path: &str) -> Result<String, GitError> {
    let text = run_text(dir, &["ls-files", "--stage", "--", path])?;
    text.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .map(str::to_string)
        .ok_or_else(|| GitError(format!("{path} is not staged")))
}

/// The content of `path` as it is at `rev`.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `path` does not exist at `rev`.
pub fn content_at(dir: &Path, rev: &str, path: &str) -> Result<Vec<u8>, GitError> {
    run(dir, &["show", &format!("{rev}:{path}")])
}

/// Every file under `prefix` (a path ending in `/`) in the tree at `rev`.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `rev` does not resolve.
pub fn files_at(dir: &Path, rev: &str, prefix: &str) -> Result<Vec<String>, GitError> {
    run(
        dir,
        &["ls-tree", "-r", "--name-only", "-z", rev, "--", prefix],
    )
    .map(|raw| split_nul(&raw))
}

/// Whether `path` exists in the tree at `rev`.
///
/// # Errors
/// Returns an error if git cannot run, or `rev` does not resolve. A path
/// that is simply not there at `rev` is `Ok(false)`, never an error, so a
/// caller can tell that apart from a read that failed for some other
/// reason.
pub fn path_exists_at(dir: &Path, rev: &str, path: &str) -> Result<bool, GitError> {
    let output = run(dir, &["ls-tree", rev, "--", path])?;
    Ok(!output.is_empty())
}

/// The branch a fresh clone checks out: the remote's `HEAD` symbol, else
/// `main`, else `master`.
///
/// # Errors
/// Returns an error if none of the three can be found.
pub fn default_branch(dir: &Path) -> Result<String, GitError> {
    if let Ok(text) = run_text(
        dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        if let Some(name) = text.trim().strip_prefix("origin/") {
            return Ok(name.to_string());
        }
    }
    for candidate in ["main", "master"] {
        if run(dir, &["rev-parse", "--verify", "--quiet", candidate]).is_ok() {
            return Ok(candidate.to_string());
        }
    }
    Err(GitError(
        "cannot find a default branch: no origin/HEAD, no main, no master".to_string(),
    ))
}

/// The ref a `git push` with no explicit refspec compares against, first
/// match wins: `<remote>/<default-branch>` on the remote being pushed to,
/// when the caller names one and that ref exists; the current branch's
/// configured upstream (`@{u}`); `origin/<default-branch>` when no remote is
/// named; the default branch on any other remote that has one; and last the
/// empty tree. A repository with no remote ref at all, such as a fresh
/// clone that never fetched, is therefore compared with nothing, so a first
/// push checks every commit and file it sends. [`changed_files`] and
/// [`commits_since`] both accept the empty tree as a base.
///
/// # Errors
/// Returns an error when git cannot give the empty tree's id.
pub fn upstream_ref(dir: &Path, remote: Option<&str>) -> Result<String, GitError> {
    let default = default_branch(dir).ok();
    let on_remote = |name: &str| {
        default
            .as_deref()
            .map(|b| format!("{name}/{b}"))
            .filter(|r| commit_exists(dir, r))
    };
    if let Some(found) = remote.and_then(on_remote) {
        return Ok(found);
    }
    if let Ok(text) = run_text(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    ) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    if remote.is_none() {
        if let Some(found) = on_remote("origin") {
            return Ok(found);
        }
    }
    if let Some(branch) = &default {
        if let Some(found) = any_remote_ref_named(dir, branch)? {
            return Ok(found);
        }
    }
    empty_tree(dir)
}

/// The first remote-tracking ref (`<remote>/<branch>`) for `branch` on any remote.
fn any_remote_ref_named(dir: &Path, branch: &str) -> Result<Option<String>, GitError> {
    let text = run_text(
        dir,
        &["for-each-ref", "--format=%(refname:short)", "refs/remotes/"],
    )?;
    let suffix = format!("/{branch}");
    Ok(text
        .lines()
        .find(|r| r.ends_with(&suffix) && commit_exists(dir, r))
        .map(str::to_string))
}

/// The id of the empty tree in `dir`'s hash format, which git knows without the object being stored.
fn empty_tree(dir: &Path) -> Result<String, GitError> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(std::process::Stdio::null());
    scrub_git_env_for_dir(&mut command, dir);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if !output.status.success() {
        return Err(GitError(format!(
            "git hash-object failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// True when `rev` names a tree, such as the empty tree [`upstream_ref`] falls back to.
fn is_tree(dir: &Path, rev: &str) -> bool {
    run_text(dir, &["cat-file", "-t", rev]).is_ok_and(|t| t.trim() == "tree")
}

/// The `origin` remote, split into the host it lives on, the owner, and
/// the repository name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub host: String,
    pub owner: String,
    pub name: String,
}

/// The `origin` remote: `github.com`, `acme`, `repo` for any of
/// `https://github.com/acme/repo.git`, `ssh://git@github.com/acme/repo`,
/// or `git@github.com:acme/repo.git`.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, there is no `origin`, or
/// its URL has no owner and repository segments.
pub fn remote(dir: &Path) -> Result<Remote, GitError> {
    let url = run_text(dir, &["remote", "get-url", "origin"])?;
    parse_remote(url.trim()).ok_or_else(|| {
        GitError(format!(
            "cannot read a host, an owner and a name from the origin URL '{}'",
            url.trim()
        ))
    })
}

/// A remote URL of any of the three common shapes, or `None` when it has
/// no host or fewer than two path segments.
fn parse_remote(url: &str) -> Option<Remote> {
    let (authority, path) = match url.find("://") {
        Some(i) => url.get(i + 3..)?.split_once('/')?,
        None => url.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?.split(':').next()?;
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut segments = path.rsplit('/');
    let name = segments.next().filter(|s| !s.is_empty())?;
    let owner = segments.next().filter(|s| !s.is_empty())?;
    if host.is_empty() {
        return None;
    }
    Some(Remote {
        host: host.to_string(),
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

/// Turns a git-reported forward-slash path into a real path under `dir`.
#[must_use]
pub fn to_local_path(dir: &Path, git_path: &str) -> PathBuf {
    dir.join(git_path.replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// Whether git's own wording for `stderr` says plainly that `dir` sits in
/// no git repository at all, as against any other failure such as a bare
/// repository's own "must be run in a work tree" answer.
fn says_no_repository_here(stderr: &str) -> bool {
    stderr.contains("not a git repository")
}

/// `dir`'s repository root, if it has one with a working tree.
///
/// `Ok(None)` when git ran cleanly and said plainly that `dir` is not
/// inside a git repository. `Err` for anything else: git could not start,
/// `dir` sits in a bare repository, or any other git failure.
///
/// # Errors
/// Returns an error for every failure except a plain "not a git
/// repository" answer.
pub fn repo_root_if_any(dir: &Path) -> Result<Option<PathBuf>, GitError> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["rev-parse", "--show-toplevel"]);
    scrub_git_env_for_dir(&mut command, dir);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        return Ok(Some(PathBuf::from(text.trim())));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if says_no_repository_here(&stderr) {
        return Ok(None);
    }
    Err(GitError(format!(
        "git rev-parse --show-toplevel failed: {}",
        stderr.trim()
    )))
}

/// The repository's working-tree root.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `dir` is not inside a
/// git repository.
pub fn repo_root(dir: &Path) -> Result<PathBuf, GitError> {
    repo_root_if_any(dir)?.ok_or_else(|| GitError("not a git repository".to_string()))
}

/// `HEAD`'s short commit hash.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn head_short_sha(dir: &Path) -> Result<String, GitError> {
    run_text(dir, &["rev-parse", "--short", "HEAD"]).map(|t| t.trim().to_string())
}

/// `HEAD`'s full commit hash.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn head_sha(dir: &Path) -> Result<String, GitError> {
    run_text(dir, &["rev-parse", "HEAD"]).map(|t| t.trim().to_string())
}

/// True when `rev` resolves to a commit in `dir`; false, never an error,
/// when it does not.
#[must_use]
pub fn commit_exists(dir: &Path, rev: &str) -> bool {
    run(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .is_ok()
}

/// Tracked paths whose working tree differs from the index right now: a
/// file staged for commit and then edited again shows up here too, so a
/// caller can tell the author that two versions of it were checked.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn unstaged_files(dir: &Path) -> Result<Vec<String>, GitError> {
    run(dir, &["diff", "--name-only", "-z"]).map(|raw| split_nul(&raw))
}

/// One key's value from `dir`'s own local git config, never the global or
/// system config. `Ok(None)` when the key is not set there at all.
///
/// # Errors
/// Returns an error only when git itself cannot run or fails for a reason
/// other than the key being unset.
pub fn config_get_local(dir: &Path, key: &str) -> Result<Option<String>, GitError> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["config", "--local", "--get", key]);
    scrub_git_env_for_dir(&mut command, dir);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        return Ok(Some(text.trim().to_string()));
    }
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(GitError(format!(
        "git config --get {key} failed: {}",
        stderr.trim()
    )))
}

/// Sets `key` to `value` in `dir`'s own local git config.
///
/// # Errors
/// Returns an error if git cannot run in `dir` or the write fails.
pub fn config_set_local(dir: &Path, key: &str, value: &str) -> Result<(), GitError> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["config", "--local", key, value]);
    scrub_git_env_for_dir(&mut command, dir);
    let output = command
        .output()
        .map_err(|e| GitError(format!("cannot run git: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(GitError(format!(
        "git config {key} {value} failed: {}",
        stderr.trim()
    )))
}

/// Every path that differs between `rev` and the working tree plus index,
/// added, modified, deleted or renamed alike. Unlike [`changed_files`],
/// nothing is filtered out: a deleted path still names a changed path.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `rev` does not resolve.
pub fn diff_name_only(dir: &Path, rev: &str) -> Result<Vec<String>, GitError> {
    run_text(dir, &["diff", "--name-only", rev]).map(|t| t.lines().map(str::to_string).collect())
}

/// One raw `git diff --numstat` line per changed path: added lines, then
/// deleted lines, then the path, tab-separated. A binary file reports `-`
/// for both counts.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `rev` does not resolve.
pub fn diff_numstat(dir: &Path, rev: &str) -> Result<Vec<String>, GitError> {
    run_text(dir, &["diff", "--numstat", rev]).map(|t| t.lines().map(str::to_string).collect())
}

/// One `(status, path)` pair per changed path against `rev`: the status
/// letter git reports (`A`, `M`, `D`, `R100`, ...), reduced to its first
/// character, and, for a rename or copy, the new path.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `rev` does not resolve.
pub fn diff_name_status(dir: &Path, rev: &str) -> Result<Vec<(char, String)>, GitError> {
    let text = run_text(dir, &["diff", "--name-status", rev])?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(2, '\t');
            let status = fields.next()?.chars().next()?;
            let rest = fields.next()?;
            let path = rest.rsplit('\t').next().unwrap_or(rest);
            Some((status, path.to_string()))
        })
        .collect())
}

/// The unified diff against `rev`, with no context lines, so every line
/// after a hunk header is either an addition or a deletion.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `rev` does not resolve.
pub fn diff_patch(dir: &Path, rev: &str) -> Result<String, GitError> {
    run_text(dir, &["diff", "--no-color", "--unified=0", rev])
}

/// Added and removed line counts for one path. A binary file has two zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Numstat {
    pub added: u64,
    pub removed: u64,
    /// The path at `head`; the new name for a rename.
    pub path: String,
}

/// Line counts for every path that differs between `base` and `head`, at
/// their merge base, with renames detected.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` or
/// `head` does not resolve.
pub fn diff_numstat_between(dir: &Path, base: &str, head: &str) -> Result<Vec<Numstat>, GitError> {
    let range = format!("{base}...{head}");
    run(dir, &["diff", "--numstat", "-M", "-z", &range]).map(|raw| parse_numstat_z(&raw))
}

/// Line counts for every path that differs between `base` and `HEAD`, as
/// [`changed_files`] reads the range: a `base` that is a tree is compared
/// directly. A deleted path is included.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` does not resolve.
pub fn numstat_since(dir: &Path, base: &str) -> Result<Vec<Numstat>, GitError> {
    let range = format!("{base}...HEAD");
    let mut args = vec!["diff", "--numstat", "-M", "-z"];
    if is_tree(dir, base) {
        args.extend([base, "HEAD"]);
    } else {
        args.push(&range);
    }
    run(dir, &args).map(|raw| parse_numstat_z(&raw))
}

/// The full unified diff of `base...HEAD`, with no colour. A `base` that is a
/// tree is compared directly.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` does not resolve.
pub fn diff_full_since(dir: &Path, base: &str) -> Result<String, GitError> {
    let range = format!("{base}...HEAD");
    let mut args = vec!["diff", "--no-color"];
    if is_tree(dir, base) {
        args.extend([base, "HEAD"]);
    } else {
        args.push(&range);
    }
    run_text(dir, &args)
}

/// The commit log of `base..HEAD`, with no colour; every commit reachable
/// from `HEAD` when `base` is a tree.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, such as when `base` does not resolve.
pub fn log_since(dir: &Path, base: &str) -> Result<String, GitError> {
    let range = format!("{base}..HEAD");
    let target = if is_tree(dir, base) { "HEAD" } else { &range };
    run_text(dir, &["log", "--no-color", target])
}

/// The full object id `rev` names in `dir`.
///
/// # Errors
/// Returns an error if git cannot run in `dir`, or `rev` does not resolve.
pub fn resolve_rev(dir: &Path, rev: &str) -> Result<String, GitError> {
    run_text(dir, &["rev-parse", "--verify", rev]).map(|t| t.trim().to_string())
}

/// Parses `git diff --numstat -M -z`: `added<TAB>removed<TAB>path<NUL>`, and
/// for a rename `added<TAB>removed<TAB><NUL>old<NUL>new<NUL>`.
fn parse_numstat_z(raw: &[u8]) -> Vec<Numstat> {
    let mut tokens = split_nul(raw).into_iter();
    let mut out = Vec::new();
    while let Some(token) = tokens.next() {
        let mut fields = token.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            let _old = tokens.next();
            let Some(new) = tokens.next() else { break };
            new
        } else {
            path.to_string()
        };
        out.push(Numstat {
            added: added.parse().unwrap_or(0),
            removed: removed.parse().unwrap_or(0),
            path,
        });
    }
    out
}

/// Every path git neither tracks nor ignores.
///
/// # Errors
/// Returns an error if git cannot run in `dir`.
pub fn untracked_files(dir: &Path) -> Result<Vec<String>, GitError> {
    run(dir, &["ls-files", "--others", "--exclude-standard", "-z"]).map(|raw| split_nul(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::ffi::{OsStr, OsString};

    /// What `scrub_with_index` did to `GIT_INDEX_FILE` on a fresh command given `inherited`: `Some(true)` removed, `Some(false)` set, `None` left alone.
    fn index_file_action(dir: &Path, inherited: Option<&Path>) -> Option<bool> {
        // Never started: only its environment is read back.
        let mut command = Command::new("env-is-inspected-not-run");
        scrub_with_index(
            &mut command,
            dir,
            inherited.map(|p| OsString::from(p.as_os_str())),
        );
        command
            .get_envs()
            .find(|(k, _)| *k == OsStr::new(INDEX_FILE_VAR))
            .map(|(_, v)| v.is_none())
    }

    #[test]
    fn a_failed_authenticated_push_does_not_return_the_token() {
        let dir = TempDir::new("git-push-redaction");
        init_repo(&dir, false);
        let error = push_with_token(
            &dir,
            "/nonexistent/osf-remote",
            "HEAD:refs/heads/test",
            "sk-secret-token",
        )
        .expect_err("the remote cannot be reached");
        let text = error.to_string();
        assert!(!text.contains("sk-secret-token"), "{text}");
        assert!(!text.contains("AUTHORIZATION"), "{text}");
        assert!(!text.contains("http.extraheader"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn push_with_token_leaves_the_repository_pre_push_hook_in_force() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("git-push-hook");
        let remote = TempDir::new("git-push-hook-remote");
        init_repo(&dir, false);
        init_repo(&remote, true);
        std::fs::write(dir.join("a.txt"), "one\n").expect("write");
        run_ok(&dir, &["add", "-A"]);
        run_ok(&dir, &["commit", "-q", "-m", "base"]);
        run_ok(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                remote.to_str().expect("utf8 temp path"),
            ],
        );
        let marker = dir.join("pre-push-ran");
        let hooks = dir.join("test-hooks");
        let hook = hooks.join("pre-push");
        std::fs::create_dir_all(&hooks).expect("hooks dir creates");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
        )
        .expect("hook writes");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        run_ok(
            &dir,
            &[
                "config",
                "core.hooksPath",
                hooks.to_str().expect("utf8 hooks path"),
            ],
        );
        push_with_token(&dir, "origin", "HEAD:refs/heads/test", "token").expect("pushes");
        assert!(
            marker.is_file(),
            "push_with_token must leave the pre-push hook in force"
        );
    }

    #[test]
    fn the_three_common_remote_shapes_parse_the_same_way() {
        for url in [
            "https://github.com/acme/tools.git",
            "https://github.com/acme/tools",
            "ssh://git@github.com/acme/tools",
            "git@github.com:acme/tools.git",
        ] {
            let r = parse_remote(url).unwrap_or_else(|| panic!("{url}"));
            assert_eq!(r.host, "github.com", "{url}");
            assert_eq!(r.owner, "acme", "{url}");
            assert_eq!(r.name, "tools", "{url}");
        }
    }

    #[test]
    fn a_remote_on_another_host_keeps_its_host() {
        let r = parse_remote("git@gitlab.example.com:group/project.git").expect("parses");
        assert_eq!(r.host, "gitlab.example.com");
        assert_eq!(r.owner, "group");
    }

    #[test]
    fn a_url_with_too_few_segments_is_none() {
        assert!(parse_remote("https://github.com/tools").is_none());
        assert!(parse_remote("nonsense").is_none());
    }

    /// Initialises a repository in `dir`, bare or not.
    fn init_repo(dir: &Path, bare: bool) {
        if bare {
            crate::scratch_git::init_bare(dir);
        } else {
            crate::scratch_git::init(dir);
        }
    }

    /// Runs `git` in `dir`, asserting success.
    fn run_ok(dir: &Path, args: &[&str]) {
        crate::scratch_git::ok(dir, args);
    }

    /// `git init -q -b main` and a commit, so a test can commit without depending on the ambient `init.defaultBranch`.
    fn init_repo_on_main(dir: &Path) {
        crate::scratch_git::init(dir);
        std::fs::write(dir.join("a.txt"), "a\n").expect("file writes");
        run_ok(dir, &["add", "a.txt"]);
        run_ok(dir, &["commit", "-q", "-m", "base"]);
    }

    /// With no upstream configured, a remote-tracking ref that actually
    /// exists (pinned here with `update-ref`, the same way a real fetch
    /// would create it) is preferred over the local branch's own name.
    #[test]
    fn upstream_ref_prefers_an_existing_remote_tracking_ref_over_the_local_branch() {
        let dir = TempDir::new("osf-git-test-upstream-tracking-exists");
        init_repo_on_main(&dir);
        run_ok(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert_eq!(upstream_ref(&dir, None).expect("resolves"), "origin/main");
    }

    /// Commits `name` with `content` on top of the current branch.
    fn commit_file(dir: &Path, name: &str, content: &str) {
        std::fs::write(dir.join(name), content).expect("file writes");
        run_ok(dir, &["add", name]);
        run_ok(dir, &["commit", "-q", "-m", name]);
    }

    /// With no upstream and no remote ref at all, a first push is compared
    /// with the empty tree: every file and every commit it sends is checked,
    /// never nothing, which is what comparing the branch to itself gave.
    #[test]
    fn a_first_push_with_no_remote_ref_checks_every_file_and_commit() {
        let dir = TempDir::new("osf-git-test-upstream-first-push");
        init_repo_on_main(&dir);
        commit_file(&dir, "b.txt", "b\n");
        let base = upstream_ref(&dir, Some("scratch")).expect("resolves");
        assert!(is_tree(&dir, &base), "{base} is not a tree");
        let mut files = changed_files(&dir, &base).expect("diff runs");
        files.sort();
        assert_eq!(files, vec!["a.txt".to_string(), "b.txt".to_string()]);
        assert_eq!(commits_since(&dir, &base).expect("log runs").len(), 2);
    }

    /// A normal base is still a plain `base..HEAD` range.
    #[test]
    fn commits_since_a_commit_base_lists_only_the_newer_commits() {
        let dir = TempDir::new("osf-git-test-commits-since-commit");
        init_repo_on_main(&dir);
        commit_file(&dir, "b.txt", "b\n");
        assert_eq!(commits_since(&dir, "HEAD~1").expect("log runs").len(), 1);
    }

    /// With no `origin` but another remote that has the default branch, that
    /// ref is the base, so the diff is against the remote and not the empty tree.
    #[test]
    fn upstream_ref_uses_the_default_branch_on_any_other_remote() {
        let dir = TempDir::new("osf-git-test-upstream-other-remote");
        init_repo_on_main(&dir);
        run_ok(&dir, &["update-ref", "refs/remotes/mirror/main", "HEAD"]);
        commit_file(&dir, "b.txt", "b\n");
        assert_eq!(upstream_ref(&dir, None).expect("resolves"), "mirror/main");
        assert_eq!(
            upstream_ref(&dir, Some("scratch")).expect("resolves"),
            "mirror/main"
        );
    }

    /// The remote the push goes to wins over a configured upstream on a
    /// different remote; with no ref on the pushed remote, the upstream is
    /// the fallback.
    #[test]
    fn upstream_ref_prefers_the_pushed_to_remote_over_the_configured_upstream() {
        let dir = TempDir::new("osf-git-test-upstream-pushed-remote");
        init_repo_on_main(&dir);
        run_ok(&dir, &["update-ref", "refs/remotes/scratch/main", "HEAD"]);
        commit_file(&dir, "b.txt", "b\n");
        run_ok(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        run_ok(&dir, &["config", "branch.main.remote", "origin"]);
        run_ok(&dir, &["config", "branch.main.merge", "refs/heads/main"]);
        assert_eq!(upstream_ref(&dir, None).expect("resolves"), "origin/main");
        assert_eq!(
            upstream_ref(&dir, Some("scratch")).expect("resolves"),
            "scratch/main"
        );
        assert_eq!(
            upstream_ref(&dir, Some("unfetched")).expect("resolves"),
            "origin/main"
        );
    }

    /// A remote name the caller gives, from the pre-push hook's own first
    /// argument, is used over the `origin` default when its tracking ref
    /// exists.
    #[test]
    fn upstream_ref_uses_the_given_remote_name_when_its_tracking_ref_exists() {
        let dir = TempDir::new("osf-git-test-upstream-named-remote");
        init_repo_on_main(&dir);
        run_ok(&dir, &["update-ref", "refs/remotes/scratch/main", "HEAD"]);
        assert_eq!(
            upstream_ref(&dir, Some("scratch")).expect("resolves"),
            "scratch/main"
        );
    }

    /// A plain non-repository directory answers `Ok(None)`.
    /// An unset key reads back as `None`, never an error.
    #[test]
    fn config_get_local_reports_an_unset_key_as_none() {
        let dir = TempDir::new("osf-git-test-config-unset");
        init_repo(&dir, false);
        assert_eq!(
            config_get_local(&dir, "core.hooksPath").expect("git runs"),
            None
        );
    }

    /// A value set with `config_set_local` reads back through `config_get_local`.
    #[test]
    fn config_set_local_is_read_back_by_config_get_local() {
        let dir = TempDir::new("osf-git-test-config-roundtrip");
        init_repo(&dir, false);
        config_set_local(&dir, "core.hooksPath", "/somewhere/githooks").expect("set");
        assert_eq!(
            config_get_local(&dir, "core.hooksPath").expect("git runs"),
            Some("/somewhere/githooks".to_string())
        );
    }

    #[test]
    fn a_plain_directory_has_no_repo_root() {
        let dir = TempDir::new("osf-git-test-no-repo");
        assert_eq!(repo_root_if_any(&dir).expect("git runs"), None);
    }

    /// A normal repository answers `Ok(Some(root))`.
    #[test]
    fn a_normal_repository_has_a_repo_root() {
        let dir = TempDir::new("osf-git-test-normal-repo");
        init_repo(&dir, false);
        let root = repo_root_if_any(&dir)
            .expect("git runs")
            .expect("a repository root");
        assert_eq!(
            std::fs::canonicalize(&root).expect("root canonicalises"),
            std::fs::canonicalize(&dir).expect("dir canonicalises")
        );
    }

    /// A bare repository is an error, not a plain "no repository" answer:
    /// its own "must be run in a work tree" wording differs from git's
    /// "not a git repository" wording, though both exit the same way.
    #[test]
    fn a_bare_repository_is_an_error_not_a_plain_absence() {
        let dir = TempDir::new("osf-git-test-bare-repo");
        init_repo(&dir, true);
        let err = repo_root_if_any(&dir).expect_err("a bare repository is an error");
        assert!(!err.to_string().contains("not a git repository"), "{err}");
    }

    /// Every locating variable is removed, regardless of what is inherited.
    #[test]
    fn scrub_removes_the_locating_variables_unconditionally() {
        let dir = TempDir::new("osf-git-test-scrub-locating");
        // Never started: only its environment is read back.
        let mut command = Command::new("env-is-inspected-not-run");
        scrub_with_index(&mut command, &dir, None);
        let removed: Vec<String> = command
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for var in LOCATING_VARS {
            assert!(removed.iter().any(|r| r == var), "{var} not removed");
        }
    }

    /// `GIT_INDEX_FILE` is left alone when its own path lies inside `dir`'s own git directory.
    #[test]
    fn git_index_file_survives_when_it_lies_inside_dirs_own_git_dir() {
        let dir = TempDir::new("osf-git-test-index-inside");
        init_repo(&dir, false);
        let index_path = dir.join(".git").join("fake-index");
        std::fs::write(&index_path, b"stand-in for an index").expect("fake index writes");
        assert_eq!(index_file_action(&dir, Some(&index_path)), None);
    }

    /// `GIT_INDEX_FILE` is removed when its own path lies outside `dir`'s
    /// own git directory: the two-repository shape the reviewer reproduced.
    #[test]
    fn git_index_file_is_removed_when_it_lies_outside_dirs_own_git_dir() {
        let other = TempDir::new("osf-git-test-index-outside-other");
        init_repo(&other, false);
        let other_index = other.join(".git").join("fake-index");
        std::fs::write(&other_index, b"stand-in for another repository's index")
            .expect("fake index writes");
        let dir = TempDir::new("osf-git-test-index-outside-target");
        init_repo(&dir, false);
        assert_eq!(index_file_action(&dir, Some(&other_index)), Some(true));
    }

    /// `GIT_INDEX_FILE` is removed when `dir` has no repository of its own:
    /// there is nothing to prove containment against.
    #[test]
    fn git_index_file_is_removed_when_dir_has_no_repository_of_its_own() {
        let source = TempDir::new("osf-git-test-index-no-dir-repo-source");
        init_repo(&source, false);
        let source_index = source.join(".git").join("fake-index");
        std::fs::write(&source_index, b"stand-in for an index").expect("fake index writes");
        let dir = TempDir::new("osf-git-test-index-no-dir-repo-target");
        assert_eq!(index_file_action(&dir, Some(&source_index)), Some(true));
    }

    /// No `GIT_INDEX_FILE` inherited at all: nothing to touch.
    #[test]
    fn no_git_index_file_is_left_untouched() {
        let dir = TempDir::new("osf-git-test-no-index-file");
        init_repo(&dir, false);
        assert_eq!(index_file_action(&dir, None), None);
    }

    /// Stages `path` in `dir`, with the real stderr in the panic message on failure.
    fn stage_or_panic(dir: &Path, path: &str) {
        run_ok(dir, &["add", path]);
    }

    /// The reviewer's two-repository reproduction: `GIT_INDEX_FILE` inherited
    /// from repo A's real index, and a git call made for repo B. The
    /// inherited value is given to the one call, never set on the process.
    #[test]
    fn a_foreign_git_index_file_no_longer_lets_a_call_for_another_folder_read_it() {
        let repo_a = TempDir::new("osf-git-test-two-repo-a");
        init_repo(&repo_a, false);
        std::fs::write(repo_a.join("a.txt"), b"a").expect("a.txt writes");
        stage_or_panic(&repo_a, "a.txt");

        let repo_b = TempDir::new("osf-git-test-two-repo-b");
        init_repo(&repo_b, false);
        std::fs::write(repo_b.join("b.txt"), b"b").expect("b.txt writes");
        stage_or_panic(&repo_b, "b.txt");

        let repo_a_index = std::fs::canonicalize(repo_a.join(".git").join("index"))
            .expect("repo a's index canonicalises");
        let files = staged_files_with_index(&repo_b, Some(repo_a_index.into_os_string()))
            .expect("staged_files reads repo b's own index");
        assert_eq!(files, vec!["b.txt".to_string()]);
    }

    #[test]
    fn status_tokens_parse_into_their_matching_case() {
        let parse = |status: &str, paths: &[&str]| {
            let mut tokens = paths.iter().map(|s| (*s).to_string());
            changed_path_from_status(status, &mut tokens)
        };
        assert_eq!(
            parse("A", &["new.rs"]),
            Some(ChangedPath::Added("new.rs".to_string()))
        );
        assert_eq!(
            parse("M", &["thing.rs"]),
            Some(ChangedPath::Modified("thing.rs".to_string()))
        );
        assert_eq!(
            parse("D", &["old.rs"]),
            Some(ChangedPath::Deleted("old.rs".to_string()))
        );
        assert_eq!(
            parse("R100", &["old.rs", "new.rs"]),
            Some(ChangedPath::Renamed {
                from: "old.rs".to_string(),
                to: "new.rs".to_string(),
            })
        );
        assert_eq!(
            parse("C100", &["src.rs", "copy.rs"]),
            Some(ChangedPath::Added("copy.rs".to_string()))
        );
    }

    #[test]
    fn numstat_reads_plain_binary_and_renamed_paths() {
        let raw = b"3\t1\tsrc/a.rs\0-\t-\tlogo.png\x005\t0\t\0old.rs\0new.rs\0";
        let entry = |added, removed, path: &str| Numstat {
            added,
            removed,
            path: path.to_string(),
        };
        assert_eq!(
            parse_numstat_z(raw),
            vec![
                entry(3, 1, "src/a.rs"),
                entry(0, 0, "logo.png"),
                entry(5, 0, "new.rs")
            ]
        );
    }

    #[test]
    fn a_type_change_status_parses_like_modified() {
        let mut tokens = std::iter::once("thing.rs".to_string());
        assert_eq!(
            changed_path_from_status("T", &mut tokens),
            Some(ChangedPath::Modified("thing.rs".to_string()))
        );
    }

    /// A throwaway git repository for a test that needs real git plumbing,
    /// not just the pure parsing functions above.
    fn test_repo(name: &str) -> TempDir {
        TempDir::new(&format!("osf-git-tests-{name}"))
    }

    fn git(dir: &Path, args: &[&str]) {
        crate::scratch_git::ok(dir, args);
    }

    #[test]
    fn merge_base_with_no_common_ancestor_names_both_refs() {
        let dir = test_repo("merge-base-no-common-ancestor");
        git(&dir, &["init", "-q", "-b", "a"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        git(&dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join("f.txt"), "a").expect("fixture file writes");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "a"]);
        git(&dir, &["checkout", "-q", "--orphan", "b"]);
        git(&dir, &["rm", "-rf", "-q", "."]);
        std::fs::write(dir.join("g.txt"), "b").expect("fixture file writes");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "b"]);

        let message = merge_base(&dir, "a", "b")
            .expect_err("a and b share no common ancestor")
            .to_string();
        assert!(
            message.contains("no common ancestor between a and b"),
            "{message}"
        );
        assert!(message.contains("fetch full history"), "{message}");
    }

    #[test]
    fn path_exists_at_tells_a_missing_path_from_an_unresolved_rev() {
        let dir = test_repo("path-exists-at");
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        git(&dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join("a.txt"), "a").expect("fixture file writes");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "base"]);

        assert!(path_exists_at(&dir, "HEAD", "a.txt").expect("HEAD resolves"));
        assert!(!path_exists_at(&dir, "HEAD", "missing.txt").expect("HEAD resolves"));
        assert!(path_exists_at(&dir, "not-a-rev", "a.txt").is_err());
    }

    #[test]
    fn diff_name_status_between_reads_a_non_ascii_renamed_path() {
        let dir = test_repo("non-ascii-rename");
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        git(&dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join("old.rs"), "fn x() {}\n").expect("fixture file writes");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "base"]);
        let base = run_text(&dir, &["rev-parse", "HEAD"])
            .expect("rev-parse runs")
            .trim()
            .to_string();

        git(&dir, &["mv", "old.rs", "café.rs"]);
        git(&dir, &["commit", "-q", "-m", "rename"]);

        let changes =
            diff_name_status_between(&dir, &base, "HEAD").expect("diff reports the rename");
        assert_eq!(
            changes,
            vec![ChangedPath::Renamed {
                from: "old.rs".to_string(),
                to: "café.rs".to_string(),
            }]
        );
    }

    #[test]
    fn display_path_prefers_head_and_falls_back_to_base() {
        assert_eq!(
            ChangedPath::Added("a.rs".to_string()).display_path(),
            "a.rs"
        );
        assert_eq!(
            ChangedPath::Deleted("a.rs".to_string()).display_path(),
            "a.rs"
        );
        assert_eq!(
            ChangedPath::Renamed {
                from: "old.rs".to_string(),
                to: "new.rs".to_string()
            }
            .display_path(),
            "new.rs"
        );
    }

    #[test]
    fn a_git_error_redacts_an_extraheader_argument() {
        let dir = std::env::temp_dir(); // osf: temp-dir allowed, read by git only
        let err = run(
            &dir,
            &[
                "-c",
                "http.extraheader=AUTHORIZATION: basic secret-token",
                "status",
                "--definitely-not-a-git-option",
            ],
        )
        .expect_err("the invalid option fails");
        assert!(!format!("{err:?}").contains("secret-token"));
        assert!(format!("{err:?}").contains("http.extraheader=<redacted>"));
    }
}
