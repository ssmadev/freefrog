use bevy::math::primitives::Cuboid;
use bevy::prelude::*;

mod camera;
mod topography;

pub use camera::{
    CameraController, CameraControllerPlugin, MainCamera, MouseControlSettings, OrbitCameraTarget,
    SunLight, SunLightSettings, ViewportRect,
};
pub use topography::spawn_topography;

#[derive(Resource, Clone)]
pub struct GridSettings {
    pub center: Vec3,
    pub plane_y: f32,
    pub spacing: f32,
    pub extent: f32,
    pub enabled: bool,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            center: Vec3::ZERO,
            plane_y: 0.0,
            spacing: 10.0,
            extent: 500.0,
            enabled: false,
        }
    }
}

pub fn register(app: &mut App) {
    app.insert_resource(SunLightSettings::default());
    app.insert_resource(MouseControlSettings::default());
    app.insert_resource(OrbitCameraTarget::default());
    app.insert_resource(ViewportRect::default());
    app.insert_resource(GridSettings::default());
    app.add_plugins(CameraControllerPlugin);
    app.add_systems(Startup, setup_environment);
    app.add_systems(Update, (draw_ground_grid, apply_sun_light_settings));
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

fn draw_ground_grid(settings: Res<GridSettings>, mut gizmos: Gizmos) {
    if !settings.enabled || settings.spacing <= 0.0 || settings.extent <= 0.0 {
        return;
    }

    let half_lines = (settings.extent / settings.spacing).ceil() as i32;
    if half_lines <= 0 {
        return;
    }

    let primary_color = Color::srgb(0.22, 0.24, 0.28);
    let emphasised_color = Color::srgb(0.38, 0.40, 0.45);

    for i in -half_lines..=half_lines {
        let offset = i as f32 * settings.spacing;
        let color = if i % 5 == 0 {
            emphasised_color
        } else {
            primary_color
        };
        gizmos.line(
            Vec3::new(
                settings.center.x + offset,
                settings.plane_y,
                settings.center.z - settings.extent,
            ),
            Vec3::new(
                settings.center.x + offset,
                settings.plane_y,
                settings.center.z + settings.extent,
            ),
            color,
        );
        gizmos.line(
            Vec3::new(
                settings.center.x - settings.extent,
                settings.plane_y,
                settings.center.z + offset,
            ),
            Vec3::new(
                settings.center.x + settings.extent,
                settings.plane_y,
                settings.center.z + offset,
            ),
            color,
        );
    }
}

fn apply_sun_light_settings(
    settings: Res<SunLightSettings>,
    mut query: Query<(&mut DirectionalLight, &mut Transform), With<SunLight>>,
) {
    if !settings.is_changed() {
        return;
    }

    let yaw = settings.yaw_deg.to_radians();
    let pitch = settings.pitch_deg.to_radians();
    let rotation = Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0);
    let direction = rotation * -Vec3::Z;
    let distance = 80.0;

    for (mut light, mut transform) in query.iter_mut() {
        light.illuminance = settings.intensity;
        transform.rotation = rotation;
        transform.translation = -direction.normalize_or_zero() * distance;
    }
}
