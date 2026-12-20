//! Library surface for the `osf` binary: the layered config, the coding-agent
//! hook handlers, every lint, the repository scan, and the verify gate.
//! Split out so an integration test can call the same code the binary
//! runs, instead of shelling out to it.

pub mod adopt;
pub mod agents;
pub mod answer;
pub mod assets;
pub mod builder;
pub mod changeset_risk;
pub mod changeset_tests;
pub mod check;
pub mod checkpoint;
pub mod clean_copy;
pub mod config;
pub mod doctor;
pub mod exclude;
pub mod forge;
pub mod git;
pub use git::{scrub_git_env, scrub_git_env_for_dir};
pub mod failure;
pub mod githooks;
pub mod github;
pub mod github_work_tracker;
pub mod hook;
pub mod jobs;
pub mod journal;
pub mod lenses;
pub mod lints;
pub mod marker;
pub mod moon;
pub mod pr_doctor;
pub mod pr_status;
pub mod pr_tree;
pub mod process;
pub mod quotes;
pub mod reducer;
pub mod repository;
pub mod review;
pub mod review_context;
pub mod review_prompt;
pub mod review_run;
pub mod review_table;
pub mod reviewers;
pub mod scan;
#[cfg(test)]
#[path = "../tests/common/scratch_git.rs"]
mod scratch_git;
pub mod secret_values;
pub mod section;
pub mod symlink;
#[cfg(test)]
mod test_support;
pub mod verify;
pub mod work_item;
pub mod work_tracker;
pub mod work_tracker_command;
