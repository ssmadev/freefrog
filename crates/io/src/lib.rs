//! Data ingestion layer: CSV readers and project metadata loaders.

pub mod project;
pub mod terrain;

pub use project::{
    create_project, load_project, Project, ProjectData, ProjectMetadata, ProjectNode,
    ProjectNodeKind,
};
pub use terrain::{remove_topography, TopographyData};
