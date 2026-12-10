//! Single-binary offline integration test suite for `gitrust-core`.
//!
//! Consolidating all domain integration suites into one Cargo test target eliminates duplicate
//! linking overhead while organizing coverage across clear domain modules.

#![allow(unknown_lints, clippy::assert_is_empty)]

mod commit_change_actions;
mod common;
mod core_edge_cases;
mod diff_block_apply;
mod diff_stress;
mod git_workflows;
mod offline_suite;
mod perf_budgets;
mod rebase_persistence;
mod registry_and_runtime;
mod remote_and_upstream_ops;
mod stash_obstructions;
mod sync_recovery;
mod syntax_and_markdown;
mod windows_edge_cases;
mod worktree_and_repo_ops;
