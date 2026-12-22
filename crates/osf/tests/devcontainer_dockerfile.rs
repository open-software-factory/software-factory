//! Checks on the development container's Dockerfile.
//!
//! The moon install, like the git-town install beside it, must branch on the
//! build's processor architecture rather than naming one architecture's
//! download outright, and it must be installed once.
//!
//! The image this file describes is also the review check's image, and each
//! review run pulls it four times. So the image must not ship a build tree:
//! the osf release build and the pnpm workspace build each make their output
//! and delete the tree in one RUN. A later RUN would hide the tree in the
//! running container but leave every byte of it in a shipped layer, which is
//! a cost every review run pays again.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    root.canonicalize()
        .unwrap_or_else(|e| panic!("cannot canonicalise {}: {e}", root.display()))
}

fn dockerfile_text() -> String {
    let path = repo_root().join(".devcontainer").join("Dockerfile");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The Dockerfile split into RUN instructions, each with its continued lines
/// joined, in file order.
fn run_instructions(text: &str) -> Vec<String> {
    let mut runs: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if let Some(block) = current.as_mut() {
            block.push('\n');
            block.push_str(line);
        } else if line == "RUN" || line.starts_with("RUN ") {
            current = Some(line.to_string());
        } else {
            continue;
        }
        if !line.trim_end().ends_with('\\') {
            runs.push(current.take().expect("a started RUN instruction"));
        }
    }
    runs
}

/// The one RUN instruction whose text holds a needle.
fn run_holding<'a>(runs: &'a [String], needle: &str) -> &'a str {
    let mut found = runs.iter().filter(|run| run.contains(needle));
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no RUN holds {needle}"));
    assert!(found.next().is_none(), "exactly one RUN must hold {needle}");
    first.as_str()
}

/// The moon install, like the git-town install beside it, must branch on
/// `TARGETARCH` rather than naming one architecture's download outright.
#[test]
fn the_moon_install_branches_on_targetarch_for_both_known_architectures() {
    let text = dockerfile_text();
    let moon_block_start = text
        .find("# moon, the task runner")
        .expect("the moon install comment block is present");
    let moon_block_end = text[moon_block_start..]
        .find("# GitHub CLI")
        .expect("the GitHub CLI install follows the moon install");
    let moon_block = &text[moon_block_start..moon_block_start + moon_block_end];
    assert!(
        moon_block.contains("${TARGETARCH}"),
        "the moon install must branch on TARGETARCH: {moon_block}"
    );
    assert!(
        moon_block.contains("amd64") && moon_block.contains("arm64"),
        "the moon install must cover both amd64 and arm64: {moon_block}"
    );
    assert!(
        !moon_block.contains("moon_cli-x86_64-unknown-linux-gnu.tar.xz\""),
        "the moon download URL must not hardcode the x86_64 artifact name: {moon_block}"
    );
}

/// One moon install only, so no second copy can shadow the first on `PATH`.
#[test]
fn moon_is_installed_once() {
    let text = dockerfile_text();
    assert_eq!(text.matches("moonrepo/moon/releases/download").count(), 1);
    assert_eq!(text.matches("ARG MOON_VERSION=").count(), 1);
}

/// The osf build, the install of its binary, and the deletion of its tree
/// must be one RUN. Any separate cleanup RUN leaves the whole tree in a
/// shipped layer.
#[test]
fn the_osf_build_tree_is_deleted_in_the_run_that_makes_it() {
    let text = dockerfile_text();
    let runs = run_instructions(&text);
    let build = run_holding(&runs, "cargo build --release --bin osf");
    for expected in [
        "target/release/osf",
        "/opt/factory/bin/osf",
        "rm -rf /usr/src/osf-build",
    ] {
        assert!(
            build.contains(expected),
            "the osf build RUN must build, install and delete the tree in one step; {expected} is missing:\n{build}"
        );
    }
    assert!(
        !runs
            .iter()
            .any(|run| run.starts_with("RUN rm -rf /usr/src/osf-build")),
        "a separate cleanup RUN leaves the osf build tree in a shipped layer"
    );
}

/// The pnpm install, the plugin build, the copy of the built output, and the
/// deletion of the workspace tree must be one RUN, and no later step may read
/// the deleted tree.
#[test]
fn the_plugin_build_tree_is_deleted_in_the_run_that_makes_it() {
    let text = dockerfile_text();
    let runs = run_instructions(&text);
    let build = run_holding(&runs, "pnpm install --frozen-lockfile");
    for expected in ["/opt/factory/plugins", "rm -rf /usr/src/factory-build"] {
        assert!(
            build.contains(expected),
            "the plugin build RUN must build, keep the output and delete the tree in one step; {expected} is missing:\n{build}"
        );
    }
    assert!(
        !text.contains("/usr/src/factory-build/integrations/"),
        "a later step reads the plugin build tree, so the RUN that deletes it cannot have run yet"
    );
    assert!(
        !runs
            .iter()
            .any(|run| run.starts_with("RUN rm -rf /usr/src/factory-build")),
        "a separate cleanup RUN leaves the pnpm workspace tree in a shipped layer"
    );
}

/// Every plugin whose output the image keeps is built, and the later steps
/// read the kept output under /opt/factory/plugins, never the build tree.
#[test]
fn the_shipped_image_keeps_the_plugin_output_under_opt() {
    let text = dockerfile_text();
    let runs = run_instructions(&text);
    let build = run_holding(&runs, "pnpm install --frozen-lockfile");
    assert!(
        build.contains("for name in dsh omp opencode"),
        "the plugin build RUN must keep every plugin's dist output:\n{build}"
    );
    assert!(
        build.contains("integrations/${name}/dist"),
        "the plugin build RUN copies the dist output to /opt/factory/plugins:\n{build}"
    );
    assert!(
        text.contains("/opt/factory/plugins/dsh/package.json"),
        "the dsh profile step reads the kept plugin output"
    );
    assert!(
        text.contains("/opt/factory/plugins/${src}/dist"),
        "the omp and opencode hook step reads the kept plugin output"
    );
}
