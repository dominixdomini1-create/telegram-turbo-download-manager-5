//! Telegram Turbo Download Manager — Unified Core Engine.
//! Built on Candidate C's `turbo-engine` foundation with:
//! - Fixed `DownloadQueue` cancel-on-paused and concurrent-resume safety
//! - Streaming SHA-256 finalization (`hash.rs`, O(1) memory for 10+ GB files)
//! - Windows DPAPI session vault (`vault.rs`, zero hardcoded encryption keys)
//! - Fixed secret redaction (`redact.rs`, fixed from Candidate B's SEC-B01)
//! - Real Telegram MTProto client & `GrammersChunkSource` (`telegram.rs`, MIT/Apache-2.0)

pub mod adaptive;
pub mod auth;
pub mod chunk;
pub mod dc;
pub mod engine;
pub mod error;
pub mod export;
pub mod flood;
pub mod hash;
pub mod ipc;
pub mod links;
pub mod manifest;
pub mod metrics;
pub mod mock;
pub mod partfile;
pub mod queue;
pub mod redact;
pub mod sanitize;
pub mod source;
pub mod telegram;
pub mod vault;

pub use engine::{Download, Engine, EngineConfig, JobSpec, Outcome, Progress, Report, RunState};
pub use error::EngineError;
pub use source::{ChunkRequest, ChunkSource, FetchError};
