//! Rendering and scene management systems.

use bevy::prelude::*;

pub fn register(app: &mut App) {
    app.add_systems(Startup, setup_environment);
}

fn setup_environment(mut commands: Commands) {
    commands.spawn(PointLightBundle {
        point_light: PointLight {
            intensity: 1600.0,
            range: 50.0,
            ..default()
        },
        transform: Transform::from_xyz(8.0, 12.0, 8.0),
        ..default()
    });
}
