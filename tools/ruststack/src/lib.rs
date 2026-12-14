//! `ruststack`: knowledge pipeline CLI for Rust-Super-Skills.
//!
//! Modules map to the lifecycle of the knowledge pack:
//! - [`project`] / [`config`]: locate the pack and load the source registry.
//! - [`validate`]: contract checks for sources, skills and adapters.
//! - [`fetch`]: ingest canonical documentation with provenance.
//! - [`index`]: regenerate the agent-facing inventory.
//! - [`install`]: materialize skills for each agent CLI.
//! - [`status`] / [`metrics`] / [`observability`]: monitor, measure, trace.
//! - [`eval`] / [`feedback`]: test and improve the pack.

pub mod ask;
pub mod capabilities;
pub mod cli;
pub mod config;
pub mod eval;
pub mod feedback;
pub mod fetch;
pub mod hook;
pub use ruststack_frontmatter as frontmatter;
pub mod index;
pub mod install;
pub mod lint;
pub mod mcp;
pub mod metrics;
pub mod new_skill;
pub mod notice;
pub mod observability;
pub mod project;
pub mod route;
pub mod scan;
pub mod schema;
pub mod search;
pub mod semantic;
pub mod status;
pub mod symbols;
pub mod validate;
pub mod verify;
pub mod versions;

#[cfg(test)]
mod test_support;
