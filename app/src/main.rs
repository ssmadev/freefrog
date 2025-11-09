use anyhow::Result;
use bevy::prelude::*;
use bevy_egui::EguiPlugin;
use freefrog_ui::FreeFrogUiPlugin;

fn main() -> Result<()> {
    freefrog_app::run()
}

mod freefrog_app {
    use super::*;

    pub fn run() -> anyhow::Result<()> {
        let mut app = App::new();
        app.add_plugins(DefaultPlugins)
            .add_plugins(EguiPlugin)
            .add_systems(Startup, setup_camera)
            .add_systems(Update, exit_on_esc);

        freefrog_viz::register(&mut app);
        app.add_plugins(FreeFrogUiPlugin);

        app.run();

        Ok(())
    }

    fn setup_camera(mut commands: Commands) {
        let transform = Transform::from_xyz(0.0, 5.0, 12.0).looking_at(Vec3::ZERO, Vec3::Y);
        let controller = freefrog_viz::CameraController::new(Vec3::ZERO, transform.translation);

        commands.spawn((
            Camera3dBundle {
                transform,
                ..default()
            },
            controller,
        ));
        commands.spawn(DirectionalLightBundle {
            directional_light: DirectionalLight {
                shadows_enabled: true,
                illuminance: 4500.0,
                ..default()
            },
            transform: Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, -1.2, 1.0, 0.0)),
            ..default()
        });
    }

    fn exit_on_esc(keys: Res<ButtonInput<KeyCode>>, mut exit: EventWriter<AppExit>) {
        if keys.just_pressed(KeyCode::Escape) {
            exit.send(AppExit::Success);
        }
    }
}
