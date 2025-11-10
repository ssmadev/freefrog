//! Placeholder for implicit modeling algorithms (RBF, voxel grids, marching cubes).

pub struct ModelingConfig {
    pub voxel_size: f32,
    pub cutoff: f32,
}

impl Default for ModelingConfig {
    fn default() -> Self {
        Self {
            voxel_size: 5.0,
            cutoff: 0.5,
        }
    }
}
