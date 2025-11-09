//! Shared types and utilities used across FreeFrog GEO crates.

pub mod error;
pub mod progress;

pub use error::FreeFrogError;
pub use progress::{drain as drain_progress_logs, push as push_progress_log};

pub type Result<T> = std::result::Result<T, FreeFrogError>;
