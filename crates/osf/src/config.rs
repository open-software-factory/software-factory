//! The `[writing]` configuration: limits and word lists for the writing
//! lint. Resolved in layers, a later one overriding an earlier one field
//! by field: compiled defaults, one file, named environment variables,
//! then the command-line flags the user actually passed.

use osf_lint_core::{ConfigError, Layer, Layered, LevelSetting};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The environment variable naming the config file, when `--config` is not given.
pub const ENV_VAR: &str = "OSF_CONFIG";
const HOME_FILE: &str = ".osf/config.toml";
/// The file name this crate looks for at a git repository's own top level,
/// between `OSF_CONFIG` and the home-directory file. Not configurable: a
/// repository's own config lives at a fixed, predictable name, the same
/// name this project's own `osf.toml` already uses.
const REPO_CONFIG_FILE: &str = "osf.toml";
/// A repository may keep its tracker settings in their own file instead of
/// a `[work_tracker]` table in `osf.toml`. The dedicated file is tried
/// first, and `osf.toml` is the fallback when the file or its table is
/// absent, so a repository can migrate at its own pace.
const WORK_TRACKER_CONFIG_FILE: &str = "work_tracker.toml";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub writing: WritingConfig,
    /// Path patterns that `lint writing`, and any check added later, all
    /// skip. Only build output by default, so the checks can pass on a
    /// project's own repository. Neither `tests/fixtures` nor a Rust test
    /// file is excluded: `is_fixture_path` and an `osf-expect` declaration
    /// cover a fixture's prose, and a test that needs a literal a scan
    /// rule would match builds that literal at run time instead of
    /// writing it into the file, so there is nothing left to hide there.
    pub exclude: Vec<String>,
    pub skill: SkillConfig,
    pub scan: ScanConfig,
}

/// Only the build output directory: untracked, so excluding it costs
/// nothing. Nothing else is excluded by default. A `tests/fixtures` path
/// is checked against its `osf-expect` declaration instead of skipped,
/// and a Rust test file holds no literal a scan rule would match, so
/// excluding it would only hide real content for no reason.
pub const DEFAULT_EXCLUDE: &[&str] = &["target/**"];

impl Default for Config {
    fn default() -> Self {
        Config {
            writing: WritingConfig::default(),
            exclude: strings(DEFAULT_EXCLUDE),
            skill: SkillConfig::default(),
            scan: ScanConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WritingConfig {
    /// A sentence with more words than this is an error.
    pub max_sentence_words: usize,
    /// A sentence with more words than this is a warning; none when unset.
    pub warn_sentence_words: Option<usize>,
    /// More numbers than this in one sentence is a warning.
    pub max_numerals: usize,
    /// A message with fewer words than this must not carry a heading.
    pub short_text_words: usize,
    /// Words and phrases that carry no meaning; each is flagged.
    pub filler: Vec<String>,
    /// Phrases that only work inside one conversation.
    pub chat_local_phrases: Vec<String>,
    /// Words that, followed by a number, only work inside one conversation.
    pub chat_local_labels: Vec<String>,
    /// Names that need no description on first use, on top of the built-in ones.
    pub known_names: Vec<String>,
    /// Names this repository has decided are worth explaining on first use.
    /// The field is read under `--gate`, but `undefined-name` is disabled by
    /// the compiled gate policy, so these names do not currently add gate errors.
    pub must_explain_names: Vec<String>,
    /// Per-rule level overrides, keyed by rule id.
    pub levels: BTreeMap<String, LevelSetting>,
}

pub const DEFAULT_FILLER: &[&str] = &[
    "delve",
    "it's worth noting",
    "it is worth noting",
    "in summary",
    "in conclusion",
    "i hope this helps",
    "let me know if",
    "feel free to",
    "great question",
    "leverage",
    "utilize",
    "utilise",
    "seamless",
    "seamlessly",
    "robust",
    "robustly",
    "navigate the",
    "the landscape of",
    "game-changer",
    "game changer",
    "cutting-edge",
    "unlock",
    "empower",
    "elevate",
    "at the end of the day",
    "going forward",
    "moving forward",
    "please note",
    "as you can see",
    "simply put",
    "needless to say",
    "foster",
    "facilitate",
    "streamline",
    "paradigm",
    "tapestry",
    "multifaceted",
    "meticulous",
    "paramount",
    "transformative",
    "embark",
    "supercharge",
    "ever-evolving",
    "comprehensive",
];

pub const DEFAULT_CHAT_LOCAL_PHRASES: &[&str] = &[
    "as discussed",
    "as mentioned",
    "as noted",
    "as i said",
    "see above",
    "mentioned above",
    "the previous message",
    "earlier today",
    "in my last message",
];

pub const DEFAULT_CHAT_LOCAL_LABELS: &[&str] = &["phase", "item", "option", "part", "point"];

impl Default for WritingConfig {
    fn default() -> Self {
        WritingConfig {
            max_sentence_words: 25,
            warn_sentence_words: None,
            max_numerals: 2,
            short_text_words: 500,
            filler: strings(DEFAULT_FILLER),
            chat_local_phrases: strings(DEFAULT_CHAT_LOCAL_PHRASES),
            chat_local_labels: strings(DEFAULT_CHAT_LOCAL_LABELS),
            known_names: Vec::new(),
            must_explain_names: Vec::new(),
            levels: crate::lints::policy::off_levels(crate::lints::policy::DISABLED_WRITING),
        }
    }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

/// The `[skill]` configuration: the skill lint's size budget, its trigger
/// phrase list, its manual-shape threshold, and per-rule level overrides.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkillConfig {
    /// A first section that is not step-shaped may hold up to this many paragraphs.
    pub overview_max_paragraphs: usize,
    /// A first section that is not step-shaped may hold up to this many words.
    pub overview_max_words: usize,
    /// One of these phrases, case-insensitive, must appear in the description.
    pub trigger_phrases: Vec<String>,
    /// A run of numbered steps longer than this needs a stated stopping point.
    pub manual_min_steps: usize,
    /// Per-rule level overrides, keyed by rule id.
    pub levels: BTreeMap<String, LevelSetting>,
}

pub const DEFAULT_TRIGGER_PHRASES: &[&str] = &[
    "use when",
    "use whenever",
    "when the user",
    "when you",
    "if the user",
    "fires on",
    "trigger",
];

impl Default for SkillConfig {
    fn default() -> Self {
        SkillConfig {
            overview_max_paragraphs: 2,
            overview_max_words: 120,
            trigger_phrases: strings(DEFAULT_TRIGGER_PHRASES),
            manual_min_steps: 3,
            levels: crate::lints::policy::off_levels(crate::lints::policy::DISABLED_SKILL),
        }
    }
}

/// The `[scan]` configuration: what `osf scan` must never let reach a
/// public repository, on top of the shapes it always checks.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ScanConfig {
    /// The org or user whose own `owner/repo#N` references are not foreign. Empty means it is read from the git remote.
    pub project_owner: String,
    /// `public` or `private`. Empty means it is read from the host where a client is installed, and is unknown otherwise.
    pub repository_visibility: String,
    /// Patterns that must never appear in a public repository. Never printed in a finding.
    pub denylist: Vec<String>,
    /// Extra hosted-session link prefixes, as `host/path-prefix`, added to the built-in agent list. Adds only; nothing here removes a built-in.
    pub session_links: Vec<String>,
    /// Per-rule level overrides, keyed by rule id.
    pub levels: BTreeMap<String, LevelSetting>,
}

/// The pass threshold `review_config` reports when `[review]` names none.
pub const DEFAULT_REVIEW_THRESHOLD: f64 = 0.7;

/// How many reviewer lenses may run at once when `[review]` names none.
pub const DEFAULT_REVIEW_CONCURRENCY: usize = 8;

/// The per-reviewer timeout, in seconds, `review_config` reports when `[review]` names none.
pub const DEFAULT_REVIEW_TIMEOUT_SECS: u64 = 1800;

/// The whole reviewer run's timeout, in seconds, `review_config` reports when `[review]` names none.
pub const DEFAULT_REVIEW_TOTAL_TIMEOUT_SECS: u64 = 1800;

/// The largest value `review_config` accepts for either review timeout, in seconds.
pub const MAX_REVIEW_TIMEOUT_SECS: u64 = 86_400;

/// How many failed pre-push review rounds may stop a push before it is let
/// through with the findings recorded. A round that finds nothing, or a
/// review that could not run, does not use this budget.
pub const DEFAULT_REVIEW_IN_SANDBOX_ROUNDS: u32 = 3;

/// How many could-not-run review rounds may stop a push before it is let
/// through. Kept separate so a missing credential cannot hide behind the
/// finding budget, and cannot loop forever.
pub const DEFAULT_REVIEW_COULD_NOT_RUN_ROUNDS: u32 = 3;

/// The `[agents]` section of a repository's own `osf.toml`: which of the
/// agents in [`crate::agents::AGENTS`] it uses. Every field left out takes
/// its default from that list; [`crate::agents::resolve`] checks the rest.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AgentsConfig {
    /// The agents in use. Left out, every agent in the list.
    pub enabled: Option<Vec<String>>,
    /// The agent that builds by default. Left out, the list's default builder.
    pub builder: Option<String>,
    /// The agents that review, in the order they run. Left out, none.
    pub reviewers: Vec<String>,
    /// The model each named agent runs with, keyed by agent name. An agent
    /// left out uses its own default model.
    pub models: BTreeMap<String, String>,
    /// Per-agent launch command overrides, keyed by agent name. An agent left
    /// out runs the command in the one agent list.
    pub launch: BTreeMap<String, LaunchTemplateConfig>,
}

/// One agent's launch command and extra environment, set in `[agents.launch.<name>]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LaunchTemplateConfig {
    /// The program and its arguments. Replaces the agent's own command.
    pub command: Vec<String>,
    /// Extra environment for the run. The agent's credential variables are
    /// still taken from the one agent list, never from here.
    pub env: BTreeMap<String, String>,
}

/// The `[work_tracker]` table of a repository's own `osf.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkTrackerConfig {
    /// The owner of the GitHub Project.
    pub owner: String,
    /// The project's number in its owner's project list.
    pub project_number: u64,
    /// The project field that holds the status. Defaults to `Status`.
    #[serde(default = "default_status_field")]
    pub status_field: String,
    /// The status whose items the read leaves out. Defaults to `Done`; an
    /// empty string reads them too.
    #[serde(default = "default_skip_status")]
    pub skip_status: String,
}

fn default_status_field() -> String {
    "Status".to_string()
}

fn default_skip_status() -> String {
    "Done".to_string()
}

/// Reads the `[work_tracker]` table of `<root>/work_tracker.toml`, falling
/// back to `<root>/osf.toml` when the dedicated file or its table is absent.
/// `None` means neither file has the table.
///
/// # Errors
/// Returns an error when a file is not valid TOML, or its `[work_tracker]`
/// table does not match [`WorkTrackerConfig`]'s shape.
pub fn work_tracker_config(root: &Path) -> Result<Option<WorkTrackerConfig>, ConfigError> {
    for path in [
        root.join(WORK_TRACKER_CONFIG_FILE),
        root.join(REPO_CONFIG_FILE),
    ] {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let value: toml::Value = toml::from_str(&text)
            .map_err(|e| ConfigError::new(format!("{}: {e}", path.display())))?;
        let Some(table) = value.get("work_tracker") else {
            continue;
        };
        return table
            .clone()
            .try_into()
            .map(Some)
            .map_err(|e| ConfigError::new(format!("{}: [work_tracker]: {e}", path.display())));
    }
    Ok(None)
}

/// Parses the text of an `osf.toml` and checks its `adoption_mode`. Every
/// reader of that file goes through here, so none can skip the check.
fn parse_repo_document(text: &str, path: &Path) -> Result<toml::Value, ConfigError> {
    let value: toml::Value = toml::from_str(text)
        .map_err(|e| ConfigError::new(format!("config {} is not valid: {e}", path.display())))?;
    adoption_mode_of(&value, path)?;
    Ok(value)
}

/// Reads and parses `<root>/osf.toml`, or `None` when the file is absent.
/// Any other read error, invalid TOML, or an unsupported `adoption_mode` is
/// an error. The one entry point for a reader of a repository's own
/// `osf.toml` that is not the layered [`load`].
///
/// # Errors
/// Returns an error naming the file when it cannot be read or parsed, or
/// naming the key and the supported values when `adoption_mode` is not one.
pub fn repo_document(root: &Path) -> Result<Option<toml::Value>, ConfigError> {
    let path = root.join(REPO_CONFIG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ConfigError::new(format!("{}: {e}", path.display()))),
    };
    parse_repo_document(&text, &path).map(Some)
}

/// Reads the `[agents]` table of `<root>/osf.toml`, or
/// [`AgentsConfig::default`] when the file, or the table, is absent.
///
/// # Errors
/// Returns an error when the file is not valid TOML, or its `[agents]`
/// table does not match [`AgentsConfig`]'s shape.
pub fn agents_config(root: &Path) -> Result<AgentsConfig, ConfigError> {
    let path = root.join(REPO_CONFIG_FILE);
    let Some(value) = repo_document(root)? else {
        return Ok(AgentsConfig::default());
    };
    let Some(agents) = value.get("agents") else {
        return Ok(AgentsConfig::default());
    };
    agents
        .clone()
        .try_into()
        .map_err(|e| ConfigError::new(format!("{}: [agents]: {e}", path.display())))
}

/// The top-level `adoption_mode` key of a repository's own `osf.toml`: how
/// osf is placed in the adopter's organisation (decision 0006). One value
/// exists so far; a later mode adds a variant and a name in [`AdoptionMode::ALL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptionMode {
    /// A private repository in the adopter's organisation holds the org-wide
    /// config, private lenses and prompts, the pinned osf release and the
    /// list of watched repositories.
    PrivateFactoryRepo,
}

impl AdoptionMode {
    /// The config key.
    pub const KEY: &'static str = "adoption_mode";
    /// Every supported mode.
    pub const ALL: &'static [AdoptionMode] = &[AdoptionMode::PrivateFactoryRepo];

    /// The value written in `osf.toml`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            AdoptionMode::PrivateFactoryRepo => "private-factory-repo",
        }
    }

    fn parse(raw: &str) -> Option<AdoptionMode> {
        Self::ALL.iter().copied().find(|m| m.name() == raw)
    }
}

fn mode_names(modes: &[AdoptionMode]) -> String {
    let names: Vec<&str> = modes.iter().map(|m| m.name()).collect();
    names.join(", ")
}

/// Reads the top-level `adoption_mode` key of `<root>/osf.toml`, or `None`
/// when the file, or the key, is absent.
///
/// # Errors
/// Returns an error naming the file when it is not valid TOML. Returns an
/// error naming the key and the supported values when the value is not a
/// supported mode.
pub fn adoption_mode(root: &Path) -> Result<Option<AdoptionMode>, ConfigError> {
    let Some(value) = repo_document(root)? else {
        return Ok(None);
    };
    adoption_mode_of(&value, &root.join(REPO_CONFIG_FILE))
}

/// Checks the `adoption_mode` entry of an already parsed `osf.toml`.
fn adoption_mode_of(value: &toml::Value, path: &Path) -> Result<Option<AdoptionMode>, ConfigError> {
    let Some(raw) = value.get(AdoptionMode::KEY) else {
        return Ok(None);
    };
    raw.as_str()
        .and_then(AdoptionMode::parse)
        .map(Some)
        .ok_or_else(|| {
            ConfigError::new(format!(
                "{}: {} is {raw}, which is not supported; supported values: {}",
                path.display(),
                AdoptionMode::KEY,
                mode_names(AdoptionMode::ALL)
            ))
        })
}

/// The mode a command needs: reads the key and checks it against the modes
/// `command` supports. An unset key is refused too, so a command never runs
/// on a guessed mode.
///
/// # Errors
/// Returns an error naming the key, the command and the modes it supports
/// when the key is unset or names a mode the command does not support.
pub fn require_adoption_mode(
    root: &Path,
    command: &str,
    supported: &[AdoptionMode],
) -> Result<AdoptionMode, ConfigError> {
    match adoption_mode(root)? {
        Some(mode) if supported.contains(&mode) => Ok(mode),
        other => Err(ConfigError::new(format!(
            "{command} needs {} set to one of: {}; found {}",
            AdoptionMode::KEY,
            mode_names(supported),
            other.map_or("no value", AdoptionMode::name)
        ))),
    }
}

/// The `[review]` section of a repository's own `osf.toml`: the pass
/// threshold, the lens concurrency, the per-reviewer and whole-run
/// timeouts, and an optional per-run cost ceiling. The reviewers themselves
/// come from `[agents]`.
///
/// Kept out of the layered [`Config`]/[`Layered`] system deliberately: a
/// fractional `threshold` cannot honour `Config`'s `Eq` derive the way
/// every other field does.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReviewConfig {
    /// The weighted lens score a review must clear to pass.
    pub threshold: f64,
    /// How many reviewer lenses may run at once.
    pub concurrency: usize,
    /// How long one reviewer call may run before it is killed and counted could-not-run.
    pub timeout_seconds: u64,
    /// How long the whole reviewer run may take, measured from the first lens start.
    pub total_timeout_seconds: u64,
    /// An optional ceiling on what one review run may spend. No reviewer
    /// reports spend yet, so only a ceiling of 0 stops lenses.
    pub cost_ceiling: Option<f64>,
    /// Model-name prefixes that extend the shipped builder-family table (see
    /// [`crate::builder`]), tried before it so a repository can name a model
    /// the shipped table does not know.
    pub builder_family_aliases: Vec<BuilderFamilyAlias>,
    /// Glob patterns naming high-traffic paths, read by [`crate::changeset_risk::assess`]
    /// to earn the "high-traffic path" signal. Kept here, not only in
    /// `changeset_risk.rs`'s own raw-TOML read, so this field's own `deny_unknown_fields`
    /// does not reject the key `changeset_risk.rs` already reads.
    #[serde(default)]
    pub hot_paths: Vec<String>,
    /// A file, relative to the trusted config root, that replaces the
    /// prompt osf ships. Left out, the shipped prompt is used.
    pub prompt_file: Option<String>,
    /// How many failed pre-push rounds may stop a push before it proceeds
    /// with the findings recorded.
    pub in_sandbox_rounds: u32,
    /// How many could-not-run pre-push rounds may stop a push before it
    /// proceeds.
    pub could_not_run_rounds: u32,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        ReviewConfig {
            threshold: DEFAULT_REVIEW_THRESHOLD,
            concurrency: DEFAULT_REVIEW_CONCURRENCY,
            timeout_seconds: DEFAULT_REVIEW_TIMEOUT_SECS,
            total_timeout_seconds: DEFAULT_REVIEW_TOTAL_TIMEOUT_SECS,
            cost_ceiling: None,
            builder_family_aliases: Vec::new(),
            hot_paths: Vec::new(),
            prompt_file: None,
            in_sandbox_rounds: DEFAULT_REVIEW_IN_SANDBOX_ROUNDS,
            could_not_run_rounds: DEFAULT_REVIEW_COULD_NOT_RUN_ROUNDS,
        }
    }
}

/// One model-name prefix, matched case-insensitively against each word of a
/// `Code-Generator:` trailer's model name, and the family it maps to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderFamilyAlias {
    pub prefix: String,
    pub family: String,
}

/// Reads the `[review]` table of `<root>/osf.toml`, or
/// [`ReviewConfig::default`] when the file, or the table, is absent.
///
/// # Errors
/// Returns an error when the file is not valid TOML, or its `[review]`
/// table does not match [`ReviewConfig`]'s shape.
pub fn review_config(root: &Path) -> Result<ReviewConfig, ConfigError> {
    let path = root.join(REPO_CONFIG_FILE);
    let Some(value) = repo_document(root)? else {
        return Ok(ReviewConfig::default());
    };
    let Some(review) = value.get("review") else {
        return Ok(ReviewConfig::default());
    };
    let config: ReviewConfig = review
        .clone()
        .try_into()
        .map_err(|e| ConfigError::new(format!("{}: [review]: {e}", path.display())))?;
    if !(config.threshold.is_finite() && (0.0..=1.0).contains(&config.threshold)) {
        return Err(ConfigError::new(format!(
            "{}: [review]: threshold must be a number from 0 to 1, found {}",
            path.display(),
            config.threshold
        )));
    }
    if config.concurrency == 0 {
        return Err(ConfigError::new(format!(
            "{}: [review]: concurrency must be a whole number greater than zero, found 0",
            path.display()
        )));
    }
    if config.timeout_seconds == 0 {
        return Err(ConfigError::new(format!(
            "{}: [review]: timeout_seconds must be a whole number greater than zero, found 0",
            path.display()
        )));
    }
    if config.timeout_seconds > MAX_REVIEW_TIMEOUT_SECS {
        return Err(ConfigError::new(format!(
            "{}: [review]: timeout_seconds must be at most {} (24 hours), found {}",
            path.display(),
            MAX_REVIEW_TIMEOUT_SECS,
            config.timeout_seconds
        )));
    }
    if config.total_timeout_seconds == 0 {
        return Err(ConfigError::new(format!(
            "{}: [review]: total_timeout_seconds must be a whole number greater than zero, found 0",
            path.display()
        )));
    }
    if config.total_timeout_seconds > MAX_REVIEW_TIMEOUT_SECS {
        return Err(ConfigError::new(format!(
            "{}: [review]: total_timeout_seconds must be at most {} (24 hours), found {}",
            path.display(),
            MAX_REVIEW_TIMEOUT_SECS,
            config.total_timeout_seconds
        )));
    }
    if config.in_sandbox_rounds == 0 {
        return Err(ConfigError::new(format!(
            "{}: [review]: in_sandbox_rounds must be a whole number greater than zero, found 0",
            path.display()
        )));
    }
    if config.could_not_run_rounds == 0 {
        return Err(ConfigError::new(format!(
            "{}: [review]: could_not_run_rounds must be a whole number greater than zero, found 0",
            path.display()
        )));
    }
    if let Some(ceiling) = config.cost_ceiling {
        if !ceiling.is_finite() || ceiling < 0.0 {
            return Err(ConfigError::new(format!(
                "{}: [review]: cost_ceiling must be a finite number that is not negative, found {ceiling}",
                path.display()
            )));
        }
    }
    Ok(config)
}

/// One field the environment can set, and how to parse it into a TOML value.
struct EnvField {
    var: &'static str,
    path: &'static [&'static str],
    parse: fn(&str) -> Result<toml::Value, String>,
}

fn parse_uint(raw: &str) -> Result<toml::Value, String> {
    raw.trim()
        .parse::<i64>()
        .map(toml::Value::Integer)
        .map_err(|e| format!("'{raw}' is not a whole number: {e}"))
}

/// Matches `parse_uint`'s signature so both fit one `EnvField::parse` slot.
#[allow(clippy::unnecessary_wraps)]
fn parse_string(raw: &str) -> Result<toml::Value, String> {
    Ok(toml::Value::String(raw.trim().to_string()))
}

/// Matches `parse_uint`'s signature so both fit one `EnvField::parse` slot.
#[allow(clippy::unnecessary_wraps)]
fn parse_list(raw: &str) -> Result<toml::Value, String> {
    Ok(toml::Value::Array(
        raw.split(',')
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(|w| toml::Value::String(w.to_string()))
            .collect(),
    ))
}

/// Every field the environment can set, mapped explicitly: an underscore
/// splitter cannot tell a nested section from a field name with an
/// underscore in it, so each variable names its own dotted path.
const ENV_FIELDS: &[EnvField] = &[
    EnvField {
        var: "OSF_WRITING_MAX_SENTENCE_WORDS",
        path: &["writing", "max_sentence_words"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_WRITING_WARN_SENTENCE_WORDS",
        path: &["writing", "warn_sentence_words"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_WRITING_MAX_NUMERALS",
        path: &["writing", "max_numerals"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_WRITING_SHORT_TEXT_WORDS",
        path: &["writing", "short_text_words"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_WRITING_FILLER",
        path: &["writing", "filler"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_WRITING_CHAT_LOCAL_PHRASES",
        path: &["writing", "chat_local_phrases"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_WRITING_CHAT_LOCAL_LABELS",
        path: &["writing", "chat_local_labels"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_WRITING_KNOWN_NAMES",
        path: &["writing", "known_names"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_WRITING_MUST_EXPLAIN_NAMES",
        path: &["writing", "must_explain_names"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_EXCLUDE",
        path: &["exclude"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_SKILL_OVERVIEW_MAX_PARAGRAPHS",
        path: &["skill", "overview_max_paragraphs"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_SKILL_OVERVIEW_MAX_WORDS",
        path: &["skill", "overview_max_words"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_SKILL_TRIGGER_PHRASES",
        path: &["skill", "trigger_phrases"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_SKILL_MANUAL_MIN_STEPS",
        path: &["skill", "manual_min_steps"],
        parse: parse_uint,
    },
    EnvField {
        var: "OSF_SCAN_PROJECT_OWNER",
        path: &["scan", "project_owner"],
        parse: parse_string,
    },
    EnvField {
        var: "OSF_DENYLIST",
        path: &["scan", "denylist"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_SCAN_SESSION_LINKS",
        path: &["scan", "session_links"],
        parse: parse_list,
    },
    EnvField {
        var: "OSF_SCAN_REPOSITORY_VISIBILITY",
        path: &["scan", "repository_visibility"],
        parse: parse_string,
    },
];

fn apply_env(layered: &mut Layered) -> Result<(), ConfigError> {
    for field in ENV_FIELDS {
        let Ok(raw) = std::env::var(field.var) else {
            continue;
        };
        let value = (field.parse)(&raw)
            .map_err(|e| ConfigError::new(format!("{} is invalid: {e}", field.var)))?;
        layered.set(field.path, value, Layer::Env);
    }
    Ok(())
}

/// The file to read: `--config`, else `OSF_CONFIG`, else `osf.toml` at the
/// current git repository's top level, else `~/.osf/config.toml`.
///
/// The repository-root layer is a guess, not something a caller asked
/// for, so it only counts when the file is actually there: an empty
/// repository must still fall through to the home file, the way a caller
/// who names a file at `--config` or `OSF_CONFIG` does not, since asking
/// for a specific file that turns out to be missing is a different
/// situation, handled by [`read_config_file`](osf_lint_core::read_config_file)'s
/// `explicit` flag instead.
#[must_use]
pub fn resolve_path(flag: Option<&Path>) -> Option<PathBuf> {
    flag.map(Path::to_path_buf)
        .or_else(|| std::env::var_os(ENV_VAR).map(PathBuf::from))
        .or_else(|| repo_config_path().filter(|p| p.is_file()))
        .or_else(|| osf_lint_core::resolve_path(None, ENV_VAR, HOME_FILE))
}

/// `osf.toml` at the top level of the git repository the current
/// directory sits in, or `None` when there is no such repository, `git`
/// is not on the path, or the command otherwise fails. None of those is
/// an error: running outside a repository, or without `git` installed,
/// must fall through to the next layer rather than fail.
fn repo_config_path() -> Option<PathBuf> {
    let mut command = std::process::Command::new("git");
    command.args(["rev-parse", "--show-toplevel"]);
    crate::git::scrub_git_env(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let top_level = String::from_utf8(output.stdout).ok()?;
    let top_level = top_level.trim();
    if top_level.is_empty() {
        return None;
    }
    Some(PathBuf::from(top_level).join(REPO_CONFIG_FILE))
}

/// Writes `exclude` into the merged tree, so `osf config show` reports
/// what is really in force after `load` has the last word on the field.
fn set_exclude_tree(tree: &mut toml::Value, exclude: &[String]) {
    if let Some(table) = tree.as_table_mut() {
        table.insert(
            "exclude".to_string(),
            toml::Value::Array(exclude.iter().cloned().map(toml::Value::String).collect()),
        );
    }
}

/// The config resolved from every layer, and where it came from.
#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    pub tree: toml::Value,
    pub sources: BTreeMap<String, Layer>,
    pub file: Option<PathBuf>,
}

/// Loads the layered config: compiled defaults, then the file at `--config`
/// or `OSF_CONFIG` or `~/.osf/config.toml`, then the environment, then
/// `flags`, a caller-built list of the fields the user actually passed on
/// the command line. `extra_exclude` is added to whatever `exclude` list
/// the other three layers resolved to, never replacing it: a caller's
/// `--exclude` flag must not be able to wipe the defaults by accident.
///
/// With `gate` set, `file_flag`, `flags`, and `extra_exclude` are all
/// ignored, and the file at `OSF_CONFIG` or `~/.osf/config.toml` is not
/// read either, with one exception: see [`gate_loaded`]. A gate run checks
/// a change that has not yet been approved, so no setting that loosens this check
/// may come from that change's own config file, its environment, or a flag
/// built from either: a rule's level, a word list, a numeric limit, the
/// known-name list, and the exclude list all fall back to the compiled
/// default. `--exclude`, `--no-exclude`, and `--known-names` stay available
/// with `gate` unset, for a person running the tool by hand.
///
/// # Errors
/// Returns an error if an explicit config file cannot be read, if the file
/// or an environment variable is not valid TOML for its field, or if any
/// layer together with the others carries a key this struct does not
/// declare.
pub fn load(
    file_flag: Option<&Path>,
    flags: &[(&[&str], toml::Value)],
    extra_exclude: &[String],
    gate: bool,
) -> Result<Loaded, ConfigError> {
    if gate {
        return gate_loaded();
    }
    let defaults = osf_lint_core::to_value(&Config::default())?;
    let mut layered = Layered::new(defaults);

    let explicit = file_flag.is_some() || std::env::var_os(ENV_VAR).is_some();
    let path = resolve_path(file_flag);
    let mut file = None;
    if let Some(p) = &path {
        if let Some(text) = osf_lint_core::read_config_file(p, explicit)? {
            let mut value = parse_repo_document(&text, p)?;
            // `[review]`, `[agents]`, `[work_tracker]` and `adoption_mode` are
            // this same file's own entries, read separately. Drop them here so
            // their presence never trips this struct's `deny_unknown_fields`.
            if let Some(table) = value.as_table_mut() {
                table.remove("review");
                table.remove("agents");
                table.remove("work_tracker");
                table.remove(AdoptionMode::KEY);
            }
            layered.merge_document(&value, Layer::File);
            file = Some(p.clone());
        }
    }

    apply_env(&mut layered)?;

    for (path, value) in flags {
        layered.set(path, value.clone(), Layer::Flag);
    }

    let (mut config, mut tree, mut sources): (Config, toml::Value, BTreeMap<String, Layer>) =
        layered.finish()?;
    enforce_audited_policy(&mut config, &mut tree, &mut sources);
    if !extra_exclude.is_empty() {
        config.exclude.extend(extra_exclude.iter().cloned());
        set_exclude_tree(&mut tree, &config.exclude);
        sources.insert("exclude".to_string(), Layer::Flag);
    }
    Ok(Loaded {
        config,
        tree,
        sources,
        file,
    })
}

/// Applies the compiled Off list last, in the config and in the tree that
/// `osf config show` prints. Every consumer reads its levels from here.
fn enforce_audited_policy(
    config: &mut Config,
    tree: &mut toml::Value,
    sources: &mut BTreeMap<String, Layer>,
) {
    config
        .writing
        .levels
        .extend(crate::lints::policy::off_levels(
            crate::lints::policy::DISABLED_WRITING,
        ));
    config.skill.levels.extend(crate::lints::policy::off_levels(
        crate::lints::policy::DISABLED_SKILL,
    ));
    let sections = [
        ("writing", crate::lints::policy::DISABLED_WRITING),
        ("skill", crate::lints::policy::DISABLED_SKILL),
    ];
    for (section, ids) in sections {
        let Some(table) = tree.get_mut(section).and_then(toml::Value::as_table_mut) else {
            continue;
        };
        let levels = table
            .entry("levels")
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        let Some(levels) = levels.as_table_mut() else {
            continue;
        };
        for id in ids {
            levels.insert(id.to_string(), toml::Value::String("off".to_string()));
            if let Some(layer) = sources.get_mut(&format!("{section}.levels.{id}")) {
                *layer = Layer::Default;
            }
        }
    }
}

/// The config a gate run always gets: the compiled defaults, with nothing
/// from any file, environment variable, or flag merged in, except
/// `writing.must_explain_names`, read from the file at `OSF_CONFIG`, else
/// `osf.toml` at the current git repository's top level, else
/// `~/.osf/config.toml` (never from `--config`, and never from the
/// environment or a flag).
///
/// This is built from [`Config::default`] rather than by starting from a
/// resolved config and clearing the fields a change could have reached, so
/// a field added to [`Config`] or [`WritingConfig`] later is safe here with
/// no extra code: it was never merged in, so it never needs resetting.
///
/// `must_explain_names` is the one field exempt from that. It is read for
/// config parity, but the compiled gate policy sets `undefined-name` to
/// `off`, so these names do not currently add gate errors. If the gate
/// policy changes, revisit this exception before relying on it for gating.
///
/// # Errors
/// Returns an error if the compiled defaults themselves fail to serialise
/// into a TOML tree, which does not happen in practice, or if the file this
/// exemption reads is not valid TOML.
fn gate_loaded() -> Result<Loaded, ConfigError> {
    let defaults = osf_lint_core::to_value(&Config::default())?;
    let (mut config, tree, sources): (Config, toml::Value, BTreeMap<String, Layer>) =
        Layered::new(defaults).finish()?;
    config.writing.must_explain_names = gate_must_explain_names()?;
    Ok(Loaded {
        config,
        tree,
        sources,
        file: None,
    })
}

/// Reads `writing.must_explain_names` from `resolve_path`'s file (never
/// from `--config`, since `flag` is always `None` here), or returns an
/// empty list when no such file exists. The gate currently reads this field
/// for config parity; its `undefined-name` rule remains disabled by policy.
/// It also refuses an unsupported `adoption_mode` in that file.
fn gate_must_explain_names() -> Result<Vec<String>, ConfigError> {
    let Some(path) = resolve_path(None) else {
        return Ok(Vec::new());
    };
    let Some(text) = osf_lint_core::read_config_file(&path, false)? else {
        return Ok(Vec::new());
    };
    // The mode is only checked, never merged: the gate takes no setting
    // from this file but must still refuse an unsupported mode.
    let value = parse_repo_document(&text, &path)?;
    let names = value
        .get("writing")
        .and_then(|w| w.get("must_explain_names"))
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{unique_temp_path, TempDir};

    /// Every environment variable the config layer reads: `OSF_CONFIG` plus
    /// every `ENV_FIELDS` name. A config unit test must never see a
    /// caller's own environment (this repository's own CI checkpoint job
    /// sets `OSF_CONFIG` and `OSF_DENYLIST` on `cargo test`, which a moon
    /// task inherits) — cleared before a test's own `vars` are applied, and
    /// restored to whatever ambient value each one held, not merely
    /// deleted, since one test's explicit `("OSF_CONFIG", ...)` must not
    /// permanently erase a value another test (or the caller) had set.
    fn config_env_names() -> Vec<&'static str> {
        std::iter::once(ENV_VAR)
            .chain(ENV_FIELDS.iter().map(|f| f.var))
            .collect()
    }

    /// Removes every name `config_env_names` returns, returning each one's
    /// prior value (`None` when it was unset) so the caller can restore it.
    fn clear_config_env() -> Vec<(&'static str, Option<String>)> {
        let ambient: Vec<(&'static str, Option<String>)> = config_env_names()
            .into_iter()
            .map(|k| (k, std::env::var(k).ok()))
            .collect();
        for (k, _) in &ambient {
            // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
            unsafe { std::env::remove_var(k) };
        }
        ambient
    }

    /// Puts back what `clear_config_env` captured: re-sets a name that had
    /// a value, leaves one that did not have one still unset.
    fn restore_config_env(ambient: Vec<(&'static str, Option<String>)>) {
        for (k, v) in ambient {
            match v {
                // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
                Some(v) => unsafe { std::env::set_var(k, v) },
                // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
                None => unsafe { std::env::remove_var(k) },
            }
        }
    }

    /// Runs `f` while holding the process-wide environment lock, setting
    /// `vars` first when any are given. Every test in this module goes
    /// through here, because `OSF_WRITING_*` and the rest of the config
    /// environment are process-global state and two tests must never touch
    /// them at the same time.
    fn serial<T>(vars: &[(&str, &str)], f: impl FnOnce() -> T) -> T {
        let guard = crate::test_support::serial();
        let ambient = clear_config_env();
        for (k, v) in vars {
            // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
            unsafe { std::env::set_var(k, v) };
        }
        let result = f();
        for (k, _) in vars {
            // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
            unsafe { std::env::remove_var(k) };
        }
        restore_config_env(ambient);
        drop(guard);
        result
    }

    /// A fresh, empty directory to stand in for the home directory, so a
    /// test for "no config file" is not fooled by a real file this
    /// machine happens to have at `~/.osf/config.toml`.
    fn empty_home() -> String {
        let dir = unique_temp_path("osf-config-test-home");
        std::fs::create_dir_all(&dir).expect("empty home dir creates");
        dir.to_string_lossy().into_owned()
    }

    /// Like `serial`, but also changes the process's current directory to
    /// `dir` for the closure's duration, restoring it afterwards. This is
    /// still race-free: `resolve_path` is the only thing in this crate
    /// that reads the current directory, every test that calls it already
    /// goes through `serial` or this function, and both share one mutex,
    /// so no two of them ever run at the same time.
    fn serial_in_dir<T>(dir: &Path, vars: &[(&str, &str)], f: impl FnOnce() -> T) -> T {
        let guard = crate::test_support::serial();
        let original = std::env::current_dir().expect("the current directory reads");
        std::env::set_current_dir(dir).expect("chdir into the test directory");
        let ambient = clear_config_env();
        for (k, v) in vars {
            // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
            unsafe { std::env::set_var(k, v) };
        }
        let result = f();
        for (k, _) in vars {
            // SAFETY: serialised by `ENV_LOCK`; no other thread touches the environment here.
            unsafe { std::env::remove_var(k) };
        }
        restore_config_env(ambient);
        std::env::set_current_dir(original).expect("chdir back to the original directory");
        drop(guard);
        result
    }

    /// Runs `git init --quiet` in `dir`, so `git rev-parse --show-toplevel`
    /// resolves to `dir` from anywhere under it.
    fn init_repo(dir: &Path) {
        crate::scratch_git::init(dir);
    }

    #[test]
    fn defaults_round_trip() {
        let dir = TempDir::new("osf-config-test-defaults");
        let home = empty_home();
        let loaded = serial_in_dir(&dir, &[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &[], false)
        })
        .expect("defaults load with no file");
        assert_eq!(loaded.config.writing.max_sentence_words, 25);
        assert_eq!(loaded.config.writing.filler.len(), DEFAULT_FILLER.len());
        assert!(loaded.file.is_none());
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let dir = TempDir::new("osf-config-test-partial");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[writing]\nmax_sentence_words = 30\n[writing.levels]\nsemicolon = \"off\"\n",
        )
        .expect("config file writes");
        let loaded =
            serial(&[], || load(Some(&path), &[], &[], false)).expect("partial file loads");
        assert_eq!(loaded.config.writing.max_sentence_words, 30);
        assert_eq!(loaded.config.writing.max_numerals, 2);
        assert_eq!(
            loaded.config.writing.levels.get("semicolon"),
            Some(&LevelSetting::Off)
        );
        assert_eq!(
            loaded.sources.get("writing.max_sentence_words"),
            Some(&Layer::File)
        );
        assert_eq!(
            loaded.sources.get("writing.max_numerals"),
            Some(&Layer::Default)
        );
    }

    #[test]
    fn an_unknown_key_is_refused_with_the_valid_keys_named() {
        let dir = TempDir::new("osf-config-test-unknown");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nmax_sentance_words = 30\n").expect("file writes");
        let err = serial(&[], || load(Some(&path), &[], &[], false))
            .expect_err("an unknown key is refused");
        let message = err.to_string();
        assert!(message.contains("max_sentance_words"), "{message}");
        assert!(message.contains("max_sentence_words"), "{message}");
    }

    #[test]
    fn an_environment_variable_overrides_the_file() {
        let dir = TempDir::new("osf-config-test-env");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nmax_sentence_words = 30\n").expect("file writes");
        let loaded = serial(&[("OSF_WRITING_MAX_SENTENCE_WORDS", "40")], || {
            load(Some(&path), &[], &[], false)
        })
        .expect("env override loads");
        assert_eq!(loaded.config.writing.max_sentence_words, 40);
        assert_eq!(
            loaded.sources.get("writing.max_sentence_words"),
            Some(&Layer::Env)
        );
    }

    #[test]
    fn a_flag_overrides_the_environment_variable() {
        let home = empty_home();
        let flags: Vec<(&[&str], toml::Value)> =
            vec![(&["writing", "max_sentence_words"], toml::Value::Integer(50))];
        let loaded = serial(
            &[
                ("HOME", &home),
                ("USERPROFILE", &home),
                ("OSF_WRITING_MAX_SENTENCE_WORDS", "40"),
            ],
            || load(None, &flags, &[], false),
        )
        .expect("flag override loads");
        assert_eq!(loaded.config.writing.max_sentence_words, 50);
        assert_eq!(
            loaded.sources.get("writing.max_sentence_words"),
            Some(&Layer::Flag)
        );
    }

    #[test]
    fn a_flag_not_passed_leaves_the_file_value_alone() {
        let dir = TempDir::new("osf-config-test-no-flag");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nmax_sentence_words = 30\n").expect("file writes");
        let loaded =
            serial(&[], || load(Some(&path), &[], &[], false)).expect("no-flag load succeeds");
        assert_eq!(loaded.config.writing.max_sentence_words, 30);
        assert_eq!(
            loaded.sources.get("writing.max_sentence_words"),
            Some(&Layer::File)
        );
    }

    #[test]
    fn a_file_setting_every_writing_key_resolves() {
        let text = concat!(
            "[writing]\n",
            "max_sentence_words = 30\n",
            "warn_sentence_words = 20\n",
            "max_numerals = 2\n",
            "short_text_words = 500\n",
            "known_names = [\n",
            "  \"Clippy\", \"Vale\", \"Tauri\",\n",
            "  \"Postgres\", \"Redis\", \"GraphQL\",\n",
            "]\n",
            "\n",
            "[writing.levels]\n",
        );
        let dir = TempDir::new("osf-config-test-every-key");
        let path = dir.join("config.toml");
        std::fs::write(&path, text).expect("the file writes");
        let loaded =
            serial(&[], || load(Some(&path), &[], &[], false)).expect("every writing key loads");
        let w = &loaded.config.writing;
        assert_eq!(w.max_sentence_words, 30);
        assert_eq!(w.warn_sentence_words, Some(20));
        assert_eq!(w.max_numerals, 2);
        assert_eq!(w.short_text_words, 500);
        assert!(w.known_names.contains(&"Vale".to_string()));
        assert!(w.known_names.contains(&"Postgres".to_string()));
        assert_eq!(w.levels, WritingConfig::default().levels);
    }

    #[test]
    fn the_compiled_default_exclude_list_is_in_force_with_no_file() {
        let home = empty_home();
        let loaded = serial(&[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &[], false)
        })
        .expect("defaults load with no file");
        assert_eq!(loaded.config.exclude, DEFAULT_EXCLUDE);
    }

    #[test]
    fn a_file_exclude_list_replaces_the_compiled_default() {
        let dir = TempDir::new("osf-config-test-exclude-file");
        let path = dir.join("config.toml");
        std::fs::write(&path, "exclude = [\"vendor/**\"]\n").expect("file writes");
        let loaded = serial(&[], || load(Some(&path), &[], &[], false)).expect("file loads");
        assert_eq!(loaded.config.exclude, vec!["vendor/**".to_string()]);
    }

    #[test]
    fn extra_exclude_adds_to_the_compiled_default_instead_of_replacing_it() {
        let home = empty_home();
        let extra = vec!["local-only/**".to_string()];
        let loaded = serial(&[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &extra, false)
        })
        .expect("defaults load with an extra exclude");
        for pattern in DEFAULT_EXCLUDE {
            assert!(
                loaded.config.exclude.contains(&(*pattern).to_string()),
                "{:?}",
                loaded.config.exclude
            );
        }
        assert!(loaded.config.exclude.contains(&"local-only/**".to_string()));
        assert_eq!(loaded.sources.get("exclude"), Some(&Layer::Flag));
    }

    #[test]
    fn gate_ignores_a_file_exclude_list() {
        let dir = TempDir::new("osf-config-test-gate-file");
        let path = dir.join("config.toml");
        std::fs::write(&path, "exclude = [\"vendor/**\"]\n").expect("file writes");
        let loaded = serial(&[], || load(Some(&path), &[], &[], true)).expect("gate load succeeds");
        assert_eq!(loaded.config.exclude, DEFAULT_EXCLUDE);
        assert_eq!(loaded.sources.get("exclude"), Some(&Layer::Default));
    }

    #[test]
    fn gate_ignores_the_environment_variable() {
        let home = empty_home();
        let loaded = serial(
            &[
                ("HOME", &home),
                ("USERPROFILE", &home),
                ("OSF_EXCLUDE", "vendor/**"),
            ],
            || load(None, &[], &[], true),
        )
        .expect("gate load succeeds");
        assert_eq!(loaded.config.exclude, DEFAULT_EXCLUDE);
    }

    #[test]
    fn gate_ignores_an_extra_exclude_a_caller_still_passes() {
        let home = empty_home();
        let extra = vec!["local-only/**".to_string()];
        let loaded = serial(&[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &extra, true)
        })
        .expect("gate load succeeds");
        assert_eq!(loaded.config.exclude, DEFAULT_EXCLUDE);
    }

    /// `must_explain_names` is read from `OSF_CONFIG` under `--gate`, while
    /// the compiled gate policy keeps `undefined-name` disabled.
    #[test]
    fn gate_reads_must_explain_names_from_the_configured_file() {
        let dir = TempDir::new("osf-config-test-gate-must-explain");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nmust_explain_names = [\"Widgetly\"]\n")
            .expect("file writes");
        let path_str = path.to_string_lossy().into_owned();
        let loaded = serial(&[("OSF_CONFIG", &path_str)], || load(None, &[], &[], true))
            .expect("gate load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["Widgetly".to_string()]
        );
    }

    /// `--config` itself stays ignored under gate, same as every other
    /// field: only `OSF_CONFIG`, the repository's own `osf.toml`, or the
    /// home file reaches this exemption. Run from outside any repository,
    /// so this worktree's own `osf.toml` cannot answer in the flag's place.
    #[test]
    fn gate_ignores_the_config_flag_for_must_explain_names() {
        let outside = TempDir::new("osf-config-test-gate-must-explain-flag-outside");
        let dir = TempDir::new("osf-config-test-gate-must-explain-flag");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nmust_explain_names = [\"Widgetly\"]\n")
            .expect("file writes");
        let home = empty_home();
        let loaded = serial_in_dir(&outside, &[("HOME", &home), ("USERPROFILE", &home)], || {
            load(Some(&path), &[], &[], true)
        })
        .expect("gate load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            Vec::<String>::new()
        );
    }

    /// No `OSF_CONFIG`, no repository, and no home file: the exemption
    /// reads nothing rather than erroring.
    #[test]
    fn gate_must_explain_names_is_empty_with_no_file() {
        let outside = TempDir::new("osf-config-test-gate-must-explain-empty-outside");
        let home = empty_home();
        let loaded = serial_in_dir(&outside, &[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &[], true)
        })
        .expect("gate load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            Vec::<String>::new()
        );
    }

    /// `resolve_path` finds a git repository's own `osf.toml` from any
    /// subdirectory, with no `OSF_CONFIG` set, the gap the earlier fix
    /// left: a repository's config only ever loaded when something
    /// pointed `OSF_CONFIG` at it by hand.
    #[test]
    fn the_repository_root_file_is_found_from_a_subdirectory() {
        let dir = TempDir::new("osf-config-test-repo-root-subdir");
        init_repo(&dir);
        std::fs::write(
            dir.join("osf.toml"),
            "[writing]\nmust_explain_names = [\"Repotool\"]\n",
        )
        .expect("repo config writes");
        let sub = dir.join("nested").join("deeper");
        std::fs::create_dir_all(&sub).expect("nested dir creates");
        let home = empty_home();

        let loaded = serial_in_dir(&sub, &[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &[], false)
        })
        .expect("load succeeds from a subdirectory");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["Repotool".to_string()]
        );
    }

    /// Running outside any git repository must not be an error: the
    /// repository-root layer is simply skipped, falling through to the
    /// home file, here also absent.
    #[test]
    fn outside_a_repository_the_layer_is_skipped_without_error() {
        let dir = TempDir::new("osf-config-test-repo-root-outside");
        let home = empty_home();

        let loaded = serial_in_dir(&dir, &[("HOME", &home), ("USERPROFILE", &home)], || {
            load(None, &[], &[], false)
        })
        .expect("load still succeeds outside a repository");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            Vec::<String>::new()
        );
        assert!(loaded.file.is_none());
    }

    /// `OSF_CONFIG` still wins over a repository's own `osf.toml`.
    #[test]
    fn the_environment_variable_still_wins_over_the_repository_root_file() {
        let dir = TempDir::new("osf-config-test-repo-root-env-wins");
        init_repo(&dir);
        std::fs::write(
            dir.join("osf.toml"),
            "[writing]\nmust_explain_names = [\"FromRepo\"]\n",
        )
        .expect("repo config writes");
        let explicit = dir.join("explicit.toml");
        std::fs::write(&explicit, "[writing]\nmust_explain_names = [\"FromEnv\"]\n")
            .expect("explicit config writes");
        let explicit_str = explicit.to_string_lossy().into_owned();

        let loaded = serial_in_dir(&dir, &[("OSF_CONFIG", &explicit_str)], || {
            load(None, &[], &[], false)
        })
        .expect("load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["FromEnv".to_string()]
        );
    }

    /// `--config` still wins over a repository's own `osf.toml`, outside a
    /// gate run.
    #[test]
    fn the_flag_still_wins_over_the_repository_root_file() {
        let dir = TempDir::new("osf-config-test-repo-root-flag-wins");
        init_repo(&dir);
        std::fs::write(
            dir.join("osf.toml"),
            "[writing]\nmust_explain_names = [\"FromRepo\"]\n",
        )
        .expect("repo config writes");
        let explicit = dir.join("explicit.toml");
        std::fs::write(
            &explicit,
            "[writing]\nmust_explain_names = [\"FromFlag\"]\n",
        )
        .expect("explicit config writes");

        let loaded = serial_in_dir(&dir, &[], || load(Some(&explicit), &[], &[], false))
            .expect("load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["FromFlag".to_string()]
        );
    }

    /// The gate still gets the repository's own `osf.toml`, same as it
    /// gets one named by `OSF_CONFIG`, and every other field still falls
    /// back to the compiled default.
    #[test]
    fn the_gate_still_gets_the_repository_root_file() {
        let dir = TempDir::new("osf-config-test-repo-root-gate");
        init_repo(&dir);
        std::fs::write(
            dir.join("osf.toml"),
            "[writing]\nmust_explain_names = [\"Repotool\"]\nfiller = []\n",
        )
        .expect("repo config writes");

        let loaded =
            serial_in_dir(&dir, &[], || load(None, &[], &[], true)).expect("gate load succeeds");
        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["Repotool".to_string()]
        );
        assert_eq!(loaded.config.writing.filler.len(), DEFAULT_FILLER.len());
    }

    /// The exact case the adversarial review proved: a config file that
    /// turns `bare-reference` off must not reach a gate run.
    #[test]
    fn gate_ignores_a_file_level_override() {
        let dir = TempDir::new("osf-config-test-gate-levels");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing.levels]\nbare-reference = \"off\"\n").expect("file writes");
        let loaded = serial(&[], || load(Some(&path), &[], &[], true)).expect("gate load succeeds");
        assert!(
            !loaded.config.writing.levels.contains_key("bare-reference"),
            "{:?}",
            loaded.config.writing.levels
        );
    }

    /// The known-name list and the word lists must fall back to the
    /// compiled defaults too, the same as `exclude` already did.
    #[test]
    fn gate_ignores_known_names_and_word_lists_from_a_file() {
        let dir = TempDir::new("osf-config-test-gate-lists");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[writing]\nknown_names = [\"Vale\"]\nfiller = []\n")
            .expect("file writes");
        let loaded = serial(&[], || load(Some(&path), &[], &[], true)).expect("gate load succeeds");
        assert_eq!(loaded.config.writing.known_names, Vec::<String>::new());
        assert_eq!(loaded.config.writing.filler.len(), DEFAULT_FILLER.len());
    }

    /// Recursively changes every leaf value in a TOML tree. A config file
    /// built from this poisons every field the compiled defaults hold a
    /// value for, including one added to `Config` or `WritingConfig` after
    /// this test was written, with nothing here naming that field by hand.
    fn poison(value: &toml::Value) -> toml::Value {
        match value {
            toml::Value::String(s) => toml::Value::String(format!("{s}-poisoned")),
            toml::Value::Integer(n) => toml::Value::Integer(n + 999),
            toml::Value::Float(f) => toml::Value::Float(f + 999.0),
            toml::Value::Boolean(b) => toml::Value::Boolean(!b),
            toml::Value::Datetime(d) => toml::Value::Datetime(*d),
            toml::Value::Array(items) => {
                let mut out: Vec<toml::Value> = items.iter().map(poison).collect();
                out.push(toml::Value::String("poison-extra".to_string()));
                toml::Value::Array(out)
            }
            toml::Value::Table(table) => {
                let mut out = toml::value::Table::new();
                for (k, v) in table {
                    out.insert(k.clone(), poison(v));
                }
                toml::Value::Table(out)
            }
        }
    }

    /// The generic form of the two tests above: a gate run must return
    /// exactly the compiled defaults no matter what a file, the
    /// environment, or a flag sets, field by field, with no list of fields
    /// in this test to fall out of date. A future field the gate forgets
    /// to reset would fail this test the day it is given a compiled
    /// default other than its own zero value, without anyone updating
    /// this test to know about it.
    ///
    /// `must_explain_names` is carved out of the final comparison because
    /// [`gate_loaded`] reads it from the file. This proves that carve-out
    /// reads exactly the file's value and nothing the environment or a flag
    /// set; the compiled gate policy still disables `undefined-name`.
    #[test]
    fn gate_config_matches_compiled_defaults_even_from_a_maximally_poisoned_source() {
        let defaults_tree =
            osf_lint_core::to_value(&Config::default()).expect("defaults serialise");
        let mut poisoned = poison(&defaults_tree);
        // The compiled defaults hold these empty, so poisoning the tree
        // above touches nothing for them; set them by hand here so this
        // one file also proves a per-rule level and the known-name list
        // cannot reach a gate run either.
        if let Some(writing) = poisoned
            .as_table_mut()
            .and_then(|root| root.get_mut("writing"))
            .and_then(toml::Value::as_table_mut)
        {
            writing.insert(
                "known_names".to_string(),
                toml::Value::Array(vec![toml::Value::String("Poisoned".to_string())]),
            );
            writing.insert(
                "must_explain_names".to_string(),
                toml::Value::Array(vec![toml::Value::String("FileNamed".to_string())]),
            );
            let mut levels = toml::value::Table::new();
            levels.insert(
                "bare-reference".to_string(),
                toml::Value::String("off".to_string()),
            );
            writing.insert("levels".to_string(), toml::Value::Table(levels));
        }
        let text = toml::to_string(&poisoned).expect("poisoned tree renders as TOML");

        let dir = TempDir::new("osf-config-test-gate-poison");
        let path = dir.join("config.toml");
        std::fs::write(&path, &text).expect("poisoned file writes");
        let path_str = path.to_string_lossy().into_owned();

        let flags: Vec<(&[&str], toml::Value)> = vec![
            (&["writing", "max_sentence_words"], toml::Value::Integer(1)),
            (&["writing", "max_numerals"], toml::Value::Integer(1)),
            (&["writing", "short_text_words"], toml::Value::Integer(1)),
        ];
        let extra_exclude = vec!["also-poisoned/**".to_string()];

        let loaded = serial(
            &[
                ("OSF_CONFIG", &path_str),
                ("OSF_WRITING_MAX_SENTENCE_WORDS", "1"),
                ("OSF_WRITING_WARN_SENTENCE_WORDS", "1"),
                ("OSF_WRITING_MAX_NUMERALS", "1"),
                ("OSF_WRITING_SHORT_TEXT_WORDS", "1"),
                ("OSF_WRITING_FILLER", "poisoned"),
                ("OSF_WRITING_CHAT_LOCAL_PHRASES", "poisoned"),
                ("OSF_WRITING_CHAT_LOCAL_LABELS", "poisoned"),
                ("OSF_WRITING_KNOWN_NAMES", "Poisoned"),
                // Proves the exemption reads the file, not the environment:
                // if this leaked through, the assertion below would see it.
                ("OSF_WRITING_MUST_EXPLAIN_NAMES", "EnvNamed"),
                ("OSF_EXCLUDE", "also-poisoned/**"),
            ],
            || load(Some(&path), &flags, &extra_exclude, true),
        )
        .expect("a gate load succeeds even over a poisoned file");

        assert_eq!(
            loaded.config.writing.must_explain_names,
            vec!["FileNamed".to_string()],
            "must_explain_names should read only the file's value"
        );
        let mut without_the_exemption = loaded.config;
        without_the_exemption.writing.must_explain_names = Vec::new();
        assert_eq!(without_the_exemption, Config::default());
    }

    #[test]
    fn the_skill_section_layers_the_same_way_as_writing() {
        let dir = TempDir::new("osf-config-test-skill-section");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[skill]\noverview_max_paragraphs = 1\n").expect("file writes");
        let loaded = serial(&[("OSF_SKILL_OVERVIEW_MAX_WORDS", "40")], || {
            load(Some(&path), &[], &[], false)
        })
        .expect("skill section loads");
        assert_eq!(loaded.config.skill.overview_max_paragraphs, 1);
        assert_eq!(loaded.config.skill.overview_max_words, 40);
        assert_eq!(loaded.config.skill.manual_min_steps, 3);
        assert_eq!(
            loaded.sources.get("skill.overview_max_paragraphs"),
            Some(&Layer::File)
        );
        assert_eq!(
            loaded.sources.get("skill.overview_max_words"),
            Some(&Layer::Env)
        );
    }

    #[test]
    fn an_unknown_skill_key_is_refused() {
        let dir = TempDir::new("osf-config-test-skill-unknown");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[skill]\noverview_max_paragraph = 1\n").expect("file writes");
        let err = serial(&[], || load(Some(&path), &[], &[], false))
            .expect_err("an unknown key is refused");
        assert!(err.to_string().contains("overview_max_paragraph"));
    }

    #[test]
    fn review_config_defaults_when_osf_toml_is_absent() {
        let dir = TempDir::new("osf-config-test-review-defaults");
        let loaded = review_config(&dir).expect("defaults load with no osf.toml");
        assert!((loaded.threshold - DEFAULT_REVIEW_THRESHOLD).abs() < f64::EPSILON);
        assert_eq!(loaded.cost_ceiling, None);
    }

    #[test]
    fn review_config_reads_threshold_and_cost_ceiling() {
        let dir = TempDir::new("osf-config-test-review-fields");
        std::fs::write(
            dir.join("osf.toml"),
            "[review]\nthreshold = 0.85\ncost_ceiling = 2.5\n",
        )
        .expect("osf.toml writes");
        let loaded = review_config(&dir).expect("review config loads");
        assert!((loaded.threshold - 0.85).abs() < f64::EPSILON);
        assert_eq!(loaded.cost_ceiling, Some(2.5));
    }

    #[test]
    fn review_config_reads_hot_paths() {
        let dir = TempDir::new("osf-config-test-review-hot-paths");
        std::fs::write(
            dir.join("osf.toml"),
            "[review]\nhot_paths = [\"src/payments/**\"]\n",
        )
        .expect("osf.toml writes");
        let loaded = review_config(&dir).expect("[review] hot_paths must not be an unknown field");
        assert_eq!(loaded.hot_paths, vec!["src/payments/**".to_string()]);
    }

    #[test]
    fn review_config_defaults_every_timing() {
        let dir = TempDir::new("osf-config-test-review-timing-default");
        let loaded = review_config(&dir).expect("defaults load with no osf.toml");
        assert_eq!(loaded.concurrency, DEFAULT_REVIEW_CONCURRENCY);
        assert_eq!(loaded.concurrency, 8);
        assert_eq!(loaded.timeout_seconds, DEFAULT_REVIEW_TIMEOUT_SECS);
        assert_eq!(loaded.timeout_seconds, 1800);
        assert_eq!(
            loaded.total_timeout_seconds,
            DEFAULT_REVIEW_TOTAL_TIMEOUT_SECS
        );
        assert_eq!(loaded.total_timeout_seconds, 1800);
    }

    #[test]
    fn review_config_reads_a_configured_timeout() {
        let dir = TempDir::new("osf-config-test-review-timeout-configured");
        std::fs::write(dir.join("osf.toml"), "[review]\ntimeout_seconds = 45\n")
            .expect("osf.toml writes");
        let loaded = review_config(&dir).expect("review config loads");
        assert_eq!(loaded.timeout_seconds, 45);
    }

    #[test]
    fn review_config_reads_a_configured_concurrency_and_total_timeout() {
        let dir = TempDir::new("osf-config-test-review-timing-configured");
        std::fs::write(
            dir.join("osf.toml"),
            "[review]\nconcurrency = 3\ntotal_timeout_seconds = 600\n",
        )
        .expect("osf.toml writes");
        let loaded = review_config(&dir).expect("review config loads");
        assert_eq!(loaded.concurrency, 3);
        assert_eq!(loaded.total_timeout_seconds, 600);
    }

    #[test]
    fn review_config_with_no_review_table_still_gives_the_defaults() {
        let dir = TempDir::new("osf-config-test-review-no-table");
        std::fs::write(dir.join("osf.toml"), "[writing]\nmax_sentence_words = 30\n")
            .expect("osf.toml writes");
        let loaded = review_config(&dir).expect("review config loads");
        assert!((loaded.threshold - DEFAULT_REVIEW_THRESHOLD).abs() < f64::EPSILON);
    }

    #[test]
    fn a_threshold_that_is_not_a_number_from_zero_to_one_is_refused() {
        for (label, value) in [
            ("nan", "nan"),
            ("inf", "inf"),
            ("neg-inf", "-inf"),
            ("negative", "-0.1"),
            ("above-one", "1.5"),
        ] {
            let dir = TempDir::new(&format!("osf-config-test-review-threshold-{label}"));
            std::fs::write(
                dir.join("osf.toml"),
                format!("[review]\nthreshold = {value}\n"),
            )
            .expect("osf.toml writes");
            let err = review_config(&dir).expect_err("a bad threshold is refused");
            assert!(
                err.to_string()
                    .contains("threshold must be a number from 0 to 1"),
                "{label}: {err}"
            );
        }
        for value in ["0.0", "0.7", "1.0"] {
            let dir = TempDir::new(&format!("osf-config-test-review-threshold-ok-{value}"));
            std::fs::write(
                dir.join("osf.toml"),
                format!("[review]\nthreshold = {value}\n"),
            )
            .expect("osf.toml writes");
            assert!(review_config(&dir).is_ok(), "{value}");
        }
    }

    #[test]
    fn a_cost_ceiling_that_is_not_finite_or_is_negative_is_refused() {
        for (label, value) in [("nan", "nan"), ("inf", "inf"), ("negative", "-2.0")] {
            let dir = TempDir::new(&format!("osf-config-test-review-ceiling-{label}"));
            std::fs::write(
                dir.join("osf.toml"),
                format!("[review]\ncost_ceiling = {value}\n"),
            )
            .expect("osf.toml writes");
            let err = review_config(&dir).expect_err("a bad ceiling is refused");
            assert!(
                err.to_string()
                    .contains("cost_ceiling must be a finite number"),
                "{label}: {err}"
            );
        }
    }

    #[test]
    fn a_timeout_above_the_ceiling_is_refused_naming_the_setting() {
        for key in ["timeout_seconds", "total_timeout_seconds"] {
            for value in ["86401", "9223372036854775807"] {
                let dir = TempDir::new(&format!("osf-config-test-review-ceiling-{key}-{value}"));
                std::fs::write(dir.join("osf.toml"), format!("[review]\n{key} = {value}\n"))
                    .expect("osf.toml writes");
                let err = review_config(&dir).expect_err("a timeout above the ceiling is refused");
                let message = err.to_string();
                assert!(message.contains(key), "{key} {value}: {message}");
                assert!(message.contains("86400"), "{key} {value}: {message}");
            }
        }
    }

    #[test]
    fn a_timeout_at_the_ceiling_is_accepted() {
        let timeout_dir = TempDir::new("osf-config-test-review-ceiling-ok-timeout");
        std::fs::write(
            timeout_dir.join("osf.toml"),
            "[review]\ntimeout_seconds = 86400\n",
        )
        .expect("osf.toml writes");
        assert_eq!(
            review_config(&timeout_dir)
                .expect("86400 loads")
                .timeout_seconds,
            86400
        );

        let total_dir = TempDir::new("osf-config-test-review-ceiling-ok-total");
        std::fs::write(
            total_dir.join("osf.toml"),
            "[review]\ntotal_timeout_seconds = 86400\n",
        )
        .expect("osf.toml writes");
        assert_eq!(
            review_config(&total_dir)
                .expect("86400 loads")
                .total_timeout_seconds,
            86400
        );
    }

    #[test]
    fn a_malformed_review_table_is_refused_naming_the_field() {
        let dir = TempDir::new("osf-config-test-review-malformed-type");
        std::fs::write(dir.join("osf.toml"), "[review]\nthreshold = \"high\"\n")
            .expect("osf.toml writes");
        let err = review_config(&dir).expect_err("a string threshold is refused");
        assert!(err.to_string().contains("threshold"), "{err}");
    }

    #[test]
    fn a_zero_review_timing_is_refused_naming_the_setting() {
        for key in [
            "concurrency",
            "timeout_seconds",
            "total_timeout_seconds",
            "in_sandbox_rounds",
            "could_not_run_rounds",
        ] {
            let dir = TempDir::new(&format!("osf-config-test-review-zero-{key}"));
            std::fs::write(dir.join("osf.toml"), format!("[review]\n{key} = 0\n"))
                .expect("osf.toml writes");
            let err = review_config(&dir).expect_err("a zero timing is refused");
            let message = err.to_string();
            assert!(message.contains(key), "{message}");
            assert!(message.contains("greater than zero"), "{message}");
        }
    }

    #[test]
    fn configured_review_round_limits_load() {
        let dir = TempDir::new("osf-config-test-review-rounds");
        std::fs::write(
            dir.join("osf.toml"),
            "[review]\nin_sandbox_rounds = 5\ncould_not_run_rounds = 2\n",
        )
        .expect("osf.toml writes");
        let config = review_config(&dir).expect("the values load");
        assert_eq!(config.in_sandbox_rounds, 5);
        assert_eq!(config.could_not_run_rounds, 2);
    }

    #[test]
    fn a_wrongly_typed_review_timing_is_refused_naming_the_setting() {
        for key in [
            "concurrency",
            "timeout_seconds",
            "total_timeout_seconds",
            "in_sandbox_rounds",
            "could_not_run_rounds",
        ] {
            for (label, value) in [
                ("string", "\"many\""),
                ("negative", "-1"),
                ("fraction", "1.5"),
            ] {
                let dir = TempDir::new(&format!("osf-config-test-review-type-{key}-{label}"));
                std::fs::write(dir.join("osf.toml"), format!("[review]\n{key} = {value}\n"))
                    .expect("osf.toml writes");
                let err = review_config(&dir).expect_err("a wrong type is refused");
                assert!(err.to_string().contains(key), "{label} {key}: {err}");
            }
        }
    }

    #[test]
    fn an_unknown_review_field_is_refused() {
        let dir = TempDir::new("osf-config-test-review-unknown-field");
        std::fs::write(dir.join("osf.toml"), "[review]\nthreshhold = 0.9\n")
            .expect("osf.toml writes");
        let err = review_config(&dir).expect_err("an unknown key is refused");
        assert!(err.to_string().contains("threshhold"), "{err}");
    }

    /// `[review]` and `[agents]` are this same `osf.toml`. The two tables are
    /// read separately by `review_config` and `agents_config`, and this
    /// module's own `Config` does not read them. A repository that selects
    /// reviewers this way must still load its `[writing]`, `[scan]`, and
    /// `[skill]` settings, the same as one with neither table.
    #[test]
    fn the_review_and_agents_tables_do_not_stop_the_rest_of_the_file_loading() {
        let dir = TempDir::new("osf-config-test-review-alongside-writing");
        let path = dir.join("osf.toml");
        std::fs::write(
            &path,
            "[writing]\nmax_sentence_words = 30\n\n\
             [review]\n\n\
             [agents]\n\
             reviewers = [\"codex\"]\n",
        )
        .expect("osf.toml writes");
        let loaded =
            serial(&[], || load(Some(&path), &[], &[], false)).expect("file with [review] loads");
        assert_eq!(loaded.config.writing.max_sentence_words, 30);
    }

    #[test]
    fn agents_config_defaults_when_osf_toml_is_absent_or_has_no_agents_table() {
        let dir = TempDir::new("osf-config-test-agents-defaults");
        let loaded = agents_config(&dir).expect("defaults load with no osf.toml");
        assert!(loaded.enabled.is_none() && loaded.builder.is_none());
        assert!(loaded.reviewers.is_empty() && loaded.models.is_empty());
        std::fs::write(dir.join("osf.toml"), "[writing]\nmax_numerals = 3\n").expect("writes");
        assert_eq!(
            agents_config(&dir).expect("loads").reviewers,
            Vec::<String>::new()
        );
    }

    #[test]
    fn agents_config_reads_every_field() {
        let dir = TempDir::new("osf-config-test-agents-fields");
        std::fs::write(
            dir.join("osf.toml"),
            "[agents]\nenabled = [\"dsh\", \"codex\"]\nbuilder = \"dsh\"\nreviewers = [\"codex\"]\n\n[agents.models]\ncodex = \"o4-mini\"\n",
        )
        .expect("osf.toml writes");
        let loaded = agents_config(&dir).expect("agents config loads");
        assert_eq!(
            loaded.enabled,
            Some(vec!["dsh".to_string(), "codex".to_string()])
        );
        assert_eq!(loaded.builder.as_deref(), Some("dsh"));
        assert_eq!(loaded.reviewers, vec!["codex".to_string()]);
        assert_eq!(
            loaded.models.get("codex").map(String::as_str),
            Some("o4-mini")
        );
    }

    #[test]
    fn an_unknown_agents_field_is_refused() {
        let dir = TempDir::new("osf-config-test-agents-unknown-field");
        std::fs::write(dir.join("osf.toml"), "[agents]\nreviewer = [\"codex\"]\n")
            .expect("osf.toml writes");
        let err = agents_config(&dir).expect_err("an unknown key is refused");
        assert!(err.to_string().contains("reviewer"), "{err}");
    }

    #[test]
    fn adoption_mode_is_unset_when_osf_toml_is_absent_or_names_none() {
        let dir = TempDir::new("osf-config-test-adoption-unset");
        assert_eq!(adoption_mode(&dir).expect("no file loads"), None);
        std::fs::write(dir.join("osf.toml"), "[writing]\nmax_numerals = 3\n").expect("writes");
        assert_eq!(adoption_mode(&dir).expect("loads"), None);
    }

    #[test]
    fn adoption_mode_reads_the_private_factory_repo_value() {
        let dir = TempDir::new("osf-config-test-adoption-value");
        std::fs::write(
            dir.join("osf.toml"),
            "adoption_mode = \"private-factory-repo\"\n",
        )
        .expect("osf.toml writes");
        assert_eq!(
            adoption_mode(&dir).expect("loads"),
            Some(AdoptionMode::PrivateFactoryRepo)
        );
    }

    #[test]
    fn an_unsupported_adoption_mode_is_refused_naming_the_key_and_the_values() {
        let dir = TempDir::new("osf-config-test-adoption-bad");
        std::fs::write(dir.join("osf.toml"), "adoption_mode = \"vendored\"\n")
            .expect("osf.toml writes");
        let err = adoption_mode(&dir).expect_err("an unsupported value is refused");
        let text = err.to_string();
        assert!(text.contains("adoption_mode"), "{text}");
        assert!(text.contains("private-factory-repo"), "{text}");
        assert!(text.contains("vendored"), "{text}");
    }

    #[test]
    fn a_non_string_adoption_mode_is_refused_naming_the_key_and_the_values() {
        for (n, literal) in ["5", "[\"private-factory-repo\"]", "{ mode = 1 }"]
            .into_iter()
            .enumerate()
        {
            let dir = TempDir::new(&format!("osf-config-test-adoption-type-{n}"));
            std::fs::write(dir.join("osf.toml"), format!("adoption_mode = {literal}\n"))
                .expect("osf.toml writes");
            let err = adoption_mode(&dir).expect_err("a non-string value is refused");
            let text = err.to_string();
            assert!(text.contains("adoption_mode is "), "{literal}: {text}");
            assert!(text.contains("not supported"), "{literal}: {text}");
            assert!(
                text.contains("supported values: private-factory-repo"),
                "{literal}: {text}"
            );
        }
    }

    #[test]
    fn require_adoption_mode_refuses_a_command_whose_modes_do_not_include_the_configured_one() {
        let dir = TempDir::new("osf-config-test-adoption-require");
        std::fs::write(
            dir.join("osf.toml"),
            "adoption_mode = \"private-factory-repo\"\n",
        )
        .expect("osf.toml writes");
        assert_eq!(
            require_adoption_mode(&dir, "osf demo", &[AdoptionMode::PrivateFactoryRepo])
                .expect("supported"),
            AdoptionMode::PrivateFactoryRepo
        );
        let err = require_adoption_mode(&dir, "osf demo", &[]).expect_err("unsupported");
        assert_eq!(
            err.to_string(),
            "osf demo needs adoption_mode set to one of: ; found private-factory-repo"
        );
        let unset = TempDir::new("osf-config-test-adoption-require-unset");
        let err = require_adoption_mode(&unset, "osf demo", &[AdoptionMode::PrivateFactoryRepo])
            .expect_err("unset is refused");
        assert_eq!(
            err.to_string(),
            "osf demo needs adoption_mode set to one of: private-factory-repo; found no value"
        );
    }

    #[test]
    fn the_layered_load_ignores_the_adoption_mode_key() {
        let dir = TempDir::new("osf-config-test-adoption-layered");
        let file = dir.join("osf.toml");
        std::fs::write(&file, "adoption_mode = \"private-factory-repo\"\n")
            .expect("osf.toml writes");
        serial(&[], || {
            load(Some(&file), &[], &[], false).expect("the key does not trip the layered load");
        });
    }

    #[test]
    fn an_unreadable_osf_toml_is_an_error_not_an_unset_mode() {
        let dir = TempDir::new("osf-config-test-adoption-unreadable");
        std::fs::write(dir.join("osf.toml"), [0xff, 0xfe, 0xfd]).expect("osf.toml writes");
        let err = adoption_mode(&dir).expect_err("invalid UTF-8 is not an absent file");
        assert!(err.to_string().contains("osf.toml"), "{err}");
    }

    #[test]
    fn the_layered_load_refuses_an_unsupported_adoption_mode() {
        let dir = TempDir::new("osf-config-test-adoption-layered-bad");
        let file = dir.join("osf.toml");
        std::fs::write(&file, "adoption_mode = \"vendored\"\n").expect("osf.toml writes");
        serial(&[], || {
            let err = load(Some(&file), &[], &[], false).expect_err("refused");
            let text = err.to_string();
            assert!(text.contains("adoption_mode"), "{text}");
            assert!(text.contains("private-factory-repo"), "{text}");
        });
    }

    #[test]
    fn review_config_refuses_an_unsupported_adoption_mode() {
        let dir = TempDir::new("osf-config-test-review-adoption-bad");
        std::fs::write(dir.join("osf.toml"), "adoption_mode = \"vendored\"\n")
            .expect("osf.toml writes");
        let err = review_config(&dir).expect_err("refused");
        let text = err.to_string();
        assert!(text.contains("adoption_mode"), "{text}");
        assert!(text.contains("private-factory-repo"), "{text}");
    }

    #[test]
    fn agents_config_refuses_an_unsupported_adoption_mode() {
        let dir = TempDir::new("osf-config-test-agents-adoption-bad");
        std::fs::write(dir.join("osf.toml"), "adoption_mode = \"vendored\"\n")
            .expect("osf.toml writes");
        let err = agents_config(&dir).expect_err("refused");
        assert!(err.to_string().contains("adoption_mode"), "{err}");
    }

    #[test]
    fn work_tracker_config_reads_the_owner_project_and_status_field() {
        let dir = TempDir::new("osf-config-work-tracker");
        std::fs::write(
            dir.join("osf.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 7\n",
        )
        .expect("osf.toml writes");
        let loaded = work_tracker_config(&dir)
            .expect("work tracker config loads")
            .expect("a table");
        assert_eq!(loaded.owner, "open-software-factory");
        assert_eq!(loaded.project_number, 7);
        assert_eq!(loaded.status_field, "Status");
        assert_eq!(loaded.skip_status, "Done");
        std::fs::write(
            dir.join("osf.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 7\nstatus_field = \"Workflow\"\nskip_status = \"\"\n",
        )
        .expect("osf.toml writes");
        let loaded = work_tracker_config(&dir).expect("loads").expect("a table");
        assert_eq!(loaded.status_field, "Workflow");
        assert_eq!(loaded.skip_status, "");
    }

    #[test]
    fn work_tracker_config_reads_the_dedicated_file() {
        let dir = TempDir::new("osf-config-work-tracker-dedicated");
        std::fs::write(
            dir.join("work_tracker.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 9\n",
        )
        .expect("work_tracker.toml writes");
        let loaded = work_tracker_config(&dir)
            .expect("work tracker config loads")
            .expect("a table");
        assert_eq!(loaded.owner, "open-software-factory");
        assert_eq!(loaded.project_number, 9);
    }

    #[test]
    fn the_dedicated_work_tracker_file_wins_over_osf_toml() {
        let dir = TempDir::new("osf-config-work-tracker-both");
        std::fs::write(
            dir.join("osf.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 7\n",
        )
        .expect("osf.toml writes");
        std::fs::write(
            dir.join("work_tracker.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 9\n",
        )
        .expect("work_tracker.toml writes");
        let loaded = work_tracker_config(&dir)
            .expect("work tracker config loads")
            .expect("a table");
        assert_eq!(loaded.project_number, 9);
    }

    #[test]
    fn an_empty_dedicated_file_falls_back_to_osf_toml() {
        let dir = TempDir::new("osf-config-work-tracker-empty");
        std::fs::write(
            dir.join("osf.toml"),
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 7\n",
        )
        .expect("osf.toml writes");
        std::fs::write(dir.join("work_tracker.toml"), "[other]\nkey = 1\n")
            .expect("work_tracker.toml writes");
        let loaded = work_tracker_config(&dir)
            .expect("work tracker config loads")
            .expect("the osf.toml table");
        assert_eq!(loaded.project_number, 7);
    }

    #[test]
    fn a_work_tracker_table_does_not_trip_the_general_config() {
        let dir = TempDir::new("osf-config-work-tracker-general");
        let path = dir.join("osf.toml");
        std::fs::write(
            &path,
            "[work_tracker]\nowner = \"open-software-factory\"\nproject_number = 7\n",
        )
        .expect("osf.toml writes");
        let loaded = serial_in_dir(&dir, &[], || load(Some(&path), &[], &[], false))
            .expect("general config loads");
        assert!(loaded.file.is_some());
    }

    #[test]
    fn work_tracker_config_is_none_without_the_table() {
        let dir = TempDir::new("osf-config-work-tracker-absent");
        assert!(work_tracker_config(&dir).expect("no table").is_none());
    }

    #[test]
    fn an_unknown_work_tracker_field_is_refused() {
        let dir = TempDir::new("osf-config-work-tracker-unknown");
        std::fs::write(
            dir.join("osf.toml"),
            "[work_tracker]\nowner = \"x\"\nproject_number = 1\nstatus = \"Done\"\n",
        )
        .expect("osf.toml writes");
        let err = work_tracker_config(&dir).expect_err("an unknown key is refused");
        assert!(err.to_string().contains("status"), "{err}");
    }

    #[test]
    fn an_unknown_agents_launch_field_is_refused() {
        let dir = TempDir::new("osf-config-test-launch-unknown-field");
        std::fs::write(
            dir.join("osf.toml"),
            "[agents.launch.codex]\ncommand = [\"x\"]\ntypo = true\n",
        )
        .expect("osf.toml writes");
        let err = agents_config(&dir).expect_err("an unknown launch key is refused");
        assert!(err.to_string().contains("typo"), "{err}");
    }
}
