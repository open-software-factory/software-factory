//! Records the factory commit this binary was built from. `osf adopt` uses
//! it as the default factory ref, and the review caller it writes needs a
//! full commit SHA.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .and_then(|output| {
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            (text.len() == 40 && text.chars().all(|c| c.is_ascii_hexdigit())).then_some(text)
        });

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    println!(
        "cargo:rustc-env=OSF_BUILD_REF={}",
        commit.as_deref().unwrap_or(&version)
    );

    // Re-run when the checked-out commit changes. In a worktree this points
    // at the worktree's own HEAD file; in a clone it points at .git/HEAD.
    if let Ok(output) = Command::new("git")
        .args(["rev-parse", "--git-path", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
}
