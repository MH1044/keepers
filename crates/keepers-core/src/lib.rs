//! Keepers core: the library that decides everything.
//!
//! Nothing in this crate knows about the terminal or the desktop shell. The CLI and the
//! Tauri host are thin callers. Core code never reads the clock, randomness, the
//! photographer's files or the network directly; they are injected (see [`env`]).

pub mod cache;
pub mod env;
pub mod error;
pub mod export;
pub mod faces;
pub mod group;
pub mod ingest;
pub mod journal;
pub mod logging;
pub mod models;
pub mod paths;
pub mod progress;
pub mod rank;
pub mod score;
pub mod settings;
pub mod view;

/// The crate version, which the CLI and the app report as the product version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
