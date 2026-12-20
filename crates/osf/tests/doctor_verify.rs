mod common;

use common::{scratch_git, unique_dir};
use osf::pr_doctor::run::{DoctorCheck, OsfVerify};
use std::path::Path;

#[cfg(unix)]
#[test]
fn the_real_osf_verify_removes_the_builder_token() {
    use std::os::unix::fs::PermissionsExt;
    let repo = common::TempRepo::new("doctor-verify");
    repo.write("osf.toml", "base");
    repo.commit("base");
    repo.write("head.txt", "head");
    repo.commit("head");
    let base = unique_dir("doctor-verify-base");
    let cloned = scratch_git::run(
        &repo.dir,
        &[
            "clone",
            "-q",
            repo.dir.to_string_lossy().as_ref(),
            base.to_string_lossy().as_ref(),
        ],
    );
    assert!(
        cloned.status.success(),
        "{}",
        String::from_utf8_lossy(&cloned.stderr)
    );
    let checked = scratch_git::run(&base, &["checkout", "-q", "HEAD~1"]);
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let script = repo.dir.join("verify.sh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
[ -z "${OSF_BUILDER_TOKEN:-}" ] || exit 11
[ -z "${GH_TOKEN:-}" ] || exit 12
[ -z "${GITHUB_TOKEN:-}" ] || exit 13
[ "$(cat osf.toml)" = "base" ] || exit 14
exit 0
"#,
    )
    .expect("script writes");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let result = OsfVerify {
        config_root: base.clone(),
        exe: Some(script),
    }
    .run(&repo.dir, "main");
    assert!(result.is_ok(), "{result:?}");
    let _ = std::fs::remove_dir_all(&base);
}
