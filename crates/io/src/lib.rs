//! Data ingestion layer: CSV readers and project metadata loaders.

pub mod project;
pub mod terrain;

pub use project::{
    create_project, create_project_checkpoint, load_project, Project, ProjectData, ProjectMetadata,
    ProjectNode, ProjectNodeKind,
};
pub use terrain::{generate_satellite_imagery, remove_topography, TopographyData};
