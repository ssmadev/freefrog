use bevy::math::primitives::Cuboid;
use bevy::prelude::*;

mod camera;
mod topography;

pub use camera::{CameraController, CameraControllerPlugin};
pub use topography::spawn_topography;

pub fn register(app: &mut App) {
    app.add_plugins(CameraControllerPlugin);
    app.add_systems(Startup, setup_environment);
}

fn setup_environment(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn(PointLightBundle {
        point_light: PointLight {
            intensity: 1600.0,
            range: 50.0,
            shadows_enabled: true,
            ..default()
        },
        transform: Transform::from_xyz(8.0, 12.0, 8.0),
        ..default()
    });

    commands.spawn(PbrBundle {
        mesh: meshes.add(Mesh::from(Cuboid::from_size(Vec3::new(50.0, 0.05, 50.0)))),
        material: materials.add(StandardMaterial {
            base_color: Color::srgb(0.18, 0.18, 0.2),
            perceptual_roughness: 0.9,
            ..default()
        }),
        transform: Transform::from_xyz(0.0, -0.025, 0.0),
        ..default()
    });
}
