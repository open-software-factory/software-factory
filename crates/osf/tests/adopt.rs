use common::{isolated_home, run_osf, TempDir, TempRepo};
use osf::adopt::{
    apply, check, detect_languages, ApplyReport, CheckReport, ComponentReport, ManifestChange,
    Options, State, LANGUAGES,
};

mod common;

const REF: &str = "0123456789abcdef0123456789abcdef01234567";
const REF2: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn options() -> Options {
    Options {
        factory_ref: Some(REF.to_string()),
        ..Options::default()
    }
}

fn read(repo: &TempRepo, path: &str) -> String {
    std::fs::read_to_string(repo.dir.join(path)).expect("the fixture file reads")
}

fn apply_component<'a>(report: &'a ApplyReport, id: &str) -> &'a ComponentReport {
    report
        .components
        .iter()
        .find(|component| component.id == id)
        .expect("the component is in the report")
}

fn check_component<'a>(report: &'a CheckReport, id: &str) -> &'a ComponentReport {
    report
        .components
        .iter()
        .find(|component| component.id == id)
        .expect("the component is in the report")
}

fn repo_with_rust(name: &str) -> TempRepo {
    let repo = TempRepo::new(name);
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"adoption-fixture\"\nversion = \"0.1.0\"\n",
    );
    repo
}

#[test]
fn first_adopt_writes_every_component_and_the_manifest() {
    let repo = repo_with_rust("adopt-first");
    let report = apply(&repo.dir, &options()).expect("the first adopt applies");

    assert!(report.changed, "the first adopt changes the repository");
    assert_eq!(
        report.manifest_change,
        ManifestChange::Wrote,
        "the first adopt writes the manifest"
    );
    assert!(!report.refused);
    assert_eq!(report.factory_ref, REF);

    let docs = read(&repo, "docs/osf-adoption.md");
    assert!(docs.contains("<!-- osf:hooks:start"));
    assert!(docs.contains(REF), "the managed block pins the ref");
    let script = read(&repo, "scripts/install-osf-hooks.sh");
    assert!(script.contains("# osf:hooks:start"));
    assert!(script.contains(REF));
    assert!(script.contains("osf hooks install --check"));
    assert!(script.contains("osf hooks install failed"));
    assert!(script.contains("osf hooks install --check failed"));
    let workflow = read(&repo, ".github/workflows/osf-review.yml");
    assert!(workflow.contains(&format!("review-check.yml@{REF}")));
    assert!(workflow.contains("OSF_REVIEW_VERIFIER_APP_ID"));
    assert!(workflow.contains("if: ${{ vars.OSF_REVIEW_VERIFIER_APP_ID != '' }}"));
    let doctor = read(&repo, ".github/workflows/osf-pr-doctor.yml");
    assert!(doctor.contains(&format!("pr-doctor.yml@{REF}")));
    assert!(doctor.contains("OSF_BUILDER_APP_PRIVATE_KEY"));
    assert!(doctor.contains("OSF_BUILDER_PROVIDER_CREDENTIAL"));
    assert!(doctor.contains("OSF_BUILDER_APP_ID"));
    assert!(doctor.contains(&format!("# osf:pr-doctor-caller:start version=1 ref={REF}")));
    let manifest = read(&repo, ".osf/adoption.toml");
    assert!(manifest.contains("[components.hooks]"));
    assert!(manifest.contains("[components.review-caller]"));
    assert!(manifest.contains("[components.pr-doctor-caller]"));
    assert!(manifest.contains(&format!("ref = \"{REF}\"")));
    assert!(!manifest.contains("language-tasks"));

    assert_eq!(apply_component(&report, "hooks").state, State::Created);
    assert_eq!(
        apply_component(&report, "review-caller").state,
        State::Created
    );
    assert_eq!(
        apply_component(&report, "pr-doctor-caller").state,
        State::Created
    );
    let gap = report
        .gaps
        .iter()
        .find(|gap| gap.component == "language-tasks")
        .expect("the language gap is reported");
    assert!(
        gap.detail.contains("Rust"),
        "the gap names the detected language"
    );
    assert!(
        !repo.dir.join(".moon").exists(),
        "no moon task is generated"
    );
}

#[test]
fn a_second_adopt_is_a_no_op() {
    let repo = repo_with_rust("adopt-second");
    let first = apply(&repo.dir, &options()).expect("the first adopt applies");
    assert!(first.changed);
    let docs = read(&repo, "docs/osf-adoption.md");
    let script = read(&repo, "scripts/install-osf-hooks.sh");
    let workflow = read(&repo, ".github/workflows/osf-review.yml");
    let manifest = read(&repo, ".osf/adoption.toml");

    let second = apply(&repo.dir, &options()).expect("the second adopt runs");
    assert!(!second.changed, "the second adopt writes nothing");
    assert_eq!(second.manifest_change, ManifestChange::Unchanged);
    assert_eq!(read(&repo, "docs/osf-adoption.md"), docs);
    assert_eq!(read(&repo, "scripts/install-osf-hooks.sh"), script);
    assert_eq!(read(&repo, ".github/workflows/osf-review.yml"), workflow);
    assert_eq!(read(&repo, ".osf/adoption.toml"), manifest);
    for component in &second.components {
        assert_eq!(component.state, State::Current);
    }
}

#[test]
fn check_reports_drift_and_exits_non_zero() {
    let repo = repo_with_rust("adopt-drift");
    apply(&repo.dir, &options()).expect("the first adopt applies");
    let path = repo.dir.join("scripts/install-osf-hooks.sh");
    let script = std::fs::read_to_string(&path).expect("the script reads");
    std::fs::write(
        &path,
        script.replace("osf hooks install", "osf hooks install --bogus"),
    )
    .expect("the drift writes");

    let report = check(&repo.dir, &Options::default()).expect("the check runs");
    assert!(report.failed, "drift fails the check");
    assert_eq!(check_component(&report, "hooks").state, State::Drift);

    let home = isolated_home("adopt-drift");
    let output = run_osf(&repo.dir, &home, &["adopt", "check"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_update_preserves_text_outside_the_marker_and_moves_every_ref() {
    let repo = repo_with_rust("adopt-modified");
    apply(&repo.dir, &options()).expect("the first adopt applies");
    let docs_path = repo.dir.join("docs/osf-adoption.md");
    let docs = std::fs::read_to_string(&docs_path).expect("the docs read");
    std::fs::write(&docs_path, format!("{docs}\nAdopter-owned note.\n")).expect("the note writes");

    let mut next = options();
    next.factory_ref = Some(REF2.to_string());
    let report = apply(&repo.dir, &next).expect("the update applies");
    assert!(report.changed);

    let docs = read(&repo, "docs/osf-adoption.md");
    assert!(docs.contains("Adopter-owned note."), "the note survives");
    assert!(
        docs.contains(REF2),
        "the managed block moves to the new ref"
    );
    assert!(
        !docs.contains(REF),
        "the old ref is gone from the managed block"
    );
    assert!(read(&repo, "scripts/install-osf-hooks.sh").contains(REF2));
    assert!(read(&repo, ".github/workflows/osf-review.yml")
        .contains(&format!("review-check.yml@{REF2}")));
    assert!(read(&repo, ".github/workflows/osf-pr-doctor.yml")
        .contains(&format!("pr-doctor.yml@{REF2}")));

    let report = check(&repo.dir, &Options::default()).expect("the check runs");
    assert!(!report.failed);
}

#[test]
fn an_unmanaged_file_is_refused_and_force_replaces_it() {
    let repo = repo_with_rust("adopt-unmanaged");
    repo.write("docs/osf-adoption.md", "Adopter-owned text.\n");

    let report = apply(&repo.dir, &options()).expect("the adopt refuses without an error");
    assert!(report.refused);
    assert!(!report.changed);
    assert_eq!(read(&repo, "docs/osf-adoption.md"), "Adopter-owned text.\n");
    assert!(!repo.dir.join(".osf/adoption.toml").exists());
    assert_eq!(apply_component(&report, "hooks").state, State::Unmanaged);

    let home = isolated_home("adopt-unmanaged");
    let output = run_osf(&repo.dir, &home, &["adopt"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("present-unmanaged"));
    assert_eq!(read(&repo, "docs/osf-adoption.md"), "Adopter-owned text.\n");

    let mut forced = options();
    forced.force = true;
    let report = apply(&repo.dir, &forced).expect("the forced adopt applies");
    assert!(!report.refused);
    assert!(read(&repo, "docs/osf-adoption.md").contains("<!-- osf:hooks:start"));
}

#[test]
fn a_hash_comment_block_is_updated_around_adopter_text() {
    let repo = repo_with_rust("adopt-hash-block");
    apply(&repo.dir, &options()).expect("the first adopt applies");
    let path = repo.dir.join("scripts/install-osf-hooks.sh");
    let script = std::fs::read_to_string(&path).expect("the script reads");
    std::fs::write(&path, format!("{script}\n# Adopter-owned note.\n")).expect("the note writes");

    let mut next = options();
    next.factory_ref = Some(REF2.to_string());
    apply(&repo.dir, &next).expect("the update applies");

    let script = read(&repo, "scripts/install-osf-hooks.sh");
    assert!(
        script.contains("# Adopter-owned note."),
        "the note survives: {script}"
    );
    assert!(
        script.contains(&format!("# osf:hooks:start version=2 ref={REF2}")),
        "the managed hash block moves to the new ref: {script}"
    );
    assert!(
        !script.contains(REF),
        "the old ref is gone from the managed hash block: {script}"
    );
}

#[test]
fn a_duplicated_hash_marker_pair_is_reported_as_unmanaged() {
    let repo = repo_with_rust("adopt-malformed-hash");
    apply(&repo.dir, &options()).expect("the first adopt applies");
    let path = repo.dir.join("scripts/install-osf-hooks.sh");
    let script = std::fs::read_to_string(&path).expect("the script reads");
    std::fs::write(&path, format!("{script}{script}")).expect("the duplicate writes");

    let report = check(&repo.dir, &Options::default()).expect("the check runs");
    assert!(report.failed, "a malformed marker pair fails the check");
    assert_eq!(check_component(&report, "hooks").state, State::Unmanaged);
}

#[test]
fn a_dry_run_writes_nothing() {
    let repo = repo_with_rust("adopt-dry-run");
    let mut dry = options();
    dry.dry_run = true;
    let report = apply(&repo.dir, &dry).expect("the dry run plans");
    assert!(report.changed, "the plan reports the changes");
    assert_eq!(report.manifest_change, ManifestChange::WouldWrite);
    assert!(!repo.dir.join("docs/osf-adoption.md").exists());
    assert!(!repo.dir.join("scripts/install-osf-hooks.sh").exists());
    assert!(!repo.dir.join(".github/workflows/osf-review.yml").exists());
    assert!(!repo.dir.join(".osf/adoption.toml").exists());

    apply(&repo.dir, &options()).expect("the real adopt applies");
    let docs = read(&repo, "docs/osf-adoption.md");
    let report = apply(&repo.dir, &dry).expect("the second dry run plans");
    assert!(!report.changed, "a current repository has no plan");
    assert_eq!(read(&repo, "docs/osf-adoption.md"), docs);
}

#[test]
fn a_component_filter_limits_both_apply_and_check() {
    let repo = repo_with_rust("adopt-filter");
    let mut only_hooks = options();
    only_hooks.components = vec!["hooks".to_string()];
    let report = apply(&repo.dir, &only_hooks).expect("the filtered adopt applies");
    assert_eq!(report.components.len(), 1);
    assert!(repo.dir.join("docs/osf-adoption.md").exists());
    assert!(!repo.dir.join(".github/workflows/osf-review.yml").exists());
    let manifest = read(&repo, ".osf/adoption.toml");
    assert!(manifest.contains("[components.hooks]"));
    assert!(!manifest.contains("[components.review-caller]"));

    let checked = check(&repo.dir, &only_hooks).expect("the filtered check runs");
    assert!(!checked.failed);

    let mut only_review = options();
    only_review.components = vec!["review-caller".to_string()];
    let missing = check(&repo.dir, &only_review).expect("the explicit check runs");
    assert!(
        missing.failed,
        "an explicitly selected missing component fails"
    );
    assert_eq!(
        check_component(&missing, "review-caller").state,
        State::NotAdopted
    );

    let mut unknown = options();
    unknown.components = vec!["not-a-component".to_string()];
    let error = apply(&repo.dir, &unknown).expect_err("an unknown component is an error");
    assert!(error.contains("unknown component"));
}

#[test]
fn an_undetected_language_is_a_reported_gap() {
    let repo = TempRepo::new("adopt-no-language");
    repo.write("README.md", "# An example\n");
    let report = apply(&repo.dir, &options()).expect("the adopt applies");
    assert!(!report.refused);
    let gap = report
        .gaps
        .iter()
        .find(|gap| gap.component == "language-tasks")
        .expect("the language gap is reported");
    assert!(
        gap.detail.contains("no supported language marker"),
        "the gap says nothing was detected: {}",
        gap.detail
    );
    assert!(!repo.dir.join(".moon").exists());
    assert!(!read(&repo, ".osf/adoption.toml").contains("language-tasks"));
}

#[test]
fn every_listed_language_is_detected_from_its_own_marker() {
    for language in LANGUAGES {
        let marker = language.markers.first().expect("the language has a marker");
        let file = match marker.strip_prefix('*') {
            Some(suffix) => format!("example{suffix}"),
            None => (*marker).to_string(),
        };
        let dir = TempDir::new(&format!("adopt-detect-{}", language.id));
        std::fs::write(dir.join(&file), "").expect("the marker writes");
        let detected = detect_languages(&dir);
        assert!(
            detected.iter().any(|found| found.id == language.id),
            "{} was not detected from {file}",
            language.id
        );
    }
}

#[test]
fn an_unknown_manifest_component_is_reported_and_preserved() {
    let repo = repo_with_rust("adopt-unknown");
    apply(&repo.dir, &options()).expect("the first adopt applies");
    let manifest_path = repo.dir.join(".osf/adoption.toml");
    let mut manifest = std::fs::read_to_string(&manifest_path).expect("the manifest reads");
    manifest.push_str("\n[components.future-component]\nfiles = []\nversion = 1\n");
    std::fs::write(&manifest_path, &manifest).expect("the unknown component writes");

    let report = check(&repo.dir, &Options::default()).expect("the check runs");
    assert!(report.failed);
    assert_eq!(
        check_component(&report, "future-component").state,
        State::Unsupported
    );

    apply(&repo.dir, &options()).expect("the adopt applies");
    assert!(read(&repo, ".osf/adoption.toml").contains("[components.future-component]"));
}

#[test]
fn the_pr_doctor_caller_is_created_updated_and_detects_drift() {
    let repo = repo_with_rust("adopt-pr-doctor-caller");
    let first = apply(&repo.dir, &options()).expect("the first adopt applies");
    assert_eq!(
        apply_component(&first, "pr-doctor-caller").state,
        State::Created
    );
    let path = repo.dir.join(".github/workflows/osf-pr-doctor.yml");
    let generated = std::fs::read_to_string(&path).expect("the caller reads");
    assert!(generated.contains("OSF_BUILDER_APP_PRIVATE_KEY"));
    assert!(generated.contains("OSF_BUILDER_PROVIDER_CREDENTIAL"));
    assert!(!generated.contains("OSF_REVIEW_"));

    let mut next = options();
    next.factory_ref = Some(REF2.to_string());
    let second = apply(&repo.dir, &next).expect("the update applies");
    assert_eq!(
        apply_component(&second, "pr-doctor-caller").state,
        State::Updated
    );
    let moved = read(&repo, ".github/workflows/osf-pr-doctor.yml");
    assert!(moved.contains(&format!("pr-doctor.yml@{REF2}")));
    assert!(!moved.contains(REF));

    std::fs::write(
        &path,
        moved.replace("name: osf pr doctor", "name: drifted pr doctor"),
    )
    .expect("the drift writes");
    let report = check(&repo.dir, &Options::default()).expect("the check runs");
    assert!(report.failed);
    assert_eq!(
        check_component(&report, "pr-doctor-caller").state,
        State::Drift
    );
}

#[test]
fn a_non_sha_ref_reports_the_pr_doctor_caller_as_a_gap() {
    let repo = TempRepo::new("adopt-pr-doctor-caller-short-ref");
    let mut short = options();
    short.factory_ref = Some("main".to_string());
    let report = apply(&repo.dir, &short).expect("the short ref applies other components");
    let gap = report
        .gaps
        .iter()
        .find(|gap| gap.component == "pr-doctor-caller")
        .expect("the pr-doctor caller gap is reported");
    assert!(
        gap.detail.contains("full 40-character commit SHA"),
        "{}",
        gap.detail
    );
    assert!(!repo
        .dir
        .join(".github/workflows/osf-pr-doctor.yml")
        .exists());

    let clean = TempRepo::new("adopt-doctor-caller-recorded");
    apply(&clean.dir, &options()).expect("the full SHA applies");
    let check_report = check(
        &clean.dir,
        &Options {
            factory_ref: Some("main".to_string()),
            ..Options::default()
        },
    )
    .expect("the check runs");
    assert!(check_report.failed);
    assert_eq!(
        check_component(&check_report, "pr-doctor-caller").state,
        State::Drift
    );
    assert!(check_report
        .gaps
        .iter()
        .any(|gap| gap.component == "pr-doctor-caller"));
}
