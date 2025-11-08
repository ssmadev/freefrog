//! Data ingestion layer: CSV readers and project metadata loaders.

pub mod project;

pub use project::{
    create_project,
    load_project,
    Project,
    ProjectData,
    ProjectMetadata,
    ProjectNode,
    ProjectNodeKind,
};
