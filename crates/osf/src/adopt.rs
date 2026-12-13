//! `osf adopt`: write and check the files an adopter's repository needs,
//! pinned to one factory version.
//!
//! The command owns a small set of files, called components. Each component
//! writes one or more files whose generated text sits inside an osf marker.
//! Text outside the marker belongs to the adopter and survives every run.
//! `.osf/adoption.toml` records the factory ref and each applied component's
//! version. `check` compares the recorded state with the files on disk and
//! exits non-zero on drift.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

/// The repository that holds the factory.
pub const FACTORY_REPOSITORY: &str = "open-software-factory/software-factory";

/// The manifest path, relative to the repository root.
pub const MANIFEST_PATH: &str = ".osf/adoption.toml";

/// The factory ref this binary was built from. A release build names its
/// release commit, so `osf adopt` without `--factory` updates to it.
pub const DEFAULT_FACTORY_REF: &str = env!("OSF_BUILD_REF");

/// The version of the manifest schema this binary writes.
pub const MANIFEST_VERSION: u32 = 1;

/// The component that reports language-specific task generation as a gap.
pub const LANGUAGE_TASKS_COMPONENT: &str = "language-tasks";

const REVIEW_CALLER_COMPONENT: &str = "review-caller";

/// What `osf adopt` and `osf adopt check` should do.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The factory ref to pin. `apply` defaults to [`DEFAULT_FACTORY_REF`];
    /// `check` defaults to the ref recorded in the manifest, else
    /// [`DEFAULT_FACTORY_REF`].
    pub factory_ref: Option<String>,
    /// Component ids to act on. An empty list means every known component.
    pub components: Vec<String>,
    /// Report the plan and write nothing.
    pub dry_run: bool,
    /// Replace a file that has no osf marker.
    pub force: bool,
}

/// How a managed file is fenced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkerStyle {
    /// `<!-- osf:NAME:start ... -->` ... `<!-- osf:NAME:end -->`
    Html,
    /// `# osf:NAME:start ...` ... `# osf:NAME:end`
    Hash,
}

struct ManagedFile {
    path: &'static str,
    template: &'static str,
    marker_name: &'static str,
    style: MarkerStyle,
    executable: bool,
}

/// One adoption component: a set of managed files written together.
pub struct Component {
    /// The component id used in the manifest and by `--component`.
    pub id: &'static str,
    /// The template version this binary writes.
    pub version: u32,
    files: &'static [ManagedFile],
}

const HOOKS_FILES: &[ManagedFile] = &[
    ManagedFile {
        path: "docs/osf-adoption.md",
        template: include_str!("../assets/adoption/docs-osf-adoption.md"),
        marker_name: "hooks",
        style: MarkerStyle::Html,
        executable: false,
    },
    ManagedFile {
        path: "scripts/install-osf-hooks.sh",
        template: include_str!("../assets/adoption/install-osf-hooks.sh"),
        marker_name: "hooks",
        style: MarkerStyle::Hash,
        executable: true,
    },
];

const REVIEW_CALLER_FILES: &[ManagedFile] = &[ManagedFile {
    path: ".github/workflows/osf-review.yml",
    template: include_str!("../assets/adoption/osf-review.yml"),
    marker_name: REVIEW_CALLER_COMPONENT,
    style: MarkerStyle::Hash,
    executable: false,
}];

/// Every component this binary can adopt.
pub const COMPONENTS: &[Component] = &[
    Component {
        id: "hooks",
        version: 1,
        files: HOOKS_FILES,
    },
    Component {
        id: REVIEW_CALLER_COMPONENT,
        version: 1,
        files: REVIEW_CALLER_FILES,
    },
];

/// One ecosystem language marker set.
pub struct Language {
    /// The id used in gap output.
    pub id: &'static str,
    /// The reader-facing label.
    pub label: &'static str,
    /// File names or `*.suffix` patterns that detect the language at the
    /// repository root or up to two folders below it.
    pub markers: &'static [&'static str],
}

/// The one list of languages adoption detects. A language not in this list
/// is never guessed.
pub const LANGUAGES: &[Language] = &[
    Language {
        id: "dart",
        label: "Dart and Flutter",
        markers: &["pubspec.yaml"],
    },
    Language {
        id: "dotnet",
        label: ".NET",
        markers: &["*.sln", "*.csproj", "*.fsproj", "*.vbproj"],
    },
    Language {
        id: "go",
        label: "Go",
        markers: &["go.mod"],
    },
    Language {
        id: "jvm",
        label: "JVM with Gradle or Maven",
        markers: &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "pom.xml",
        ],
    },
    Language {
        id: "node",
        label: "Node.js and TypeScript",
        markers: &["package.json"],
    },
    Language {
        id: "python",
        label: "Python",
        markers: &["pyproject.toml", "setup.py", "requirements.txt", "Pipfile"],
    },
    Language {
        id: "rust",
        label: "Rust",
        markers: &["Cargo.toml"],
    },
];

/// A language adoption detected, and the file that named it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedLanguage {
    /// The language id.
    pub id: &'static str,
    /// The reader-facing label.
    pub label: &'static str,
    /// The repository-relative file that detected it.
    pub evidence: String,
}

/// A component this slice cannot generate. A gap is reported, never guessed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// The component the gap belongs to.
    pub component: String,
    /// What is missing and why.
    pub detail: String,
}

/// What a component or file's state is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The file or component matches the template at the recorded ref.
    Current,
    /// `apply` created the file.
    Created,
    /// `apply` replaced or updated the file.
    Updated,
    /// The file is not there.
    Missing,
    /// The managed block differs from the template.
    Drift,
    /// The file exists but carries no osf marker.
    Unmanaged,
    /// The component is not recorded in the manifest.
    NotAdopted,
    /// The manifest names a component this osf does not know.
    Unsupported,
}

impl State {
    /// The reader-facing label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Missing => "missing",
            Self::Drift => "drift",
            Self::Unmanaged => "present-unmanaged",
            Self::NotAdopted => "not-adopted",
            Self::Unsupported => "unsupported",
        }
    }

    const fn is_failure(self) -> bool {
        matches!(
            self,
            Self::Missing | Self::Drift | Self::Unmanaged | Self::Unsupported
        )
    }
}

/// One file's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReport {
    /// The repository-relative path.
    pub path: String,
    /// What the file's state is.
    pub state: State,
    /// A short reason the reader needs when the state is not current.
    pub detail: Option<String>,
}

/// One component's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentReport {
    /// The component id.
    pub id: String,
    /// The template version this binary writes.
    pub version: u32,
    /// The component's aggregate state.
    pub state: State,
    /// A component-level reason, such as a manifest version mismatch.
    pub detail: Option<String>,
    /// One result per managed file.
    pub files: Vec<FileReport>,
}

/// What the manifest says, and whether it matches the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestState {
    /// The manifest matches this run.
    Current,
    /// There is no manifest.
    Missing,
    /// The manifest could not be parsed.
    Invalid(String),
    /// The manifest records another ref, factory or component version.
    Drift(String),
    /// The manifest schema version is newer or older than this binary.
    Unsupported(String),
}

impl ManifestState {
    fn failed(&self) -> bool {
        !matches!(self, Self::Current)
    }
}

/// The result of `osf adopt check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// The factory ref the check used.
    pub factory_ref: String,
    /// What the manifest says.
    pub manifest: ManifestState,
    /// One result per component.
    pub components: Vec<ComponentReport>,
    /// Components this slice cannot generate.
    pub gaps: Vec<Gap>,
    /// Warnings that do not decide the result.
    pub warnings: Vec<String>,
    /// Whether a reader should treat the check as failed.
    pub failed: bool,
}

/// What happened to the manifest during an apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestChange {
    /// The manifest already matched.
    Unchanged,
    /// A dry run would write the manifest.
    WouldWrite,
    /// The run wrote the manifest.
    Wrote,
}

impl ManifestChange {
    /// Whether the manifest changed, or would change in a dry run.
    #[must_use]
    pub const fn changed(self) -> bool {
        !matches!(self, Self::Unchanged)
    }

    /// Whether the run wrote the manifest.
    #[must_use]
    pub const fn wrote(self) -> bool {
        matches!(self, Self::Wrote)
    }
}

/// The result of `osf adopt`.
#[allow(clippy::struct_excessive_bools)] // a report, not a state machine
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    /// The factory ref the run pinned.
    pub factory_ref: String,
    /// One result per selected component.
    pub components: Vec<ComponentReport>,
    /// Components this slice cannot generate.
    pub gaps: Vec<Gap>,
    /// What happened to the manifest.
    pub manifest_change: ManifestChange,
    /// Whether any file or the manifest changed, or would change.
    pub changed: bool,
    /// Whether an unmanaged file stopped the run before any write.
    pub refused: bool,
    /// Warnings that do not decide the result.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    adoption: Adoption,
    #[serde(default)]
    components: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Adoption {
    factory: String,
    #[serde(rename = "ref")]
    factory_ref: String,
    version: u32,
}

impl Manifest {
    fn new(reference: &str) -> Self {
        Self {
            adoption: Adoption {
                factory: FACTORY_REPOSITORY.to_string(),
                factory_ref: reference.to_string(),
                version: MANIFEST_VERSION,
            },
            components: BTreeMap::new(),
        }
    }
}

enum ManifestRead {
    Missing,
    Invalid(String),
    Parsed(Manifest),
}

struct RenderedFile {
    file: &'static ManagedFile,
    full: String,
    block: String,
}

struct PlannedFile {
    rendered: RenderedFile,
    current: Option<String>,
    state: State,
    detail: Option<String>,
}

struct PlannedComponent {
    component: &'static Component,
    files: Vec<PlannedFile>,
}

/// Detect the language markers present at the repository root or up to two
/// folders below it.
///
/// The scan skips `.git`, build output, dependency folders and worktrees. It
/// never infers a language from a file extension alone: each match is one of
/// the markers in [`LANGUAGES`].
#[must_use]
pub fn detect_languages(root: &Path) -> Vec<DetectedLanguage> {
    let mut found: BTreeMap<&'static str, DetectedLanguage> = BTreeMap::new();
    walk_languages(root, root, 0, &mut found);
    found.into_values().collect()
}

fn walk_languages(
    root: &Path,
    dir: &Path,
    depth: usize,
    found: &mut BTreeMap<&'static str, DetectedLanguage>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if file_type.is_dir() {
            if depth < 2 && !skip_dir(&name) {
                walk_languages(root, &path, depth + 1, found);
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        for language in LANGUAGES {
            if found.contains_key(language.id) {
                continue;
            }
            if language
                .markers
                .iter()
                .any(|marker| matches_marker(&name, marker))
            {
                let evidence = path
                    .strip_prefix(root)
                    .unwrap_or(path.as_path())
                    .to_string_lossy()
                    .replace('\\', "/");
                found.insert(
                    language.id,
                    DetectedLanguage {
                        id: language.id,
                        label: language.label,
                        evidence,
                    },
                );
            }
        }
    }
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".devcontainer"
            | ".osf"
            | ".worktrees"
            | "bin"
            | "node_modules"
            | "obj"
            | "target"
            | "temp"
            | "vendor"
    )
}

fn matches_marker(name: &str, marker: &str) -> bool {
    match marker.strip_prefix('*') {
        Some(suffix) => name.ends_with(suffix),
        None => name == marker,
    }
}

/// Run `osf adopt check`.
///
/// # Errors
/// Returns an error when a managed file cannot be read, an argument names an
/// unknown component, or the factory ref is not a valid git ref.
#[allow(clippy::too_many_lines)] // one pass over the components, in report order
pub fn check(root: &Path, options: &Options) -> Result<CheckReport, String> {
    let selected = selected_components(&options.components)?;
    let (manifest_state, recorded) = match read_manifest(root)? {
        ManifestRead::Missing => (ManifestState::Missing, None),
        ManifestRead::Invalid(detail) => (ManifestState::Invalid(detail), None),
        ManifestRead::Parsed(manifest) => {
            let state = manifest_problem(&manifest, options.factory_ref.as_deref());
            (state, Some(manifest))
        }
    };
    let reference = options
        .factory_ref
        .clone()
        .or_else(|| {
            recorded
                .as_ref()
                .map(|manifest| manifest.adoption.factory_ref.clone())
        })
        .unwrap_or_else(|| DEFAULT_FACTORY_REF.to_string());
    validate_ref(&reference)?;

    let mut gaps = vec![language_gap(root)];
    let mut components = Vec::new();
    for component in selected {
        if let Some(manifest) = &recorded {
            if let Some(record) = manifest.components.get(component.id) {
                let mut report =
                    if component.id == REVIEW_CALLER_COMPONENT && !is_full_sha(&reference) {
                        gaps.push(review_caller_gap(&reference));
                        ComponentReport {
                            id: component.id.to_string(),
                            version: component.version,
                            state: State::Drift,
                            detail: Some(
                                "the recorded factory ref is not a full commit SHA".to_string(),
                            ),
                            files: Vec::new(),
                        }
                    } else {
                        let rendered = render_component(component, &reference)?;
                        inspect_component(root, component, &rendered)?
                    };
                let recorded_version = record.get("version").and_then(toml::Value::as_integer);
                if recorded_version != Some(i64::from(component.version)) {
                    report.state = State::Drift;
                    report.detail = Some(format!(
                        "manifest records version {}; this osf writes version {}",
                        recorded_version
                            .map_or_else(|| "none".to_string(), |value| value.to_string()),
                        component.version
                    ));
                }
                components.push(report);
            } else {
                components.push(not_adopted(component, "not recorded in .osf/adoption.toml"));
            }
        } else {
            if component.id == REVIEW_CALLER_COMPONENT && !is_full_sha(&reference) {
                gaps.push(review_caller_gap(&reference));
                components.push(not_adopted(
                    component,
                    "not adopted; the factory ref is not a full commit SHA",
                ));
                continue;
            }
            let rendered = render_component(component, &reference)?;
            let mut report = inspect_component(root, component, &rendered)?;
            if report.state == State::Missing {
                report = not_adopted(component, "not adopted; there is no .osf/adoption.toml");
            } else {
                report.detail = Some(
                    "files are present but .osf/adoption.toml does not record the component"
                        .to_string(),
                );
            }
            components.push(report);
        }
    }
    if let Some(manifest) = &recorded {
        for id in manifest.components.keys() {
            if !COMPONENTS.iter().any(|component| component.id == id) {
                components.push(ComponentReport {
                    id: id.clone(),
                    version: 0,
                    state: State::Unsupported,
                    detail: Some(
                        "this osf does not know the component; its files were not checked and will not be deleted"
                            .to_string(),
                    ),
                    files: Vec::new(),
                });
            }
        }
    }

    let explicit = !options.components.is_empty();
    let failed = manifest_state.failed()
        || components
            .iter()
            .any(|component| component.state.is_failure())
        || (explicit
            && components
                .iter()
                .any(|component| component.state == State::NotAdopted));

    Ok(CheckReport {
        factory_ref: reference.clone(),
        manifest: manifest_state,
        components,
        gaps,
        warnings: build_warnings(&reference),
        failed,
    })
}

/// Run `osf adopt`.
///
/// The run inspects every selected component first. It writes nothing when a
/// selected file has no osf marker and `--force` is not set.
///
/// # Errors
/// Returns an error when a managed file or the manifest cannot be read or
/// written, an argument names an unknown component, the manifest is invalid,
/// or the factory ref is not a valid git ref.
#[allow(clippy::too_many_lines)] // one pass over the components, then the manifest
pub fn apply(root: &Path, options: &Options) -> Result<ApplyReport, String> {
    let selected = selected_components(&options.components)?;
    let existing = match read_manifest(root)? {
        ManifestRead::Missing => None,
        ManifestRead::Invalid(detail) => {
            return Err(format!(
                "{detail}; fix or remove {MANIFEST_PATH} before running osf adopt"
            ));
        }
        ManifestRead::Parsed(manifest) => Some(manifest),
    };
    if let Some(manifest) = &existing {
        if manifest.adoption.version != MANIFEST_VERSION {
            return Err(format!(
                "{MANIFEST_PATH} records version {}; this osf writes version {MANIFEST_VERSION}",
                manifest.adoption.version
            ));
        }
        if manifest.adoption.factory != FACTORY_REPOSITORY {
            return Err(format!(
                "{MANIFEST_PATH} names factory '{}', not '{FACTORY_REPOSITORY}'",
                manifest.adoption.factory
            ));
        }
    }

    let reference = options
        .factory_ref
        .clone()
        .unwrap_or_else(|| DEFAULT_FACTORY_REF.to_string());
    validate_ref(&reference)?;
    let mut gaps = vec![language_gap(root)];
    let mut planned = Vec::new();
    for component in selected {
        if component.id == REVIEW_CALLER_COMPONENT && !is_full_sha(&reference) {
            gaps.push(review_caller_gap(&reference));
            continue;
        }
        planned.push(plan_component(root, component, &reference)?);
    }

    let refused = !options.force
        && planned.iter().any(|component| {
            component
                .files
                .iter()
                .any(|file| file.state == State::Unmanaged)
        });
    if refused {
        return Ok(ApplyReport {
            factory_ref: reference.clone(),
            components: planned.iter().map(planned_report).collect(),
            gaps,
            manifest_change: ManifestChange::Unchanged,
            changed: false,
            refused: true,
            warnings: build_warnings(&reference),
        });
    }

    let mut changed = false;
    for component in &mut planned {
        for file in &mut component.files {
            let action = match file.state {
                State::Missing | State::Unmanaged => State::Created,
                State::Drift => State::Updated,
                _ => continue,
            };
            if !options.dry_run {
                match file.state {
                    State::Missing | State::Unmanaged => {
                        write_text(
                            &root.join(file.rendered.file.path),
                            &file.rendered.full,
                            file.rendered.file.executable,
                        )?;
                    }
                    State::Drift => {
                        let current = file.current.as_deref().ok_or_else(|| {
                            format!("cannot read {} to update it", file.rendered.file.path)
                        })?;
                        let next = replace_block(current, &file.rendered)?;
                        write_text(
                            &root.join(file.rendered.file.path),
                            &next,
                            file.rendered.file.executable,
                        )?;
                    }
                    _ => {}
                }
            }
            file.state = action;
            file.detail = if action == State::Created && file.current.is_some() {
                Some("replaced because --force was set".to_string())
            } else {
                None
            };
            changed = true;
        }
    }

    let mut manifest_change = ManifestChange::Unchanged;
    if !planned.is_empty() {
        let mut manifest = existing.unwrap_or_else(|| Manifest::new(&reference));
        manifest.adoption.factory = FACTORY_REPOSITORY.to_string();
        manifest.adoption.factory_ref.clone_from(&reference);
        manifest.adoption.version = MANIFEST_VERSION;
        for component in &planned {
            manifest.components.insert(
                component.component.id.to_string(),
                component_record(component.component),
            );
        }
        let rendered = serialize_manifest(&manifest)?;
        let path = root.join(MANIFEST_PATH);
        let current = std::fs::read_to_string(&path).ok();
        let manifest_changed = current.as_deref() != Some(rendered.as_str());
        if manifest_changed {
            if options.dry_run {
                manifest_change = ManifestChange::WouldWrite;
            } else {
                write_text(&path, &rendered, false)?;
                manifest_change = ManifestChange::Wrote;
                changed = true;
            }
        }
    }

    Ok(ApplyReport {
        factory_ref: reference.clone(),
        components: planned.iter().map(planned_report).collect(),
        gaps,
        manifest_change,
        changed: changed || (options.dry_run && manifest_change.changed()),
        refused: false,
        warnings: build_warnings(&reference),
    })
}

fn manifest_problem(manifest: &Manifest, requested: Option<&str>) -> ManifestState {
    if manifest.adoption.version != MANIFEST_VERSION {
        return ManifestState::Unsupported(format!(
            "manifest version {}; this osf writes version {MANIFEST_VERSION}",
            manifest.adoption.version
        ));
    }
    if manifest.adoption.factory != FACTORY_REPOSITORY {
        return ManifestState::Drift(format!(
            "manifest names factory '{}', not '{FACTORY_REPOSITORY}'",
            manifest.adoption.factory
        ));
    }
    if let Some(requested) = requested {
        if requested != manifest.adoption.factory_ref {
            return ManifestState::Drift(format!(
                "manifest records factory ref '{}'; the run pins '{requested}'",
                manifest.adoption.factory_ref
            ));
        }
    }
    ManifestState::Current
}

fn not_adopted(component: &Component, detail: &str) -> ComponentReport {
    ComponentReport {
        id: component.id.to_string(),
        version: component.version,
        state: State::NotAdopted,
        detail: Some(detail.to_string()),
        files: Vec::new(),
    }
}

fn build_warnings(reference: &str) -> Vec<String> {
    if reference == DEFAULT_FACTORY_REF {
        Vec::new()
    } else {
        vec![format!(
            "this osf was built from {DEFAULT_FACTORY_REF} and carries that build's templates; the run pins factory ref {reference}"
        )]
    }
}

fn language_gap(root: &Path) -> Gap {
    let detected = detect_languages(root);
    let detail = if detected.is_empty() {
        format!(
            "no supported language marker found (looked for {}); language-specific moon tasks were not generated",
            marker_list()
        )
    } else {
        let found = detected
            .iter()
            .map(|language| format!("{} ({})", language.label, language.evidence))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{found}; language-specific moon tasks were not generated in this slice")
    };
    Gap {
        component: LANGUAGE_TASKS_COMPONENT.to_string(),
        detail,
    }
}

fn marker_list() -> String {
    let mut markers: Vec<&str> = LANGUAGES
        .iter()
        .flat_map(|language| language.markers.iter().copied())
        .collect();
    markers.sort_unstable();
    markers.dedup();
    markers.join(", ")
}

fn review_caller_gap(reference: &str) -> Gap {
    Gap {
        component: REVIEW_CALLER_COMPONENT.to_string(),
        detail: format!(
            "the factory ref '{reference}' is not a full 40-character commit SHA; the review caller was not written"
        ),
    }
}

fn component_ids() -> String {
    COMPONENTS
        .iter()
        .map(|component| component.id)
        .collect::<Vec<_>>()
        .join(", ")
}

fn selected_components(requested: &[String]) -> Result<Vec<&'static Component>, String> {
    if requested.is_empty() {
        return Ok(COMPONENTS.iter().collect());
    }
    let mut selected: Vec<&'static Component> = Vec::new();
    for name in requested {
        let component = COMPONENTS
            .iter()
            .find(|component| component.id == name)
            .ok_or_else(|| {
                format!(
                    "unknown component '{name}'; known components: {}",
                    component_ids()
                )
            })?;
        if !selected.iter().any(|chosen| chosen.id == component.id) {
            selected.push(component);
        }
    }
    Ok(selected)
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // git ref names are case-sensitive
fn validate_ref(reference: &str) -> Result<(), String> {
    let forbidden = reference.is_empty()
        || reference == "@"
        || reference
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        || reference.contains("..")
        || reference.contains("@{")
        || reference.contains("//")
        || reference.starts_with('/')
        || reference.ends_with('/')
        || reference.starts_with('.')
        || reference.ends_with('.')
        || reference.ends_with(".lock");
    if forbidden {
        return Err(format!(
            "the factory ref '{reference}' is not a valid git ref"
        ));
    }
    Ok(())
}

fn is_full_sha(reference: &str) -> bool {
    reference.len() == 40 && reference.chars().all(|c| c.is_ascii_hexdigit())
}

fn read_manifest(root: &Path) -> Result<ManifestRead, String> {
    let path = root.join(MANIFEST_PATH);
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Manifest>(&text) {
            Ok(manifest) => Ok(ManifestRead::Parsed(manifest)),
            Err(error) => Ok(ManifestRead::Invalid(format!(
                "{MANIFEST_PATH} is not a valid adoption manifest: {error}"
            ))),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ManifestRead::Missing),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn component_record(component: &Component) -> toml::Value {
    let mut table = toml::Table::new();
    table.insert(
        "version".to_string(),
        toml::Value::Integer(i64::from(component.version)),
    );
    table.insert(
        "files".to_string(),
        toml::Value::Array(
            component
                .files
                .iter()
                .map(|file| toml::Value::String(file.path.to_string()))
                .collect(),
        ),
    );
    toml::Value::Table(table)
}

fn serialize_manifest(manifest: &Manifest) -> Result<String, String> {
    let body = toml::to_string_pretty(manifest)
        .map_err(|error| format!("cannot render {MANIFEST_PATH}: {error}"))?;
    Ok(format!(
        "# Generated by `osf adopt`. Do not edit by hand. Run `osf adopt` to update.\n{body}"
    ))
}

fn plan_component(
    root: &Path,
    component: &'static Component,
    reference: &str,
) -> Result<PlannedComponent, String> {
    let rendered = render_component(component, reference)?;
    let mut files = Vec::with_capacity(rendered.len());
    for rendered in rendered {
        let (state, detail, current) = inspect_file(root, &rendered)?;
        files.push(PlannedFile {
            rendered,
            current,
            state,
            detail,
        });
    }
    Ok(PlannedComponent { component, files })
}

fn planned_report(planned: &PlannedComponent) -> ComponentReport {
    let files = planned
        .files
        .iter()
        .map(|file| FileReport {
            path: file.rendered.file.path.to_string(),
            state: file.state,
            detail: file.detail.clone(),
        })
        .collect::<Vec<_>>();
    ComponentReport {
        id: planned.component.id.to_string(),
        version: planned.component.version,
        state: aggregate(&files),
        detail: None,
        files,
    }
}

fn inspect_component(
    root: &Path,
    component: &Component,
    rendered: &[RenderedFile],
) -> Result<ComponentReport, String> {
    let mut files = Vec::with_capacity(rendered.len());
    for rendered in rendered {
        let (state, detail, _) = inspect_file(root, rendered)?;
        files.push(FileReport {
            path: rendered.file.path.to_string(),
            state,
            detail,
        });
    }
    Ok(ComponentReport {
        id: component.id.to_string(),
        version: component.version,
        state: aggregate(&files),
        detail: None,
        files,
    })
}

fn aggregate(files: &[FileReport]) -> State {
    let mut state = State::Current;
    for file in files {
        if rank(file.state) > rank(state) {
            state = file.state;
        }
    }
    state
}

const fn rank(state: State) -> u8 {
    match state {
        State::Current => 0,
        State::NotAdopted => 1,
        State::Created | State::Updated => 2,
        State::Missing => 3,
        State::Drift => 4,
        State::Unsupported => 5,
        State::Unmanaged => 6,
    }
}

fn render_component(component: &Component, reference: &str) -> Result<Vec<RenderedFile>, String> {
    component
        .files
        .iter()
        .map(|file| render_file(file, reference, component.version))
        .collect()
}

fn render_file(
    file: &'static ManagedFile,
    reference: &str,
    version: u32,
) -> Result<RenderedFile, String> {
    let full = file
        .template
        .replace("{{FACTORY_REPOSITORY}}", FACTORY_REPOSITORY)
        .replace("{{FACTORY_REF}}", reference)
        .replace("{{VERSION}}", &version.to_string());
    let range = block_range(&full, file.style, file.marker_name).map_err(|error| {
        format!(
            "the embedded template for {} has no usable osf:{} marker: {error:?}",
            file.path, file.marker_name
        )
    })?;
    let block = full
        .get(range)
        .ok_or_else(|| format!("the embedded template for {} is not valid text", file.path))?
        .to_string();
    Ok(RenderedFile { file, full, block })
}

fn inspect_file(
    root: &Path,
    rendered: &RenderedFile,
) -> Result<(State, Option<String>, Option<String>), String> {
    let path = root.join(rendered.file.path);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((State::Missing, None, None));
        }
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let range = match block_range(&text, rendered.file.style, rendered.file.marker_name) {
        Ok(range) => range,
        Err(BlockError::Missing) => {
            return Ok((
                State::Unmanaged,
                Some("present-unmanaged: no osf marker".to_string()),
                Some(text),
            ));
        }
        Err(BlockError::Malformed(detail)) => {
            return Ok((
                State::Unmanaged,
                Some(format!("present-unmanaged: {detail}")),
                Some(text),
            ));
        }
    };
    let Some(current) = text.get(range) else {
        return Ok((
            State::Unmanaged,
            Some("present-unmanaged: the marker range is not valid text".to_string()),
            Some(text),
        ));
    };
    if normalize(current) != normalize(&rendered.block) {
        return Ok((
            State::Drift,
            Some("the managed block differs from the osf template".to_string()),
            Some(text),
        ));
    }
    if rendered.file.executable && !is_executable(&path) {
        return Ok((
            State::Drift,
            Some("the file is not executable".to_string()),
            Some(text),
        ));
    }
    Ok((State::Current, None, Some(text)))
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[derive(Debug)]
enum BlockError {
    Missing,
    Malformed(String),
}

fn block_range(text: &str, style: MarkerStyle, name: &str) -> Result<Range<usize>, BlockError> {
    let start_marker = match style {
        MarkerStyle::Html => format!("<!-- osf:{name}:start"),
        MarkerStyle::Hash => format!("# osf:{name}:start"),
    };
    let end_marker = match style {
        MarkerStyle::Html => format!("<!-- osf:{name}:end -->"),
        MarkerStyle::Hash => format!("# osf:{name}:end"),
    };
    let mut starts = 0_usize;
    let mut ends = 0_usize;
    let mut start = None;
    let mut end = None;
    let mut offset = 0_usize;
    for line in text.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']).trim();
        if is_start(stripped, &start_marker, style) {
            starts += 1;
            if starts == 1 {
                start = Some(offset);
            }
        }
        if stripped == end_marker {
            ends += 1;
            if let Some(start_at) = start {
                if offset >= start_at {
                    end = Some(offset + line.len());
                }
            }
        }
        offset += line.len();
    }
    match (starts, ends) {
        (0, 0) => Err(BlockError::Missing),
        (0, _) => Err(BlockError::Malformed(
            "an end marker has no start marker".to_string(),
        )),
        (_, 0) => Err(BlockError::Malformed(
            "a start marker has no end marker".to_string(),
        )),
        (1, 1) => match (start, end) {
            (Some(start_at), Some(end_at)) if end_at > start_at => Ok(Range {
                start: start_at,
                end: end_at,
            }),
            _ => Err(BlockError::Malformed(
                "the marker pair is out of order".to_string(),
            )),
        },
        (more_starts, _) if more_starts > 1 => Err(BlockError::Malformed(
            "more than one start marker".to_string(),
        )),
        (_, more_ends) => Err(BlockError::Malformed(format!(
            "more than one end marker ({more_ends})"
        ))),
    }
}

fn is_start(line: &str, marker: &str, style: MarkerStyle) -> bool {
    let Some(rest) = line.strip_prefix(marker) else {
        return false;
    };
    match style {
        MarkerStyle::Html => rest.starts_with(' ') && line.ends_with("-->"),
        MarkerStyle::Hash => rest.is_empty() || rest.starts_with(' '),
    }
}

fn replace_block(text: &str, rendered: &RenderedFile) -> Result<String, String> {
    let range = block_range(text, rendered.file.style, rendered.file.marker_name)
        .map_err(|error| format!("cannot update {}: {error:?}", rendered.file.path))?;
    let before = text.get(..range.start).ok_or_else(|| {
        format!(
            "cannot update {}: the start offset is not text",
            rendered.file.path
        )
    })?;
    let after = text.get(range.end..).ok_or_else(|| {
        format!(
            "cannot update {}: the end offset is not text",
            rendered.file.path
        )
    })?;
    let mut next = String::with_capacity(text.len());
    next.push_str(before);
    next.push_str(&rendered.block);
    next.push_str(after);
    Ok(next)
}

fn write_text(path: &Path, text: &str, executable: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(path, text)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    if executable {
        make_executable(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = std::fs::metadata(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
        .map_err(|error| format!("cannot make {} executable: {error}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_has_its_marker_pair() {
        for component in COMPONENTS {
            let rendered = render_component(component, "0123456789abcdef0123456789abcdef01234567")
                .expect("the embedded template renders");
            assert_eq!(rendered.len(), component.files.len());
        }
    }

    #[test]
    fn a_ref_with_a_space_is_rejected() {
        assert!(validate_ref("not a ref").is_err());
        assert!(validate_ref("").is_err());
        assert!(validate_ref("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(validate_ref("v0.2.0").is_ok());
    }

    #[test]
    fn a_lookalike_start_marker_is_not_a_marker() {
        assert!(block_range(
            "# osf:hooks:starter\n# osf:hooks:end\n",
            MarkerStyle::Hash,
            "hooks"
        )
        .is_err());
        assert!(block_range(
            "<!-- osf:hooks:starting -->\n<!-- osf:hooks:end -->\n",
            MarkerStyle::Html,
            "hooks"
        )
        .is_err());
    }

    #[test]
    fn an_unpaired_marker_is_malformed() {
        assert!(matches!(
            block_range("# osf:hooks:start\n", MarkerStyle::Hash, "hooks"),
            Err(BlockError::Malformed(_))
        ));
        assert!(matches!(
            block_range("# osf:hooks:end\n", MarkerStyle::Hash, "hooks"),
            Err(BlockError::Malformed(_))
        ));
    }

    #[test]
    fn every_language_list_entry_has_a_marker() {
        for language in LANGUAGES {
            assert!(
                !language.markers.is_empty(),
                "{} has no marker",
                language.id
            );
        }
    }
}
