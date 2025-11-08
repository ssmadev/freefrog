//! Shared types and utilities used across FreeFrog GEO crates.

pub mod error;

pub use error::FreeFrogError;

pub type Result<T> = std::result::Result<T, FreeFrogError>;
