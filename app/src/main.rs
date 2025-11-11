use anyhow::Result;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, Window, WindowPlugin};
use bevy::winit::WinitWindows;
use bevy_egui::EguiPlugin;
use freefrog_ui::GeoseekUiPlugin;
use shared::branding;
use winit::window::Icon as WinitIcon;

fn main() -> Result<()> {
    freefrog_app::run()
}

mod freefrog_app {
    use super::*;

    pub fn run() -> anyhow::Result<()> {
        let mut app = App::new();
        app.add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: branding::PRODUCT_NAME.into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(EguiPlugin)
        .add_systems(Startup, (setup_camera, set_window_icon))
        .add_systems(Update, exit_on_esc);

        freefrog_viz::register(&mut app);
        app.add_plugins(GeoseekUiPlugin);

        app.run();

        Ok(())
    }

    fn setup_camera(mut commands: Commands, settings: Res<freefrog_viz::SunLightSettings>) {
        let transform = Transform::from_xyz(0.0, 5.0, 12.0).looking_at(Vec3::ZERO, Vec3::Y);
        let controller = freefrog_viz::CameraController::new(Vec3::ZERO, transform.translation);

        commands.spawn((
            Camera3dBundle {
                transform,
                ..default()
            },
            controller,
            freefrog_viz::MainCamera,
        ));

        let yaw = settings.yaw_deg.to_radians();
        let pitch = settings.pitch_deg.to_radians();
        let rotation = Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0);
        let direction = rotation * -Vec3::Z;
        let distance = 80.0;
        commands
            .spawn(DirectionalLightBundle {
                directional_light: DirectionalLight {
                    shadows_enabled: true,
                    illuminance: settings.intensity,
                    ..default()
                },
                transform: Transform {
                    translation: -direction.normalize_or_zero() * distance,
                    rotation,
                    ..default()
                },
                ..default()
            })
            .insert(freefrog_viz::SunLight);
    }

    fn set_window_icon(
        windows: NonSend<WinitWindows>,
        primary_query: Query<Entity, With<PrimaryWindow>>,
    ) {
        let Ok(primary) = primary_query.get_single() else {
            return;
        };

        let Some(window) = windows.get_window(primary) else {
            return;
        };

        let (rgba, width, height) = branding::window_icon_rgba();
        if let Ok(icon) = WinitIcon::from_rgba(rgba.to_vec(), width, height) {
            window.set_window_icon(Some(icon));
        }

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowExtWindows;
            if let Ok(taskbar_icon) = WinitIcon::from_rgba(rgba.to_vec(), width, height) {
                window.set_taskbar_icon(Some(taskbar_icon));
            }
        }
    }

    fn exit_on_esc(keys: Res<ButtonInput<KeyCode>>, mut exit: EventWriter<AppExit>) {
        if keys.just_pressed(KeyCode::Escape) {
            exit.send(AppExit::Success);
        }
    }
}
