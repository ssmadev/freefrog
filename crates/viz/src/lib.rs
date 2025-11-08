//! Rendering and scene management systems.

use bevy::math::primitives::Cuboid;
use bevy::prelude::*;

pub fn register(app: &mut App) {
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
        mesh: meshes.add(Mesh::from(Cuboid::from_size(Vec3::splat(2.0)))),
        material: materials.add(StandardMaterial {
            base_color: Color::srgb(0.2, 0.6, 0.85),
            metallic: 0.1,
            perceptual_roughness: 0.4,
            ..default()
        }),
        transform: Transform::from_xyz(0.0, 1.0, 0.0),
        ..default()
    });

    commands.spawn(PbrBundle {
        mesh: meshes.add(Mesh::from(Cuboid::from_size(Vec3::new(20.0, 0.1, 20.0)))),
        material: materials.add(StandardMaterial {
            base_color: Color::srgb(0.2, 0.2, 0.22),
            perceptual_roughness: 0.8,
            ..default()
        }),
        transform: Transform::from_xyz(0.0, -0.05, 0.0),
        ..default()
    });
}
