use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::prelude::*;

pub struct CameraControllerPlugin;

impl Plugin for CameraControllerPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, camera_controller_system);
    }
}

#[derive(Component)]
pub struct CameraController {
    pub focus: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub mouse_sensitivity: f32,
    pub zoom_sensitivity: f32,
    pub scroll_zoom_speed: f32,
    pub fly_speed: f32,
    pub fast_multiplier: f32,
    pub min_distance: f32,
    pub max_distance: f32,
}

impl CameraController {
    pub fn new(focus: Vec3, position: Vec3) -> Self {
        let offset = position - focus;
        let distance = offset.length().max(0.1);
        let yaw = offset.x.atan2(offset.z);
        let pitch = (offset.y / distance).clamp(-0.999, 0.999).asin();

        Self {
            focus,
            distance,
            yaw,
            pitch,
            mouse_sensitivity: 0.005,
            zoom_sensitivity: 0.1,
            scroll_zoom_speed: 1.0,
            fly_speed: 10.0,
            fast_multiplier: 4.0,
            min_distance: 0.5,
            max_distance: 250.0,
        }
    }
}

impl Default for CameraController {
    fn default() -> Self {
        Self::new(Vec3::ZERO, Vec3::new(0.0, 5.0, 12.0))
    }
}

fn camera_controller_system(
    time: Res<Time>,
    mut mouse_motion_events: EventReader<MouseMotion>,
    mut mouse_wheel_events: EventReader<MouseWheel>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut query: Query<(&mut Transform, &mut CameraController)>,
) {
    if query.is_empty() {
        mouse_motion_events.clear();
        mouse_wheel_events.clear();
        return;
    }

    let mut mouse_delta = Vec2::ZERO;
    for event in mouse_motion_events.read() {
        mouse_delta += event.delta;
    }

    let mut scroll_delta = 0.0f32;
    for event in mouse_wheel_events.read() {
        scroll_delta += event.y as f32;
    }

    let left_held = mouse_buttons.pressed(MouseButton::Left);
    let right_held = mouse_buttons.pressed(MouseButton::Right);

    for (mut transform, mut controller) in query.iter_mut() {
        let mut rotation_changed = false;

        if left_held {
            controller.yaw -= mouse_delta.x * controller.mouse_sensitivity;
            controller.pitch -= mouse_delta.y * controller.mouse_sensitivity;
            rotation_changed = true;
        }

        let (movement_input, movement_active) = movement_vector(&keys);

        if !left_held && !right_held && movement_active {
            controller.yaw -= mouse_delta.x * controller.mouse_sensitivity;
            controller.pitch -= mouse_delta.y * controller.mouse_sensitivity;
            rotation_changed = true;
        }

        controller.pitch = controller.pitch.clamp(
            -std::f32::consts::FRAC_PI_2 + 0.01,
            std::f32::consts::FRAC_PI_2 - 0.01,
        );

        if right_held {
            controller.distance -= mouse_delta.y * controller.zoom_sensitivity;
        }

        if scroll_delta.abs() > f32::EPSILON {
            controller.distance -= scroll_delta * controller.scroll_zoom_speed;
        }

        controller.distance = controller
            .distance
            .clamp(controller.min_distance, controller.max_distance);

        let rotation = Quat::from_euler(EulerRot::YXZ, controller.yaw, controller.pitch, 0.0);
        let forward = rotation * -Vec3::Z;
        let right = rotation * Vec3::X;
        let up = Vec3::Y;

        if movement_active {
            let mut world_move =
                forward * movement_input.z + right * movement_input.x + up * movement_input.y;

            if world_move.length_squared() > 0.0 {
                world_move = world_move.normalize();
                let mut speed = controller.fly_speed;
                if keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight) {
                    speed *= controller.fast_multiplier;
                }
                controller.focus += world_move * speed * time.delta_seconds();
            }
        }

        if rotation_changed || movement_active || right_held || scroll_delta.abs() > f32::EPSILON {
            let offset = rotation * Vec3::new(0.0, 0.0, controller.distance);
            transform.translation = controller.focus + offset;
            transform.look_at(controller.focus, Vec3::Y);
        }
    }
}

fn movement_vector(keys: &ButtonInput<KeyCode>) -> (Vec3, bool) {
    let mut movement = Vec3::ZERO;
    let mut active = false;

    if keys.pressed(KeyCode::KeyW) {
        movement.z -= 1.0;
        active = true;
    }
    if keys.pressed(KeyCode::KeyS) {
        movement.z += 1.0;
        active = true;
    }
    if keys.pressed(KeyCode::KeyA) {
        movement.x -= 1.0;
        active = true;
    }
    if keys.pressed(KeyCode::KeyD) {
        movement.x += 1.0;
        active = true;
    }
    if keys.pressed(KeyCode::Space) {
        movement.y += 1.0;
        active = true;
    }
    if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
        movement.y -= 1.0;
        active = true;
    }

    (movement, active)
}
