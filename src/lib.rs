//! Postil: read a repository, write review notes on lines, send them to a coding agent.
//!
//! The design and its reasons are in `docs/design.md`. In short: this Rust process owns the
//! data and a page in the system webview draws it. The page is compiled into the binary and
//! talks to this process over a private URL scheme. What is built so far is tracked in the
//! design's "Milestones" section.

mod acp;
mod adapters;
mod agents;
mod analysis;
mod anchor;
mod autopilot;
mod child;
mod clone;
mod definitions;
mod dialog;
mod dictation;
mod disk;
mod effort;
mod error;
mod files;
mod folders;
mod github;
mod highlight;
mod hub;
mod kept;
mod lane;
mod layout;
mod limits;
mod memory;
#[cfg(target_os = "macos")]
mod menu;
mod models;
mod notes;
mod panics;
mod plans;
mod profile;
mod recent;
mod redact;
mod repo;
mod report;
mod review;
mod run;
mod sandbox;
mod settings;
mod shell;
mod site;
mod skills;
mod standards;
mod sync;
#[cfg(test)]
mod testing;
mod thread;
mod update;
mod usage;
mod written;

pub use crate::dictation::preflight_bundle;
pub use crate::error::{Error, Record, error_chain};
pub use crate::limits::raise_open_files;
pub use crate::panics::log_panics;
pub use crate::shell::{BenchReport, bench, run};
