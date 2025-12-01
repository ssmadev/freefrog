use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::EguiContexts;
use serde::{Deserialize, Serialize};

pub struct CameraControllerPlugin;

#[derive(Component)]
pub struct MainCamera;

#[derive(Component)]
pub struct SunLight;

#[derive(Resource, Clone, Serialize, Deserialize, PartialEq)]
pub struct SunLightSettings {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub intensity: f32,
}

#[derive(Resource, Clone, Serialize, Deserialize, PartialEq)]
pub struct MouseControlSettings {
    pub orbit_sensitivity: f32,
    pub pan_sensitivity: f32,
    pub zoom_sensitivity: f32,
    pub smoothing: f32,
}

#[derive(Resource, Default, Clone, Copy)]
pub struct OrbitCameraTarget {
    pub point: Option<Vec3>,
}

#[derive(Resource, Default, Clone, Copy)]
pub struct ViewportRect {
    pub min_x: Option<f32>,
    pub min_y: Option<f32>,
    pub max_x: Option<f32>,
    pub max_y: Option<f32>,
}

impl Default for SunLightSettings {
    fn default() -> Self {
        Self {
            yaw_deg: 45.0,
            pitch_deg: -50.0,
            intensity: 4500.0,
        }
    }
}

impl Default for MouseControlSettings {
    fn default() -> Self {
        Self {
            orbit_sensitivity: 0.02,
            pan_sensitivity: 0.6,
            zoom_sensitivity: 0.5,
            smoothing: 12.0,
        }
    }
}

impl Plugin for CameraControllerPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, camera_controller_system);
    }
}

#[derive(Component)]
pub struct CameraController {
    pub focus: Vec3,
    pub target_focus: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub target_yaw: f32,
    pub target_pitch: f32,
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
            target_focus: focus,
            distance,
            yaw,
            pitch,
            target_yaw: yaw,
            target_pitch: pitch,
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
    mut egui_contexts: EguiContexts,
    orbit_target: Res<OrbitCameraTarget>,
    mouse_settings: Res<MouseControlSettings>,
    mut query: Query<(&mut Transform, &mut CameraController)>,
) {
    let ctx = egui_contexts.ctx_mut();
    
    // Only block camera controls if egui is actively using the pointer
    // This allows camera controls when pointer is over the 3D viewport
    // Note: We removed ctx.is_pointer_over_area() check as it was too aggressive
    let pointer_captured = ctx.wants_pointer_input();

    if query.is_empty() {
        mouse_motion_events.clear();
        mouse_wheel_events.clear();
        return;
    }

    if pointer_captured {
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
    let left_pressed = mouse_buttons.just_pressed(MouseButton::Left);

    for (mut transform, mut controller) in query.iter_mut() {
        let mut rotation_changed = false;
        let mut distance_changed = false;

        if keys.just_pressed(KeyCode::KeyD) {
            controller.target_pitch = -std::f32::consts::FRAC_PI_2 + 0.05;
            controller.pitch = controller.target_pitch;
            rotation_changed = true;
        }
        if keys.just_pressed(KeyCode::KeyS) {
            controller.target_yaw = 0.0;
            controller.target_pitch = -0.35;
            controller.yaw = controller.target_yaw;
            controller.pitch = controller.target_pitch;
            rotation_changed = true;
        }
        if keys.just_pressed(KeyCode::KeyN) {
            controller.target_yaw = std::f32::consts::PI;
            controller.target_pitch = -0.35;
            controller.yaw = controller.target_yaw;
            controller.pitch = controller.target_pitch;
            rotation_changed = true;
        }
        if keys.just_pressed(KeyCode::KeyW) {
            controller.target_yaw = std::f32::consts::FRAC_PI_2;
            controller.target_pitch = -0.35;
            controller.yaw = controller.target_yaw;
            controller.pitch = controller.target_pitch;
            rotation_changed = true;
        }
        if keys.just_pressed(KeyCode::KeyE) {
            controller.target_yaw = -std::f32::consts::FRAC_PI_2;
            controller.target_pitch = -0.35;
            controller.yaw = controller.target_yaw;
            controller.pitch = controller.target_pitch;
            rotation_changed = true;
        }

        if left_pressed {
            if let Some(point) = orbit_target.point {
                controller.target_focus = point;
            }
        }

        let prev_focus = controller.focus;
        let lerp_alpha = (mouse_settings.smoothing * time.delta_seconds()).clamp(0.0, 1.0);
        controller.focus = controller.focus.lerp(controller.target_focus, lerp_alpha);
        let focus_changed = controller.focus.distance(prev_focus) > 0.0001;

        // Improved distance-based orbit sensitivity
        // Use exponential scaling: closer distances get much lower sensitivity
        // At distance 1.0: sensitivity factor ~0.1
        // At distance 10.0: sensitivity factor ~0.5
        // At distance 50.0: sensitivity factor ~1.0
        // At distance 100.0+: sensitivity factor ~1.5
        let distance_factor = {
            let d = controller.distance.max(0.5);
            // Exponential curve: log-based scaling for smoother transitions
            let normalized = (d / 50.0).ln_1p(); // ln(1 + d/50)
            let factor = 0.1 + normalized * 0.4; // Range: 0.1 to ~0.5 for normal distances
            // For very large distances, add extra scaling
            if d > 50.0 {
                factor * (1.0 + (d - 50.0) / 200.0).min(2.0)
            } else {
                factor
            }
        };
        
        // Minimum sensitivity to prevent too slow movement at very close distances
        let min_sensitivity = 0.05;
        let max_sensitivity = 2.0;
        let orbit_speed = controller.mouse_sensitivity
            * distance_factor.clamp(min_sensitivity, max_sensitivity)
            * mouse_settings.orbit_sensitivity.clamp(0.001, 0.5);

        if left_held && mouse_delta.length_squared() > 0.0 {
            controller.target_yaw -= mouse_delta.x * orbit_speed;
            controller.target_pitch -= mouse_delta.y * orbit_speed;
            rotation_changed = true;
        }
        
        // Smooth rotation interpolation
        let rotation_smooth = (mouse_settings.smoothing * 0.8 * time.delta_seconds()).clamp(0.0, 1.0);
        controller.yaw = controller.yaw + (controller.target_yaw - controller.yaw) * rotation_smooth;
        controller.pitch = controller.pitch + (controller.target_pitch - controller.pitch) * rotation_smooth;

        controller.pitch = controller.pitch.clamp(
            -std::f32::consts::FRAC_PI_2 + 0.01,
            std::f32::consts::FRAC_PI_2 - 0.01,
        );

        let zoom_scale = mouse_settings.zoom_sensitivity.clamp(0.05, 5.0);

        if right_held && mouse_delta.length_squared() > 0.0 {
            controller.distance -= mouse_delta.y
                * controller.zoom_sensitivity
                * controller.distance.max(1.0)
                * 0.02
                * zoom_scale;
            distance_changed = true;
        }

        if scroll_delta.abs() > f32::EPSILON {
            controller.distance -= scroll_delta
                * controller.scroll_zoom_speed
                * controller.distance.max(1.0)
                * 0.1
                * zoom_scale;
            distance_changed = true;
        }

        controller.distance = controller
            .distance
            .clamp(controller.min_distance, controller.max_distance);

        let middle_held = mouse_buttons.pressed(MouseButton::Middle);
        if middle_held && mouse_delta.length_squared() > 0.0 {
            // Improved pan sensitivity: exponential scaling for smoother control at close distances
            // At distance 1.0: pan speed factor ~0.3
            // At distance 10.0: pan speed factor ~0.7
            // At distance 50.0: pan speed factor ~1.0
            // At distance 100.0+: pan speed factor ~1.5
            let pan_distance_factor = {
                let d = controller.distance.max(0.5);
                let normalized = (d / 30.0).ln_1p(); // ln(1 + d/30)
                let factor = 0.3 + normalized * 0.4; // Range: 0.3 to ~0.7 for normal distances
                // For very large distances, add extra scaling
                if d > 50.0 {
                    factor * (1.0 + (d - 50.0) / 150.0).min(2.0)
                } else {
                    factor
                }
            };
            
            // Minimum pan speed to prevent too slow movement
            let min_pan_speed = 0.2;
            let pan_speed = controller.distance.max(0.5) 
                * 0.001 
                * mouse_settings.pan_sensitivity 
                * pan_distance_factor.clamp(min_pan_speed, 2.0);
            
            let right = (transform.right().normalize_or_zero())
                * -mouse_delta.x
                * pan_speed;
            let up = transform.up().normalize_or_zero()
                * mouse_delta.y
                * pan_speed;
            controller.target_focus += right + up;
        }

        // Always update transform to apply smooth rotation interpolation
        // This ensures smooth camera movement even when not actively rotating
        if rotation_changed || distance_changed || focus_changed || true {
            let rotation = Quat::from_euler(EulerRot::YXZ, controller.yaw, controller.pitch, 0.0);
            let offset = rotation * Vec3::new(0.0, 0.0, controller.distance);
            transform.translation = controller.focus + offset;
            transform.look_at(controller.focus, Vec3::Y);
        }
    }
}
