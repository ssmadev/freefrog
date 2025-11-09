use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts};
use directories::ProjectDirs;
use freefrog_io::project::{
    create_project, load_project, BoundingBox, Project, ProjectNode, ProjectNodeKind,
};
use freefrog_viz::CameraController;
use shared::FreeFrogError;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

pub struct FreeFrogUiPlugin;

#[derive(Debug, Clone, Eq, PartialEq, Hash, States)]
pub enum UiState {
    Splash,
    Welcome,
    Workspace,
}

impl Default for UiState {
    fn default() -> Self {
        UiState::Splash
    }
}

#[derive(Resource, Deref, DerefMut)]
struct SplashTimer(Timer);

#[derive(Resource, Default)]
pub struct ProjectSession {
    pub current: Option<Project>,
    pub recent: Vec<PathBuf>,
    pub status: Option<String>,
    storage_path: Option<PathBuf>,
}

impl ProjectSession {
    fn load() -> Self {
        let mut session = ProjectSession::default();

        if let Some(dirs) = ProjectDirs::from("com", "FreeFrog", "FreeFrog GEO") {
            let data_dir = dirs.data_local_dir().to_path_buf();
            let _ = fs::create_dir_all(&data_dir);
            let storage_path = data_dir.join("recent_projects.json");
            session.storage_path = Some(storage_path.clone());

            if let Ok(file) = File::open(&storage_path) {
                if let Ok(recent) = serde_json::from_reader::<_, Vec<PathBuf>>(file) {
                    session.recent = recent
                        .into_iter()
                        .filter(|path| path.exists())
                        .collect();
                }
            }
        }

        session
    }

    fn save_recent(&self) {
        let Some(path) = &self.storage_path else {
            return;
        };

        if let Some(parent) = path.parent() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }

        if let Ok(file) = File::create(path) {
            let _ = serde_json::to_writer_pretty(file, &self.recent);
        }
    }

    fn add_recent(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        if self.recent.len() > 8 {
            self.recent.truncate(8);
        }
        self.save_recent();
    }
}

#[derive(Resource, Default)]
struct NewProjectWizard {
    open: bool,
    name: String,
    project_dir: Option<PathBuf>,
    license_path: Option<PathBuf>,
    error: Option<String>,
}

#[derive(Event)]
struct OpenProjectRequest {
    path: PathBuf,
}

#[derive(Event)]
struct CreateProjectRequest {
    root: PathBuf,
    name: String,
    license_path: PathBuf,
}

impl Plugin for FreeFrogUiPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(UiState::Splash)
            .insert_resource(ProjectSession::load())
            .insert_resource(NewProjectWizard::default())
            .insert_resource(SplashTimer(Timer::from_seconds(2.0, TimerMode::Once)))
            .add_event::<OpenProjectRequest>()
            .add_event::<CreateProjectRequest>()
            .add_systems(OnEnter(UiState::Splash), reset_splash_timer)
            .add_systems(
                Update,
                (tick_splash, splash_ui)
                    .chain()
                    .run_if(in_state(UiState::Splash)),
            )
            .add_systems(
                Update,
                (
                    welcome_ui,
                    new_project_dialog,
                    handle_open_project,
                    handle_create_project,
                )
                    .run_if(in_state(UiState::Welcome)),
            )
            .add_systems(OnEnter(UiState::Workspace), setup_workspace_scene)
            .add_systems(
                Update,
                (sync_workspace_scene, workspace_ui, draw_license_outline)
                    .run_if(in_state(UiState::Workspace)),
            )
            .add_systems(OnExit(UiState::Workspace), cleanup_workspace_scene);
    }
}

fn reset_splash_timer(mut timer: ResMut<SplashTimer>) {
    timer.reset();
}

fn tick_splash(
    mut timer: ResMut<SplashTimer>,
    time: Res<Time>,
    mut next_state: ResMut<NextState<UiState>>,
) {
    if timer.tick(time.delta()).finished() {
        next_state.set(UiState::Welcome);
    }
}

fn splash_ui(mut contexts: EguiContexts) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };
    egui::CentralPanel::default()
        .frame(egui::Frame::none())
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(100.0);
                ui.heading("FreeFrog GEO");
                ui.add_space(12.0);
                ui.label("Open-source drilling planning and geological modelling toolkit.");
                ui.add_space(24.0);
                ui.label("Crafted in Rust with Bevy, inspired by the spirit of QGIS.");
            });
        });
}

fn welcome_ui(
    mut contexts: EguiContexts,
    mut new_project: ResMut<NewProjectWizard>,
    session: Res<ProjectSession>,
    mut open_events: EventWriter<OpenProjectRequest>,
) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.vertical(|ui| {
            ui.heading("Welcome to FreeFrog GEO");
            ui.label("Manage projects, import drillhole data, and explore licence areas.");
            ui.add_space(16.0);

            ui.horizontal(|ui| {
                if ui.button("➕ New Project").clicked() {
                    new_project.open = true;
                }
                if ui.button("📂 Open Project").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        open_events.send(OpenProjectRequest { path });
                    }
                }
            });

            ui.add_space(24.0);
            ui.separator();
            ui.add_space(12.0);

            ui.heading("Recent Projects");
            ui.add_space(8.0);

            if session.recent.is_empty() {
                ui.label("Projects you open will be listed here for quick access.");
            } else {
                for path in &session.recent {
                    let label = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    if ui.button(label).clicked() {
                        open_events.send(OpenProjectRequest { path: path.clone() });
                    }
                }
            }

            if let Some(status) = &session.status {
                ui.add_space(12.0);
                ui.colored_label(egui::Color32::YELLOW, status);
            }
        });
    });
}

fn new_project_dialog(
    mut contexts: EguiContexts,
    mut wizard: ResMut<NewProjectWizard>,
    mut create_events: EventWriter<CreateProjectRequest>,
) {
    if !wizard.open {
        return;
    }

    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    let mut should_close = false;
    egui::Window::new("Create New Project")
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Projects rely on a single licence-area polygon in UTM (Easting/Northing/Elevation).");
            ui.label("Select an empty directory that will become the project root.");
            ui.add_space(12.0);

            ui.label("Project Name");
            ui.text_edit_singleline(&mut wizard.name);
            ui.add_space(8.0);

            ui.label("Project Directory");
            ui.horizontal(|ui| {
                let display = wizard
                    .project_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Choose a folder...".to_string());
                ui.label(display);
                if ui.button("Browse...").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        wizard.project_dir = Some(path);
                    }
                }
            });

            ui.add_space(8.0);
            ui.label("Licence Area (GeoPackage, CSV or GeoJSON)");
            ui.horizontal(|ui| {
                let display = wizard
                    .license_path
                    .as_ref()
                    .map(|p| p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string()))
                    .unwrap_or_else(|| "Select a polygon file...".to_string());
                ui.label(display);
                if ui.button("Select File...").clicked() {
                    let mut dialog = rfd::FileDialog::new();
                    dialog = dialog.add_filter("Licence Polygon", &["gpkg", "csv", "geojson", "json"]);
                    if let Some(path) = dialog.pick_file() {
                        wizard.license_path = Some(path);
                    }
                }
            });

            ui.add_space(8.0);
            ui.label("Supported formats: GeoPackage (polygon layer), CSV (EASTING/NORTHING/ELEVATION) or GeoJSON polygon.");
            ui.label("All coordinates must be in metres relative to the project origin.");

            if let Some(error) = &wizard.error {
                ui.add_space(8.0);
                ui.colored_label(egui::Color32::RED, error);
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Create").clicked() {
                    if wizard.name.trim().is_empty() {
                        wizard.error = Some("Please enter a project name.".into());
                        return;
                    }
                    let Some(root) = wizard.project_dir.clone() else {
                        wizard.error = Some("Select a project directory.".into());
                        return;
                    };
                    let Some(license) = wizard.license_path.clone() else {
                        wizard.error = Some("Select a licence area file.".into());
                        return;
                    };

                    let ext_valid = license
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "gpkg" | "csv" | "geojson" | "json"))
                        .unwrap_or(false);

                    if !ext_valid {
                        wizard.error = Some("Licence area must be .gpkg, .csv, .geojson or .json.".into());
                        return;
                    }

                    create_events.send(CreateProjectRequest {
                        root,
                        name: wizard.name.trim().to_owned(),
                        license_path: license,
                    });
                    should_close = true;
                }
                if ui.button("Cancel").clicked() {
                    should_close = true;
                }
            });
        });

    if should_close {
        wizard.open = false;
        wizard.error = None;
        wizard.name.clear();
        wizard.project_dir = None;
        wizard.license_path = None;
    }
}

fn handle_open_project(
    mut events: EventReader<OpenProjectRequest>,
    mut session: ResMut<ProjectSession>,
    mut next_state: ResMut<NextState<UiState>>,
) {
    for event in events.read() {
        match load_project(&event.path) {
            Ok(project) => {
                session.status = Some(format!("Loaded project '{}'.", project.metadata.name));
                session.add_recent(&project.root);
                session.current = Some(project);
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                session.status = Some(format!("Could not open project: {}", human_error(err)));
            }
        }
    }
}

fn handle_create_project(
    mut events: EventReader<CreateProjectRequest>,
    mut session: ResMut<ProjectSession>,
    mut next_state: ResMut<NextState<UiState>>,
) {
    for event in events.read() {
        match create_project(&event.root, event.name.clone(), &event.license_path) {
            Ok(project) => {
                session.status = Some(format!("Created project '{}'.", project.metadata.name));
                session.add_recent(&project.root);
                session.current = Some(project);
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                session.status = Some(format!("Project creation failed: {}", human_error(err)));
            }
        }
    }
}

fn workspace_ui(
    mut contexts: EguiContexts,
    mut session: ResMut<ProjectSession>,
    mut next_state: ResMut<NextState<UiState>>,
    mut open_events: EventWriter<OpenProjectRequest>,
) {
    if session.current.is_none() {
        next_state.set(UiState::Welcome);
        return;
    }

    let project = session.current.clone().unwrap();
    let ctx = contexts.ctx_mut();

    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Welcome Page").clicked() {
                    next_state.set(UiState::Welcome);
                    ui.close_menu();
                }
                if ui.button("Open Project…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        open_events.send(OpenProjectRequest { path });
                    }
                    ui.close_menu();
                }
                if ui.button("Save").clicked() {
                    session.status = Some(
                        "Saving workflow is not yet implemented; coming in a future release.".into(),
                    );
                    ui.close_menu();
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.button("Preferences").clicked() {
                    session.status = Some("Preferences dialog is on the roadmap.".into());
                    ui.close_menu();
                }
            });
        });
    });

    egui::TopBottomPanel::top("workspace_header").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading(&project.metadata.name);
            ui.separator();
            let bounds = &project.metadata.license.bounds;
            let span_x = bounds.max[0] - bounds.min[0];
            let span_y = bounds.max[1] - bounds.min[1];
            ui.label(format!(
                "Licence extent: {:.1} m × {:.1} m",
                span_x.abs(),
                span_y.abs()
            ));
            ui.label(format!(
                "Elevation range: {:.1} – {:.1} m",
                bounds.min[2],
                bounds.max[2]
            ));
        });
    });

    egui::SidePanel::left("project_tree")
        .resizable(true)
        .default_width(280.0)
        .show(ctx, |ui| {
            ui.heading("Project Tree");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                render_tree(ui, &project.tree, Some(&project.root));
            });
        });

    egui::SidePanel::right("project_dir")
        .resizable(true)
        .default_width(320.0)
        .show(ctx, |ui| {
            ui.heading("Dataset Summary");
            ui.separator();

            ui.label(format!("Licence file: {}", project.metadata.license.path));
            ui.label(format!(
                "Outline vertices: {}",
                project.metadata.license.outline.len()
            ));
            ui.add_space(8.0);

            ui.label(format!("Collars: {}", project.data.collars.len()));
            ui.label(format!("Surveys: {}", project.data.surveys.len()));
            ui.label(format!("Assays: {}", project.data.assays.len()));
            ui.label(format!("Lithologies: {}", project.data.lithologies.len()));

            ui.add_space(12.0);
            if ui.button("Plan Drillhole").clicked() {
                session.status = Some(
                    "Drillhole planning is on the roadmap; workflow integration is coming soon.".into(),
                );
            }
            if ui.button("Add GIS Data").clicked() {
                session.status = Some("GIS import pipeline is under design.".into());
            }
            ui.add_space(8.0);
            if ui.button("← Back to Welcome").clicked() {
                next_state.set(UiState::Welcome);
            }
            if let Some(status) = &session.status {
                ui.add_space(8.0);
                ui.label(status);
            }
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::none())
        .show(ctx, |_| {});

    egui::Area::new(egui::Id::new("workspace_overlay"))
        .anchor(egui::Align2::CENTER_TOP, (0.0, 16.0))
        .movable(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(egui::Color32::from_black_alpha(120))
                .rounding(egui::Rounding::same(6.0))
                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                .show(ui, |ui| {
                    ui.label("Left mouse drag: orbit around the focus point");
                    ui.label("Right mouse drag or wheel: dolly and zoom");
                    ui.label("WASD with Space/Shift: noclip fly mode");
                });
        });
}

#[derive(Component)]
struct WorkspaceSceneRoot;

#[derive(Resource, Default)]
struct WorkspaceSceneState {
    project_root: Option<PathBuf>,
}

#[derive(Resource, Clone)]
struct LicenseOutline {
    points: Vec<Vec3>,
}

fn setup_workspace_scene(
    mut commands: Commands,
    existing_root: Query<Entity, With<WorkspaceSceneRoot>>,
) {
    if existing_root.iter().next().is_none() {
        commands.spawn((WorkspaceSceneRoot, SpatialBundle::default()));
    }

    commands.insert_resource(WorkspaceSceneState::default());
}

fn sync_workspace_scene(
    mut commands: Commands,
    session: Res<ProjectSession>,
    mut controller_query: Query<(&mut Transform, &mut CameraController)>,
    mut scene_state: ResMut<WorkspaceSceneState>,
) {
    let Some(project) = session.current.as_ref() else {
        commands.remove_resource::<LicenseOutline>();
        scene_state.project_root = None;
        return;
    };

    if scene_state.project_root.as_ref() == Some(&project.root) {
        return;
    }

    let outline_points: Vec<Vec3> = project
        .metadata
        .license
        .outline
        .iter()
        .map(|coord| Vec3::new(coord[0] as f32, coord[2] as f32, coord[1] as f32))
        .collect();

    if outline_points.is_empty() {
        commands.remove_resource::<LicenseOutline>();
    } else {
        commands.insert_resource(LicenseOutline { points: outline_points });

        if let Some((mut transform, mut controller)) = controller_query.iter_mut().next() {
            align_camera_to_bounds(&mut transform, &mut controller, &project.metadata.license.bounds);
        }
    }

    scene_state.project_root = Some(project.root.clone());
}

fn align_camera_to_bounds(
    transform: &mut Transform,
    controller: &mut CameraController,
    bounds: &BoundingBox,
) {
    let center = Vec3::new(
        ((bounds.min[0] + bounds.max[0]) * 0.5) as f32,
        ((bounds.min[2] + bounds.max[2]) * 0.5) as f32,
        ((bounds.min[1] + bounds.max[1]) * 0.5) as f32,
    );

    let span_x = (bounds.max[0] - bounds.min[0]).abs() as f32;
    let span_z = (bounds.max[1] - bounds.min[1]).abs() as f32;
    let max_span = span_x.max(span_z).max(1.0);

    controller.focus = center;
    controller.distance = (max_span * 1.5).max(15.0);
    controller.yaw = 0.0;
    controller.pitch = -std::f32::consts::FRAC_PI_2 + 0.2;
    controller.min_distance = 1.0;
    controller.max_distance = (max_span * 10.0).max(2000.0);

    let rotation = Quat::from_euler(EulerRot::YXZ, controller.yaw, controller.pitch, 0.0);
    let offset = rotation * Vec3::new(0.0, 0.0, controller.distance);
    transform.translation = controller.focus + offset;
    transform.look_at(controller.focus, Vec3::Y);
}

fn draw_license_outline(outline: Option<Res<LicenseOutline>>, mut gizmos: Gizmos) {
    if let Some(outline) = outline {
        if outline.points.len() < 2 {
            return;
        }
        for segment in outline.points.windows(2) {
            gizmos.line(segment[0], segment[1], Color::srgb(1.0, 0.8, 0.1));
        }
        if let (Some(first), Some(last)) = (outline.points.first(), outline.points.last()) {
            if *first != *last {
                gizmos.line(*last, *first, Color::srgb(1.0, 0.8, 0.1));
            }
        }
    }
}

fn cleanup_workspace_scene(mut commands: Commands, roots: Query<Entity, With<WorkspaceSceneRoot>>) {
    for entity in &roots {
        commands.entity(entity).despawn_recursive();
    }
    commands.remove_resource::<LicenseOutline>();
    commands.remove_resource::<WorkspaceSceneState>();
}

fn render_tree(ui: &mut egui::Ui, node: &ProjectNode, project_root: Option<&Path>) {
    match node.kind {
        ProjectNodeKind::Directory => {
            let label = format!("📁 {}", node.name);
            let default_open = project_root
                .map(|root| root == node.path.as_path())
                .unwrap_or(false);
            egui::CollapsingHeader::new(label)
                .default_open(default_open)
                .show(ui, |ui| {
                    for child in &node.children {
                        render_tree(ui, child, project_root);
                    }
                });
        }
        ProjectNodeKind::File => {
            ui.label(format!("📄 {}", node.name));
        }
    }
}

fn human_error(err: FreeFrogError) -> String {
    match err {
        FreeFrogError::MissingDirectory(path) | FreeFrogError::InvalidProject(path) => {
            format!("{}", path.display())
        }
        other => other.to_string(),
    }
}
