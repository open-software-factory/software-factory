//! The builder seam for PR Doctor's write path.
//!
//! A repair round selects the builder from the one agent list through
//! `agents::selection` on the repository's `osf.toml`, gives it one prompt in
//! the pull request's head worktree, and captures what it returned. The real
//! implementation runs the selected agent's own headless command through
//! the same process launcher a reviewer uses, with write access and with no
//! code-host token or app private key in its environment. Tests supply a
//! fake `Builder` and start no process.

use crate::agents::{LaunchTemplate, Selection};
use crate::reviewers::{self, Reviewer, SchemaArg, Switches};
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long one builder run may take before its process tree is stopped.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1800);

/// The forge identity of the builder app whose token performs the push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuilderIdentity {
    /// The app's bot login, such as `example-builder[bot]`.
    pub login: String,
    /// The commit author name set in the worktree, the same bot login.
    pub name: String,
    /// The bot's noreply address, `<id>+<login>@users.noreply.github.com`.
    pub email: String,
}

impl BuilderIdentity {
    /// The identity for a bot account with `id` and `login`.
    ///
    /// # Errors
    /// Returns an error when `login` does not name a bot account.
    pub fn for_bot(id: u64, login: &str) -> Result<Self, String> {
        let login = login.trim();
        if login.is_empty() || !login.ends_with("[bot]") {
            return Err(format!(
                "the supplied token resolves to '{login}', which is not a bot identity"
            ));
        }
        Ok(Self {
            login: login.to_string(),
            name: login.to_string(),
            email: format!("{id}+{login}@users.noreply.github.com"),
        })
    }
}

/// One task for the builder: the prompt, the head worktree and the blockers
/// the plan named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuilderRequest {
    pub round: u32,
    pub prompt: String,
    pub worktree: PathBuf,
    pub blockers: Vec<String>,
}

/// What the builder run reported back, as far as the selected agent reports
/// it. `session_id` and the cost fields are present only when the agent's
/// output carries them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuilderResult {
    pub session_id: Option<String>,
    pub final_message: String,
    pub cost_usd_micros: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// A builder run failed to start or finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuilderError(String);

impl BuilderError {
    /// Wraps the reason the builder could not run.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for BuilderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BuilderError {}

/// The seam between PR Doctor and a coding agent that repairs a pull
/// request.
pub trait Builder {
    /// The selected agent's name.
    fn name(&self) -> &str;
    /// The model pinned for it in `osf.toml`, when one is pinned.
    fn model(&self) -> Option<&str>;
    /// Runs the builder in `request.worktree`.
    ///
    /// # Errors
    /// Returns an error when the agent cannot start, exits non-zero, or runs
    /// past its time.
    fn run(&self, request: &BuilderRequest) -> Result<BuilderResult, BuilderError>;
}

/// The real builder: the configured agent from `osf.toml`, started through
/// its own command.
pub struct AgentBuilder {
    name: String,
    model: Option<String>,
    reviewer: Reviewer,
    timeout: Duration,
}

impl AgentBuilder {
    /// Builds the builder from a resolved `[agents]` selection.
    #[must_use]
    pub fn from_selection(selection: &Selection) -> Self {
        let agent = selection.builder;
        let model = selection.model(agent).map(str::to_string);
        let template = selection.launch(agent);
        let reviewer = reviewer_for(agent, model.as_deref(), template);
        Self {
            name: agent.name.to_string(),
            model,
            reviewer,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Builds the builder from `<root>/osf.toml` through `agents::selection`.
    ///
    /// # Errors
    /// Returns an error when the agents table cannot be read or resolved.
    pub fn from_root(root: &Path) -> Result<Self, String> {
        let selection = crate::agents::selection(root)?;
        Ok(Self::from_selection(&selection))
    }

    /// Replaces the builder timeout, for tests and explicit callers.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Builder for AgentBuilder {
    fn name(&self) -> &str {
        &self.name
    }

    fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    fn run(&self, request: &BuilderRequest) -> Result<BuilderResult, BuilderError> {
        let output = reviewers::run_write_agent(
            &self.reviewer,
            &request.prompt,
            &request.worktree,
            self.timeout,
        )
        .map_err(BuilderError::new)?;
        let parsed = parse_agent_output(&output);
        Ok(BuilderResult {
            session_id: parsed.session_id,
            final_message: output,
            cost_usd_micros: parsed.cost_usd_micros,
            input_tokens: parsed.input_tokens,
            output_tokens: parsed.output_tokens,
        })
    }
}

/// The fields of a headless agent's command this builder needs, taken from
/// the one agent list. A builder is an agent that writes, so it carries the
/// provider credential and login paths from its agent entry, and no
/// read-only switch or clean-copy switch.
fn reviewer_for(
    agent: &crate::agents::Agent,
    model: Option<&str>,
    template: Option<&LaunchTemplate>,
) -> Reviewer {
    let review = agent.review.as_ref();
    let owned = |items: &[&str]| items.iter().map(ToString::to_string).collect();
    Reviewer {
        name: agent.name.to_string(),
        family: crate::builder::UNKNOWN.to_string(),
        family_error: None,
        command: template.map_or_else(|| owned(agent.command), |template| template.command.clone()),
        env: template
            .map(|template| template.env.clone())
            .unwrap_or_default(),
        read_only: None,
        clean_copy: Switches {
            args: &[],
            env: &[],
        },
        schema_flag: None,
        schema_as: SchemaArg::Path,
        answer_pointer: String::new(),
        model: model.map(str::to_string),
        model_flag: review.and_then(|r| r.model_flag.map(str::to_string)),
        credential_env: review.map_or_else(Vec::new, |r| owned(r.credential_env)),
        login_paths: review.map_or_else(Vec::new, |r| owned(r.login_paths)),
        review_dir: None,
        templated: template.is_some(),
    }
}

/// What the best-effort parser found in a builder's output.
#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedOutput {
    session_id: Option<String>,
    cost_usd_micros: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

/// Reads the session identifier, cost and token counts when the agent's
/// standard output is a JSON object carrying them. Another shape leaves the
/// fields unset; the final message is always the raw output.
fn parse_agent_output(text: &str) -> ParsedOutput {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return ParsedOutput::default();
    };
    let Some(obj) = value.as_object() else {
        return ParsedOutput::default();
    };
    let string_at = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|key| obj.get(*key).and_then(serde_json::Value::as_str))
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let number_at = |key: &str| obj.get(key).and_then(serde_json::Value::as_f64);
    let usage = obj.get("usage").and_then(serde_json::Value::as_object);
    let usage_u64 = |key: &str| -> Option<u64> {
        usage
            .and_then(|u| u.get(key))
            .and_then(serde_json::Value::as_u64)
            .or_else(|| obj.get(key).and_then(serde_json::Value::as_u64))
    };
    let cost = number_at("cost_usd")
        .or_else(|| number_at("total_cost_usd"))
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
        .map(usd_micros);
    ParsedOutput {
        session_id: string_at(&["session_id", "sessionId", "sessionID"]),
        cost_usd_micros: cost,
        input_tokens: usage_u64("input_tokens"),
        output_tokens: usage_u64("output_tokens"),
    }
}

/// Rounds a finite, non-negative dollar cost to micro-dollars.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // finite, non-negative, rounded to whole micro-dollars
fn usd_micros(cost: f64) -> u64 {
    (cost * 1_000_000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn a_builder_identity_is_a_bot_and_its_noreply_email() {
        let identity = BuilderIdentity::for_bot(42, "example-builder[bot]").expect("a bot");
        assert_eq!(identity.login, "example-builder[bot]");
        assert_eq!(
            identity.email,
            "42+example-builder[bot]@users.noreply.github.com"
        );
        let error = BuilderIdentity::for_bot(42, "a-person").expect_err("not a bot");
        assert!(error.contains("not a bot identity"), "{error}");
    }

    #[test]
    fn the_builder_comes_from_the_configured_agents_selection() {
        for agent in crate::agents::AGENTS {
            let dir = crate::test_support::TempDir::new(&format!(
                "osf-doctor-builder-selection-{}",
                agent.name
            ));
            std::fs::write(
                dir.join("osf.toml"),
                format!(
                    "[agents]\nenabled = [\"{}\"]\nbuilder = \"{}\"\n\n[agents.launch.{}]\ncommand = [\"fake-builder\", \"--write\"]\n",
                    agent.name, agent.name, agent.name
                ),
            )
            .expect("writes the config");
            let builder = AgentBuilder::from_root(&dir).expect("selects the builder");
            assert_eq!(builder.name(), agent.name);
            assert_eq!(builder.model(), None);
            assert_eq!(builder.reviewer.command, vec!["fake-builder", "--write"]);
            assert!(builder.reviewer.read_only.is_none());
        }
    }

    #[test]
    fn the_output_parser_reads_only_fields_the_output_carries() {
        let plain = parse_agent_output("done\n");
        assert_eq!(plain, ParsedOutput::default());
        let json = parse_agent_output(
            &serde_json::json!({
                "session_id": "s-1",
                "cost_usd": 1.25,
                "usage": {"input_tokens": 10, "output_tokens": 20}
            })
            .to_string(),
        );
        assert_eq!(
            json,
            ParsedOutput {
                session_id: Some("s-1".to_string()),
                cost_usd_micros: Some(1_250_000),
                input_tokens: Some(10),
                output_tokens: Some(20),
            }
        );
    }

    #[test]
    fn a_fake_builder_records_the_request() {
        struct Fake {
            requests: Rc<RefCell<Vec<BuilderRequest>>>,
        }
        impl Builder for Fake {
            fn name(&self) -> &'static str {
                "fake"
            }
            fn model(&self) -> Option<&str> {
                Some("fake-model")
            }
            fn run(&self, request: &BuilderRequest) -> Result<BuilderResult, BuilderError> {
                self.requests.borrow_mut().push(request.clone());
                Ok(BuilderResult {
                    session_id: Some("s-1".to_string()),
                    final_message: "done".to_string(),
                    cost_usd_micros: Some(7),
                    input_tokens: Some(1),
                    output_tokens: Some(2),
                })
            }
        }
        let requests = Rc::new(RefCell::new(Vec::new()));
        let builder = Fake {
            requests: Rc::clone(&requests),
        };
        let request = BuilderRequest {
            round: 1,
            prompt: "fix it".to_string(),
            worktree: PathBuf::from("/worktree"),
            blockers: vec!["a blocker".to_string()],
        };
        let result = builder.run(&request).expect("runs");
        assert_eq!(result.session_id.as_deref(), Some("s-1"));
        assert_eq!(requests.borrow().as_slice(), &[request]);
    }
}
