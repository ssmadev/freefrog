//! Shared types and utilities used across the GeoSeek Greenfield workspace.

pub mod branding;
pub mod drilling;
pub mod earthdata;
pub mod error;
pub mod progress;

pub use earthdata::{
    request_login_prompt as request_earthdata_login_prompt,
    take_login_prompt as take_earthdata_login_prompt,
};
pub use drilling::*;
pub use error::FreeFrogError;
pub use progress::{drain as drain_progress_logs, push as push_progress_log};

pub type Result<T> = std::result::Result<T, FreeFrogError>;
