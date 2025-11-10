use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FreeFrogError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CSV parse error: {0}")]
    Csv(#[from] csv::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("missing required directory: {0}")]
    MissingDirectory(PathBuf),
    #[error("invalid project directory: {0}")]
    InvalidProject(PathBuf),
    #[error("Workspace error: {0}")]
    Other(String),
}
