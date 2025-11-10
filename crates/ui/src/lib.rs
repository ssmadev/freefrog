use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{egui, EguiContexts};
use directories::ProjectDirs;
use egui::epaint::Hsva;
use freefrog_io::project::{
    create_project, create_project_checkpoint, load_project, BoundingBox, Project,
};
use freefrog_io::remove_topography;
use freefrog_io::terrain::generate_topography;
use freefrog_io::TopographyData;
use freefrog_viz::{
    spawn_topography, CameraController, GridSettings, MainCamera, MouseControlSettings,
    OrbitCameraTarget, SunLightSettings,
};
use serde::{Deserialize, Serialize};
use shared::{drain_progress_logs, take_earthdata_login_prompt, FreeFrogError};
use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
const VERSION: &str = env!("CARGO_PKG_VERSION");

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
    pub console: VecDeque<String>,
    pub generating_topography: bool,
    pub saving_checkpoint: bool,
    storage_path: Option<PathBuf>,
}

impl ProjectSession {
    const MAX_CONSOLE_LINES: usize = 400;

    fn load() -> Self {
        let mut session = ProjectSession::default();

        if let Some(dirs) = ProjectDirs::from("com", "FreeFrog", "FreeFrog GEO") {
            let data_dir = dirs.data_local_dir().to_path_buf();
            let _ = fs::create_dir_all(&data_dir);
            let storage_path = data_dir.join("recent_projects.json");
            session.storage_path = Some(storage_path.clone());

            if let Ok(file) = File::open(&storage_path) {
                if let Ok(recent) = serde_json::from_reader::<_, Vec<PathBuf>>(file) {
                    session.recent = recent.into_iter().filter(|path| path.exists()).collect();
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

    fn push_log(&mut self, message: impl Into<String>) {
        if self.console.len() >= Self::MAX_CONSOLE_LINES {
            self.console.pop_front();
        }
        self.console.push_back(message.into());
    }

    fn clear_console(&mut self) {
        self.console.clear();
    }
}

#[derive(Resource)]
struct EarthdataCredentials {
    username: Option<String>,
    password: Option<String>,
    settings_open: bool,
    edited_username: String,
    edited_password: String,
    storage_path: Option<PathBuf>,
    remember_me: bool,
    pending_message: Option<String>,
}

impl EarthdataCredentials {
    fn load() -> Self {
        let mut creds = Self {
            username: None,
            password: None,
            settings_open: false,
            edited_username: String::new(),
            edited_password: String::new(),
            storage_path: None,
            remember_me: true,
            pending_message: None,
        };

        if let Some(dirs) = ProjectDirs::from("com", "FreeFrog", "FreeFrog GEO") {
            let data_dir = dirs.data_local_dir().to_path_buf();
            let _ = fs::create_dir_all(&data_dir);
            let path = data_dir.join("earthdata_credentials.json");
            creds.storage_path = Some(path.clone());

            if let Ok(file) = File::open(&path) {
                if let Ok(stored) = serde_json::from_reader::<_, StoredCredentials>(file) {
                    creds.username = stored.username;
                    creds.password = stored.password;
                    creds.remember_me = true;
                }
            } else {
                creds.remember_me = true;
            }
        }

        creds.edited_username = creds.username.clone().unwrap_or_default();
        creds.edited_password = creds.password.clone().unwrap_or_default();
        creds.apply_to_env();
        creds
    }

    fn apply_to_env(&self) {
        if let Some(user) = &self.username {
            env::set_var("EARTHDATA_USERNAME", user);
        } else {
            env::remove_var("EARTHDATA_USERNAME");
        }
        if let Some(pass) = &self.password {
            env::set_var("EARTHDATA_PASSWORD", pass);
        } else {
            env::remove_var("EARTHDATA_PASSWORD");
        }
    }

    fn persist(&self) {
        let Some(path) = &self.storage_path else {
            return;
        };

        if !self.remember_me {
            let _ = fs::remove_file(path);
            return;
        }

        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        if let Ok(file) = File::create(path) {
            let _ = serde_json::to_writer_pretty(
                file,
                &StoredCredentials {
                    username: self.username.clone(),
                    password: self.password.clone(),
                },
            );
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredCredentials {
    username: Option<String>,
    password: Option<String>,
}

#[derive(Hash, Eq, PartialEq, Clone, Copy)]
enum SceneNodeId {
    LicenceBoundary,
    Topography,
    Collars,
    Surveys,
    Intervals,
    Points,
}

#[derive(Clone)]
struct SceneLayerState {
    visible: bool,
    color: Color,
}

impl SceneLayerState {
    fn new(visible: bool, color: Color) -> Self {
        Self { visible, color }
    }
}

#[derive(Resource)]
struct SceneLayers {
    nodes: HashMap<SceneNodeId, SceneLayerState>,
    dirty: bool,
}

impl SceneLayers {
    fn state(&self, id: SceneNodeId) -> &SceneLayerState {
        self.nodes.get(&id).expect("Scene node state should exist")
    }

    fn state_mut(&mut self, id: SceneNodeId) -> &mut SceneLayerState {
        self.nodes
            .get_mut(&id)
            .expect("Scene node state should exist")
    }

    fn visible(&self, id: SceneNodeId) -> bool {
        self.state(id).visible
    }

    fn color(&self, id: SceneNodeId) -> Color {
        self.state(id).color
    }
}

impl Default for SceneLayers {
    fn default() -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(
            SceneNodeId::LicenceBoundary,
            SceneLayerState::new(true, Color::srgb(1.0, 0.8, 0.1)),
        );
        nodes.insert(
            SceneNodeId::Topography,
            SceneLayerState::new(true, Color::WHITE),
        );
        nodes.insert(
            SceneNodeId::Collars,
            SceneLayerState::new(true, Color::srgb(0.8, 0.4, 0.1)),
        );
        nodes.insert(
            SceneNodeId::Surveys,
            SceneLayerState::new(true, Color::srgb(0.2, 0.6, 0.9)),
        );
        nodes.insert(
            SceneNodeId::Intervals,
            SceneLayerState::new(true, Color::srgb(0.6, 0.2, 0.7)),
        );
        nodes.insert(
            SceneNodeId::Points,
            SceneLayerState::new(true, Color::srgb(0.3, 0.8, 0.6)),
        );

        Self {
            nodes,
            dirty: false,
        }
    }
}

#[derive(Resource, Default)]
struct WorkspacePanels {
    right_tab: WorkspaceRightTab,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkspaceRightTab {
    Summary,
    Toolbox,
}

impl Default for WorkspaceRightTab {
    fn default() -> Self {
        WorkspaceRightTab::Summary
    }
}

#[derive(Resource, Default)]
struct NewProjectWizard {
    open: bool,
    project_dir: Option<PathBuf>,
    license_path: Option<PathBuf>,
    error: Option<String>,
}

impl NewProjectWizard {
    fn clear(&mut self) {
        self.open = false;
        self.project_dir = None;
        self.license_path = None;
        self.error = None;
    }

    fn derived_name(&self) -> Option<String> {
        self.project_dir.as_ref().and_then(|dir| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
    }

    fn project_dir_display(&self) -> String {
        self.project_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Select a folder...".to_string())
    }

    fn license_display(&self) -> String {
        self.license_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Select a licence polygon...".to_string())
    }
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

#[derive(Event)]
enum ZoomTarget {
    LicenceBoundary,
    Topography,
}

#[derive(Event)]
struct ZoomToNodeRequest {
    target: ZoomTarget,
}

#[derive(Event)]
struct DeleteSceneNodeRequest {
    target: DeleteTarget,
}

#[derive(Clone, Copy)]
enum DeleteTarget {
    Topography,
}

#[derive(Event)]
struct GenerateTopographyRequest {
    project_root: PathBuf,
}

#[derive(Event)]
struct SaveCheckpointRequest {
    project_root: PathBuf,
    label: Option<String>,
}

impl Plugin for FreeFrogUiPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(UiState::Splash)
            .insert_resource(ProjectSession::load())
            .insert_resource(NewProjectWizard::default())
            .insert_resource(SplashTimer(Timer::from_seconds(2.0, TimerMode::Once)))
            .insert_resource(EarthdataCredentials::load())
            .insert_resource(SceneLayers::default())
            .insert_resource(WorkspacePanels::default())
            .add_event::<OpenProjectRequest>()
            .add_event::<CreateProjectRequest>()
            .add_event::<ZoomToNodeRequest>()
            .add_event::<DeleteSceneNodeRequest>()
            .add_event::<GenerateTopographyRequest>()
            .add_event::<SaveCheckpointRequest>()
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
                (
                    handle_delete_scene_node,
                    handle_generate_topography,
                    handle_save_checkpoint,
                    sync_workspace_scene,
                    handle_zoom_to_node,
                    apply_scene_layers,
                    workspace_ui,
                    draw_license_outline,
                )
                    .run_if(in_state(UiState::Workspace)),
            )
            .add_systems(OnExit(UiState::Workspace), cleanup_workspace_scene)
            .add_systems(Update, collect_progress_logs);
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

fn splash_ui(mut contexts: EguiContexts, mut creds: ResMut<EarthdataCredentials>) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    show_earthdata_settings(ctx, &mut creds);

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(14, 22, 32))
                .inner_margin(egui::Margin::symmetric(24.0, 32.0)),
        )
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(64.0);
                let title = egui::RichText::new("FreeFrog GEO")
                    .size(42.0)
                    .color(egui::Color32::from_rgb(184, 223, 255));
                ui.label(title);

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(
                        "Open-source drilling planning & geological modelling toolkit",
                    )
                    .size(18.0)
                    .color(egui::Color32::from_rgb(126, 169, 210)),
                );

                ui.add_space(24.0);
                ui.label(
                    egui::RichText::new(format!("Version {VERSION}"))
                        .size(16.0)
                        .color(egui::Color32::from_rgb(102, 137, 170)),
                );

                ui.add_space(48.0);
                ui.label(
                    egui::RichText::new("Crafted by Yağız Gül ∙ GEOSEEK × SSMA")
                        .size(14.0)
                        .color(egui::Color32::from_rgb(82, 118, 152)),
                );
            });
        });
}

fn welcome_ui(
    mut contexts: EguiContexts,
    mut new_project: ResMut<NewProjectWizard>,
    session: Res<ProjectSession>,
    mut open_events: EventWriter<OpenProjectRequest>,
    mut creds: ResMut<EarthdataCredentials>,
) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    show_earthdata_settings(ctx, &mut creds);

    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(ctx.style().visuals.panel_fill))
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                egui::Frame::group(ui.style())
                    .inner_margin(egui::Margin::symmetric(32.0, 28.0))
                    .rounding(egui::Rounding::same(18.0))
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width().min(640.0));
                        ui.vertical_centered(|ui| {
                            ui.heading("Welcome to FreeFrog GEO");
                            ui.label(
                                egui::RichText::new(
                                    "Manage licence areas, drillhole datasets and visualise geology in 3D.",
                                )
                                .size(16.0),
                            );
                        });

                        ui.add_space(20.0);
                        ui.separator();
                        ui.add_space(12.0);

                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("Get started")
                                    .size(14.0)
                                    .color(ui.visuals().strong_text_color()),
                            );
                            ui.add_space(8.0);

                            let button_width = ui.available_width();
                            if primary_button(ui, "Create New Project", button_width).clicked() {
                                new_project.open = true;
                            }
                            if secondary_button(ui, "Open Existing Project", button_width).clicked() {
                                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                    open_events.send(OpenProjectRequest { path });
                                }
                            }
                        });

                        ui.add_space(24.0);
                        ui.separator();
                        ui.add_space(12.0);

                        ui.label(
                            egui::RichText::new("Recent projects")
                                .size(14.0)
                                .color(ui.visuals().strong_text_color()),
                        );
                        ui.add_space(10.0);
                        render_recent_projects(ui, &session.recent, &mut open_events);

                        if let Some(status) = &session.status {
                            ui.add_space(18.0);
                            ui.separator();
                            ui.add_space(12.0);
                            ui.label(
                                egui::RichText::new(status)
                                    .color(ui.visuals().text_color())
                                    .italics(),
                            );
                        }

                        if !session.console.is_empty() {
                            ui.add_space(16.0);
                            ui.separator();
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new("Console log")
                                    .size(13.0)
                                    .color(ui.visuals().strong_text_color()),
                            );
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .max_height(200.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    for line in session.console.iter() {
                                        ui.label(line);
                                    }
                                });
                        }
                    });
            });
        });
}

fn primary_button(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    ui.add_sized(
        [width, 44.0],
        egui::Button::new(egui::RichText::new(text).size(16.0))
            .fill(ui.visuals().selection.bg_fill)
            .min_size(egui::vec2(width, 44.0)),
    )
}

fn secondary_button(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    ui.add_sized(
        [width, 42.0],
        egui::Button::new(egui::RichText::new(text).size(15.0))
            .fill(ui.visuals().extreme_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .min_size(egui::vec2(width, 42.0)),
    )
}

fn render_recent_projects(
    ui: &mut egui::Ui,
    projects: &[PathBuf],
    open_events: &mut EventWriter<OpenProjectRequest>,
) {
    if projects.is_empty() {
        ui.label("Recent projects will appear here as you work.");
        return;
    }

    egui::ScrollArea::vertical()
        .max_height(220.0)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for path in projects {
                    if recent_project_card(ui, path) {
                        open_events.send(OpenProjectRequest { path: path.clone() });
                    }
                    ui.add_space(8.0);
                }
            });
        });
}

fn recent_project_card(ui: &mut egui::Ui, path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let initial = name.chars().next().unwrap_or('?');

    let size = egui::vec2(160.0, 120.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let rounding = egui::Rounding::same(12.0);

        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hasher);
        let hue = (hasher.finish() % 360) as f32 / 360.0;
        let fill = egui::Color32::from(Hsva::new(hue, 0.45, 0.30, 1.0));

        painter.rect_filled(rect, rounding, fill);
        painter.rect_stroke(
            rect,
            rounding,
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );

        painter.text(
            rect.center_top() + egui::vec2(0.0, 18.0),
            egui::Align2::CENTER_TOP,
            initial,
            egui::FontId::proportional(42.0),
            egui::Color32::from_rgb(230, 242, 255),
        );

        painter.text(
            rect.center_bottom() - egui::vec2(0.0, 18.0),
            egui::Align2::CENTER_BOTTOM,
            name,
            egui::FontId::proportional(15.0),
            ui.visuals().text_color(),
        );
    }

    response.clicked()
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
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.set_min_width(420.0);
            ui.label("Choose an empty folder to host the project. The folder name becomes the project name.");
            ui.add_space(12.0);

            ui.label("Project Folder");
            ui.horizontal(|ui| {
                ui.label(wizard.project_dir_display());
                if ui.button("Browse...").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        wizard.project_dir = Some(path);
                        wizard.error = None;
                    }
                }
            });

            if let Some(name) = wizard.derived_name() {
                ui.label(
                    egui::RichText::new(format!("Project name will be: {name}")).color(ui.visuals().weak_text_color()),
                );
            }

            ui.add_space(12.0);
            ui.label("Licence Polygon (GeoPackage, CSV or GeoJSON)");
            ui.horizontal(|ui| {
                ui.label(wizard.license_display());
                if ui.button("Select File...").clicked() {
                    let mut dialog = rfd::FileDialog::new();
                    dialog = dialog.add_filter("Licence Polygon", &["gpkg", "csv", "geojson", "json"]);
                    if let Some(path) = dialog.pick_file() {
                        wizard.license_path = Some(path);
                        wizard.error = None;
                    }
                }
            });

            ui.label(
                egui::RichText::new("All coordinates must be metres in UTM grid (Easting, Northing, Elevation).")
                    .color(ui.visuals().weak_text_color()),
            );

            if let Some(error) = &wizard.error {
                ui.add_space(10.0);
                ui.colored_label(egui::Color32::from_rgb(220, 80, 80), error);
            }

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if ui.button("Create Project").clicked() {
                    if wizard.project_dir.is_none() {
                        wizard.error = Some("Select a project folder.".into());
                        return;
                    }
                    let Some(project_name) = wizard.derived_name() else {
                        wizard.error = Some("Project folder must have a valid name.".into());
                        return;
                    };
                    let Some(license) = wizard.license_path.clone() else {
                        wizard.error = Some("Select a licence polygon file.".into());
                        return;
                    };

                    create_events.send(CreateProjectRequest {
                        root: wizard.project_dir.clone().unwrap(),
                        name: project_name,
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
        wizard.clear();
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
                session.status = Some(format!("Project \"{}\" is ready.", project.metadata.name));
                session.push_log(format!(
                    "Loaded project \"{}\" from {}",
                    project.metadata.name,
                    event.path.display()
                ));
                session.add_recent(&project.root);
                session.current = Some(project);
                session.generating_topography = false;
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                let message = human_error(err);
                session.status = Some(format!("Could not open project: {}", message));
                session.push_log(format!(
                    "Failed to open project at {}: {}",
                    event.path.display(),
                    message
                ));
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
                session.status = Some(format!("Created project \"{}\"", project.metadata.name));
                session.push_log(format!(
                    "Created project \"{}\" in {}",
                    project.metadata.name,
                    project.root.display()
                ));
                session.add_recent(&project.root);
                session.current = Some(project);
                session.generating_topography = false;
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                let message = human_error(err);
                session.status = Some(format!("Project creation failed: {}", message));
                session.push_log(format!(
                    "Project creation failed for {}: {}",
                    event.root.display(),
                    message
                ));
            }
        }
    }
}

fn collect_progress_logs(mut session: ResMut<ProjectSession>) {
    let logs = drain_progress_logs();
    if logs.is_empty() {
        return;
    }
    for entry in logs {
        session.push_log(entry);
    }
}

fn handle_zoom_to_node(
    session: Res<ProjectSession>,
    mut events: EventReader<ZoomToNodeRequest>,
    mut controller_query: Query<(&mut Transform, &mut CameraController)>,
) {
    let Some(project) = session.current.as_ref() else {
        events.clear();
        return;
    };

    for event in events.read() {
        if let Some((mut transform, mut controller)) = controller_query.iter_mut().next() {
            match event.target {
                ZoomTarget::LicenceBoundary | ZoomTarget::Topography => {
                    align_camera_to_bounds(
                        &mut transform,
                        &mut controller,
                        &project.metadata.license.bounds,
                    );
                }
            }
        }
    }
}

fn apply_scene_layers(
    mut scene_layers: ResMut<SceneLayers>,
    scene_state: Res<WorkspaceSceneState>,
    mut visibility_query: Query<&mut Visibility>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !scene_layers.dirty {
        return;
    }

    if let Some(entity) = scene_state.entities.get(&SceneNodeId::Topography) {
        if let Ok(mut visibility) = visibility_query.get_mut(*entity) {
            *visibility = if scene_layers.visible(SceneNodeId::Topography) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
        }
    }

    if let Some(handle) = scene_state.materials.get(&SceneNodeId::Topography) {
        if let Some(material) = materials.get_mut(handle) {
            material.base_color = scene_layers.color(SceneNodeId::Topography);
        }
    }

    scene_layers.dirty = false;
}

fn handle_generate_topography(
    mut events: EventReader<GenerateTopographyRequest>,
    mut session: ResMut<ProjectSession>,
    mut scene_state: Option<ResMut<WorkspaceSceneState>>,
) {
    let mut last_request = None;
    for event in events.read() {
        last_request = Some(event.project_root.clone());
    }

    let Some(project_root) = last_request else {
        return;
    };

    if session.generating_topography {
        session.push_log("Topography generation already in progress; skipping duplicate request.");
        return;
    }

    let Some(project) = session.current.clone() else {
        session.push_log("Cannot generate topography: no project is loaded.");
        return;
    };

    if project.root != project_root {
        session.push_log("Topography request ignored: project has changed.");
        return;
    }

    session.generating_topography = true;
    session.status = Some("Generating topography mesh…".into());
    session.push_log("Toolbox: Generating SRTM-based topography mesh…");

    let result = generate_topography(&project.root, &project.metadata.license)
        .and_then(|_| load_project(&project.root));

    match result {
        Ok(updated) => {
            session.push_log("Topography generation finished.");
            session.status = Some("Topography mesh ready.".into());
            session.current = Some(updated);
            if let Some(ref mut state) = scene_state {
                state.project_root = None;
            }
        }
        Err(err) => {
            let message = human_error(err);
            session.push_log(format!("Topography generation failed: {message}"));
            session.status = Some(format!("Topography generation failed: {message}"));
        }
    }

    session.generating_topography = false;
}

fn handle_delete_scene_node(
    mut commands: Commands,
    mut events: EventReader<DeleteSceneNodeRequest>,
    mut session: ResMut<ProjectSession>,
    mut scene_state: Option<ResMut<WorkspaceSceneState>>,
    mut scene_layers: ResMut<SceneLayers>,
) {
    for event in events.read() {
        match event.target {
            DeleteTarget::Topography => {
                let Some(project) = session.current.as_mut() else {
                    session.push_log("No project loaded; nothing to delete.");
                    continue;
                };

                if project.data.topography.is_none() {
                    session.push_log("Topography is already removed.");
                    continue;
                }

                match remove_topography(&project.root) {
                    Ok(()) => {
                        project.data.topography = None;
                        session.generating_topography = false;
                        session.push_log("Topography mesh deleted from the project.");
                        session.status = Some("Topography removed.".into());
                        scene_layers.state_mut(SceneNodeId::Topography).visible = false;
                        scene_layers.dirty = true;

                        if let Some(state) = scene_state.as_mut() {
                            if let Some(entity) = state.entities.remove(&SceneNodeId::Topography) {
                                commands.entity(entity).despawn_recursive();
                            }
                            state.materials.remove(&SceneNodeId::Topography);
                            state.project_root = None;
                        }
                    }
                    Err(err) => {
                        let message = human_error(err);
                        session.push_log(format!("Failed to delete topography: {message}"));
                        session.status = Some(format!("Failed to delete topography: {message}"));
                    }
                }
            }
        }
    }
}

fn handle_save_checkpoint(
    mut events: EventReader<SaveCheckpointRequest>,
    mut session: ResMut<ProjectSession>,
) {
    let mut request = None;
    for event in events.read() {
        request = Some((event.project_root.clone(), event.label.clone()));
    }

    let Some((project_root, label)) = request else {
        return;
    };

    if session.saving_checkpoint {
        session.push_log("Checkpoint save already in progress; skipping duplicate request.");
        return;
    }

    let Some(current_root) = session.current.as_ref().map(|project| project.root.clone()) else {
        session.push_log("Cannot save checkpoint: no project is loaded.");
        return;
    };

    if current_root != project_root {
        session.push_log("Checkpoint request ignored: project has changed.");
        return;
    }

    session.saving_checkpoint = true;
    session.status = Some("Saving checkpoint…".into());
    session.push_log("Saving project checkpoint…");

    match create_project_checkpoint(&project_root, label.as_deref()) {
        Ok(path) => {
            session.push_log(format!("Checkpoint saved: {}", path.display()));
            session.status = Some("Checkpoint saved.".into());
        }
        Err(err) => {
            let message = human_error(err);
            session.push_log(format!("Failed to save checkpoint: {message}"));
            session.status = Some(format!("Failed to save checkpoint: {message}"));
        }
    }

    session.saving_checkpoint = false;
}

fn workspace_ui(
    mut contexts: EguiContexts,
    mut session: ResMut<ProjectSession>,
    mut next_state: ResMut<NextState<UiState>>,
    mut open_events: EventWriter<OpenProjectRequest>,
    mut scene_layers: ResMut<SceneLayers>,
    mut zoom_events: EventWriter<ZoomToNodeRequest>,
    mut delete_events: EventWriter<DeleteSceneNodeRequest>,
    mut earthdata: ResMut<EarthdataCredentials>,
    mut panels: ResMut<WorkspacePanels>,
    mut topo_events: EventWriter<GenerateTopographyRequest>,
    mut sun_settings: ResMut<SunLightSettings>,
    mut mouse_settings: ResMut<MouseControlSettings>,
    mut save_events: EventWriter<SaveCheckpointRequest>,
    mut orbit_target: ResMut<OrbitCameraTarget>,
    camera_query: Query<(&GlobalTransform, &Camera, &CameraController), With<MainCamera>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
) {
    if session.current.is_none() {
        next_state.set(UiState::Welcome);
        return;
    }

    let project = session.current.clone().unwrap();

    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    show_earthdata_settings(ctx, &mut earthdata);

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
                    if let Some(project) = session.current.as_ref() {
                        let project_root = project.root.clone();
                        if session.saving_checkpoint {
                            session.status = Some("Checkpoint save already in progress.".into());
                            session.push_log("Checkpoint save already in progress.");
                        } else {
                            session.status = Some("Saving checkpoint…".into());
                            session.push_log("Save menu: Saving project checkpoint…");
                            save_events.send(SaveCheckpointRequest {
                                project_root,
                                label: None,
                            });
                        }
                    } else {
                        session.status = Some("No project is loaded; nothing to save.".into());
                    }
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
                bounds.min[2], bounds.max[2]
            ));
        });
    });

    egui::SidePanel::left("project_tree")
        .resizable(true)
        .default_width(280.0)
        .show(ctx, |ui| {
            ui.heading("Scene Objects");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                render_scene_tree(
                    ui,
                    &project,
                    &mut scene_layers,
                    &mut zoom_events,
                    &mut delete_events,
                );
            });
        });

    egui::SidePanel::right("project_dir")
        .resizable(true)
        .default_width(340.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut panels.right_tab,
                    WorkspaceRightTab::Summary,
                    "Summary",
                );
                ui.selectable_value(
                    &mut panels.right_tab,
                    WorkspaceRightTab::Toolbox,
                    "Toolbox",
                );
            });
            ui.separator();

            match panels.right_tab {
                WorkspaceRightTab::Summary => {
                    ui.heading("Project Summary");
                    ui.separator();

                    ui.label(format!("Licence file: {}", project.metadata.license.path));
                    ui.label(format!(
                        "Outline vertices: {}",
                        project.metadata.license.outline.len()
                    ));

                    let bounds = &project.metadata.license.bounds;
                    ui.label(format!(
                        "Extent X: {:.1} m",
                        (bounds.max[0] - bounds.min[0]).abs()
                    ));
                    ui.label(format!(
                        "Extent Y: {:.1} m",
                        (bounds.max[1] - bounds.min[1]).abs()
                    ));

                    ui.add_space(12.0);
                    match &project.data.topography {
                        Some(topography) => {
                            ui.label(
                                egui::RichText::new("Topography")
                                    .size(14.0)
                                    .color(ui.visuals().strong_text_color()),
                            );
                            ui.label(format!(
                                "Grid: {} × {} @ {:.0} m",
                                topography.grid_size[0],
                                topography.grid_size[1],
                                topography.resolution
                            ));
                            ui.label(format!(
                                "Elevation range: {:.1} – {:.1} m",
                                topography.min_height, topography.max_height
                            ));
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(
                                    "Topography not yet available. Launch it from the Toolbox tab.",
                                )
                                .italics(),
                            );
                        }
                    }
                }
                WorkspaceRightTab::Toolbox => {
                    ui.heading("Terrain & Tools");
                    ui.separator();

                    egui::CollapsingHeader::new("Topography")
                        .default_open(true)
                        .show(ui, |ui| {
                            let button_label = if project.data.topography.is_some() {
                                "Regenerate Topography Mesh"
                            } else {
                                "Generate Topography Mesh"
                            };
                            let button = ui.add_enabled(
                                !session.generating_topography,
                                egui::Button::new(button_label)
                                    .min_size(egui::vec2(ui.available_width(), 40.0)),
                            );
                            if button.clicked() {
                                topo_events.send(GenerateTopographyRequest {
                                    project_root: project.root.clone(),
                                });
                                session.status =
                                    Some("Preparing topography generation…".into());
                            }

                            if session.generating_topography {
                                ui.label(
                                    egui::RichText::new(
                                        "Topography generation is running…",
                                    )
                                    .color(ui.visuals().strong_text_color()),
                                );
                            } else {
                                ui.label("Topography generation downloads SRTM DEM tiles from NASA Earthdata, clips them to the licence boundary and builds a 10 m mesh.");
                            }

                            ui.add_space(8.0);
                            if ui.button("Open Earthdata login in browser").clicked() {
                                match webbrowser::open("https://urs.earthdata.nasa.gov/home") {
                                    Ok(_) => {
                                        session.status = Some(
                                            "Earthdata login page opened in the browser. Complete the sign-in and return to generate the mesh.".into(),
                                        );
                                    }
                                    Err(err) => {
                                        session.status =
                                            Some(format!("Failed to open browser: {}", err));
                                    }
                                }
                            }

                            ui.add_space(12.0);
                            if let Some(topography) = &project.data.topography {
                                ui.label(
                                    egui::RichText::new("Last generated mesh")
                                        .size(14.0)
                                        .color(ui.visuals().strong_text_color()),
                                );
                                ui.label(format!(
                                    "Grid: {} × {} @ {:.0} m",
                                    topography.grid_size[0],
                                    topography.grid_size[1],
                                    topography.resolution
                                ));
                                ui.label(format!(
                                    "Elevation range: {:.1} – {:.1} m",
                                    topography.min_height, topography.max_height
                                ));
                            } else {
                                ui.label(
                                    egui::RichText::new(
                                        "No topography mesh has been generated yet for this project.",
                                    )
                                    .italics(),
                                );
                            }
                        });

                    ui.add_space(12.0);
                    ui.colored_label(
                        ui.visuals().weak_text_color(),
                        "Tip: If NASA rejects the credentials, use the ⚙ button (top-right) to update them, then retry.",
                    );

                    ui.add_space(16.0);
                    egui::CollapsingHeader::new("Sun Lighting")
                        .default_open(true)
                        .show(ui, |ui| {
                            ui.add_space(6.0);
                            let mut lighting_changed = false;
                            lighting_changed |= ui
                                .add(
                                    egui::Slider::new(&mut sun_settings.yaw_deg, 0.0..=360.0)
                                        .text("Azimuth (°)"),
                                )
                                .changed();
                            lighting_changed |= ui
                                .add(
                                    egui::Slider::new(&mut sun_settings.pitch_deg, -80.0..=0.0)
                                        .text("Elevation (°)"),
                                )
                                .changed();
                            lighting_changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut sun_settings.intensity,
                                        1000.0..=10000.0,
                                    )
                                    .logarithmic(true)
                                    .text("Intensity (lux)"),
                                )
                                .changed();
                            if lighting_changed {
                                session.status = Some("Updated sun lighting.".into());
                            }
                        });

                    ui.add_space(16.0);
                    egui::CollapsingHeader::new("Mouse Controls")
                        .default_open(true)
                        .show(ui, |ui| {
                            ui.add_space(6.0);
                            let mut mouse_changed = false;
                            mouse_changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut mouse_settings.orbit_sensitivity,
                                        0.01..=0.1,
                                    )
                                    .text("Orbit sensitivity"),
                                )
                                .changed();
                            mouse_changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut mouse_settings.zoom_sensitivity,
                                        0.1..=4.0,
                                    )
                                    .text("Zoom sensitivity"),
                                )
                                .changed();
                            if ui.button("Reset mouse controls").clicked() {
                                *mouse_settings = MouseControlSettings::default();
                                mouse_changed = true;
                            }
                            if mouse_changed {
                                session.status = Some("Updated mouse controls.".into());
                            }
                        });
                }
            }
        });

    egui::TopBottomPanel::bottom("workspace_footer")
        .resizable(true)
        .default_height(220.0)
        .show(ctx, |ui| {
            let mut clear_status = false;

            ui.horizontal(|ui| {
                ui.heading("Workspace Console");
                ui.separator();
                ui.label(format!("Project root: {}", project.root.display()));
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Recent activity:").color(ui.visuals().strong_text_color()),
                );
                if let Some(status) = session.status.as_ref() {
                    ui.label(status);
                    if ui.small_button("Clear").clicked() {
                        clear_status = true;
                    }
                } else {
                    ui.label("Ready.");
                }
            });

            if clear_status {
                session.status = None;
                session.clear_console();
            }

            ui.add_space(10.0);
            egui::Grid::new("workspace_console_stats")
                .num_columns(3)
                .spacing([16.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    let bounds = &project.metadata.license.bounds;
                    ui.label("Extent X");
                    ui.monospace(format!("{:.1} m", (bounds.max[0] - bounds.min[0]).abs()));
                    ui.label("Extent Y");
                    ui.monospace(format!("{:.1} m", (bounds.max[1] - bounds.min[1]).abs()));
                    ui.label("Elevation Δ");
                    ui.monospace(format!("{:.1} m", (bounds.max[2] - bounds.min[2]).abs()));
                    ui.end_row();

                    ui.label("Collars");
                    ui.monospace(format!("{}", project.data.collars.len()));
                    ui.label("Surveys");
                    ui.monospace(format!("{}", project.data.surveys.len()));
                    ui.label("Assays");
                    ui.monospace(format!("{}", project.data.assays.len()));
                    ui.end_row();

                    ui.label("Lithologies");
                    ui.monospace(format!("{}", project.data.lithologies.len()));
                    ui.label("Outline points");
                    ui.monospace(format!("{}", project.metadata.license.outline.len()));
                    ui.label("Licence file");
                    ui.monospace(&project.metadata.license.path);
                    ui.end_row();
                });

            ui.add_space(12.0);
            ui.label(
                egui::RichText::new("Console log")
                    .size(13.0)
                    .color(ui.visuals().strong_text_color()),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if session.console.is_empty() {
                        ui.label("No log entries yet.");
                    } else {
                        for line in session.console.iter() {
                            ui.label(line);
                        }
                    }
                });
        });

    let viewport_rect = egui::CentralPanel::default()
        .frame(egui::Frame::none())
        .show(ctx, |_| {})
        .response
        .rect;

    let mut cursor_display = None;
    orbit_target.point = None;
    if let (Ok(window), Some((camera_transform, camera, controller))) =
        (window_query.get_single(), camera_query.iter().next())
    {
        draw_orientation_gizmo(ctx, viewport_rect, camera_transform);
        draw_azimuth_overlay(ctx, viewport_rect, camera_transform);
        draw_scale_bar_overlay(ctx, viewport_rect, camera_transform, camera, controller);

        if let Some(topography) = project.data.topography.as_ref() {
            if scene_layers.visible(SceneNodeId::Topography) {
                draw_topography_legend(ctx, viewport_rect, topography);
            }
        }

        if let Some((display, world_point)) = gather_cursor_info(
            ctx,
            viewport_rect,
            window,
            camera_transform,
            camera,
            project
                .data
                .topography
                .as_ref()
                .filter(|_| scene_layers.visible(SceneNodeId::Topography)),
        ) {
            orbit_target.point = Some(world_point);
            cursor_display = Some(display);
        }
    }

    if let Some(display) = cursor_display {
        draw_cursor_label(ctx, viewport_rect, &display);
        draw_cursor_crosshair(ctx, &display);
    }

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
                    ui.label("D/W/E/N/S: preset camera orientations");
                });
        });
}

#[derive(Component)]
struct WorkspaceSceneRoot;

#[derive(Resource, Default)]
struct WorkspaceSceneState {
    project_root: Option<PathBuf>,
    entities: HashMap<SceneNodeId, Entity>,
    materials: HashMap<SceneNodeId, Handle<StandardMaterial>>,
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
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    scene_layers: Res<SceneLayers>,
    roots: Query<Entity, With<WorkspaceSceneRoot>>,
    mut grid_settings: ResMut<GridSettings>,
) {
    let Some(project) = session.current.as_ref() else {
        commands.remove_resource::<LicenseOutline>();
        for (_, entity) in scene_state.entities.drain() {
            commands.entity(entity).despawn_recursive();
        }
        scene_state.materials.clear();
        scene_state.project_root = None;
        grid_settings.enabled = false;
        return;
    };

    if scene_state.project_root.as_ref() == Some(&project.root) {
        return;
    }

    for (_, entity) in scene_state.entities.drain() {
        commands.entity(entity).despawn_recursive();
    }
    scene_state.materials.clear();

    let Some(root_entity) = roots.iter().next() else {
        return;
    };

    let mut outline_points: Vec<Vec3> = project
        .metadata
        .license
        .outline
        .iter()
        .map(|coord| Vec3::new(coord[0] as f32, coord[2] as f32, coord[1] as f32))
        .collect();

    let bounds = &project.metadata.license.bounds;
    let center_x = ((bounds.min[0] + bounds.max[0]) * 0.5) as f32;
    let center_z = ((bounds.min[1] + bounds.max[1]) * 0.5) as f32;
    let span_x = (bounds.max[0] - bounds.min[0]).abs() as f32;
    let span_z = (bounds.max[1] - bounds.min[1]).abs() as f32;
    let max_span = span_x.max(span_z).max(10.0);
    let extent = (max_span * 0.75).min(10_000.0);
    let spacing_target = (max_span / 20.0).max(1.0);
    let mut plane_y = bounds.min[2] as f32;

    if outline_points.is_empty() {
        commands.remove_resource::<LicenseOutline>();
        grid_settings.enabled = false;
    } else {
        if let Some(topography) = project.data.topography.as_ref() {
            plane_y = topography.origin[1] as f32;
            for point in outline_points.iter_mut() {
                if let Some(height) = topography.sample_height(point.x as f64, point.z as f64) {
                    point.y = height;
                }
            }
        }

        let spacing = nice_scale_length(spacing_target).max(1.0);
        grid_settings.center = Vec3::new(center_x, plane_y, center_z);
        grid_settings.plane_y = plane_y;
        grid_settings.spacing = spacing;
        grid_settings.extent = extent;
        grid_settings.enabled = true;

        commands.insert_resource(LicenseOutline {
            points: outline_points,
        });

        if let Some((mut transform, mut controller)) = controller_query.iter_mut().next() {
            align_camera_to_bounds(
                &mut transform,
                &mut controller,
                &project.metadata.license.bounds,
            );
        }
    }

    if let Some(topography) = project.data.topography.as_ref() {
        let topography_state = scene_layers.state(SceneNodeId::Topography);
        if let Some((entity, material)) = spawn_topography(
            &mut commands,
            root_entity,
            &mut meshes,
            &mut materials,
            topography,
            topography_state.color,
            topography_state.visible,
        ) {
            scene_state.entities.insert(SceneNodeId::Topography, entity);
            scene_state
                .materials
                .insert(SceneNodeId::Topography, material);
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
    controller.target_focus = center;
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

fn draw_license_outline(
    outline: Option<Res<LicenseOutline>>,
    scene_layers: Res<SceneLayers>,
    mut gizmos: Gizmos,
) {
    if !scene_layers.visible(SceneNodeId::LicenceBoundary) {
        return;
    }

    if let Some(outline) = outline {
        if outline.points.len() < 2 {
            return;
        }

        let color = scene_layers.color(SceneNodeId::LicenceBoundary);

        for segment in outline.points.windows(2) {
            gizmos.line(segment[0], segment[1], color);
        }
        if let (Some(first), Some(last)) = (outline.points.first(), outline.points.last()) {
            if *first != *last {
                gizmos.line(*last, *first, color);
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

fn render_scene_tree(
    ui: &mut egui::Ui,
    project: &Project,
    scene_layers: &mut SceneLayers,
    zoom_events: &mut EventWriter<ZoomToNodeRequest>,
    delete_events: &mut EventWriter<DeleteSceneNodeRequest>,
) {
    {
        let state = scene_layers.state_mut(SceneNodeId::LicenceBoundary);
        let (changed, _) = scene_item_ui(
            ui,
            "Licence Boundary",
            state,
            || {
                zoom_events.send(ZoomToNodeRequest {
                    target: ZoomTarget::LicenceBoundary,
                });
            },
            false,
        );
        if changed {
            scene_layers.dirty = true;
        }
    }

    if project.data.topography.is_some() {
        let deleted = {
            let state = scene_layers.state_mut(SceneNodeId::Topography);
            let (changed, deleted) = scene_item_ui(
                ui,
                "Topography",
                state,
                || {
                    zoom_events.send(ZoomToNodeRequest {
                        target: ZoomTarget::Topography,
                    });
                },
                true,
            );
            if changed {
                scene_layers.dirty = true;
            }
            deleted
        };
        if deleted {
            delete_events.send(DeleteSceneNodeRequest {
                target: DeleteTarget::Topography,
            });
        }
    } else {
        ui.add_enabled(false, egui::Label::new("Topography (not generated)"));
    }

    ui.separator();
    ui.heading("Data Groups");
    for (label, node_id) in [
        ("Collars", SceneNodeId::Collars),
        ("Surveys", SceneNodeId::Surveys),
        ("Intervals", SceneNodeId::Intervals),
        ("Points", SceneNodeId::Points),
    ] {
        let state = scene_layers.state_mut(node_id);
        let (changed, _) = scene_item_ui(ui, label, state, || {}, false);
        if changed {
            scene_layers.dirty = true;
        }
    }

    ui.separator();
}

fn scene_item_ui<FZoom>(
    ui: &mut egui::Ui,
    label: &str,
    state: &mut SceneLayerState,
    zoom_fn: FZoom,
    allow_delete: bool,
) -> (bool, bool)
where
    FZoom: FnOnce(),
{
    let response = ui.selectable_label(false, label);
    let mut delete_requested = false;
    let mut changed = false;
    response.context_menu(|ui| {
        if ui
            .button(if state.visible { "Hide" } else { "Show" })
            .clicked()
        {
            state.visible = !state.visible;
            changed = true;
            ui.close_menu();
        }

        ui.horizontal(|ui| {
            ui.label("Color");
            let srgb = state.color.to_srgba();
            let mut rgb = [srgb.red, srgb.green, srgb.blue];
            if ui.color_edit_button_rgb(&mut rgb).changed() {
                state.color = Color::srgb(rgb[0], rgb[1], rgb[2]);
                changed = true;
            }
        });

        if ui.button("Zoom to object").clicked() {
            zoom_fn();
            ui.close_menu();
        }

        if allow_delete {
            ui.separator();
            if ui.button("Delete").clicked() {
                delete_requested = true;
                ui.close_menu();
            }
        }
    });

    (changed, delete_requested)
}

struct CursorDisplay {
    label: String,
    pointer_pos: egui::Pos2,
}

fn draw_orientation_gizmo(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    transform: &GlobalTransform,
) {
    let transform = transform.compute_transform();
    let size = egui::vec2(90.0, 90.0);
    let pos = egui::pos2(
        viewport_rect.max.x - size.x - 16.0,
        viewport_rect.max.y - size.y - 16.0,
    );
    egui::Area::new(egui::Id::new("orientation_gizmo"))
        .current_pos(pos)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let painter = ui.painter_at(rect);
            let center = rect.center();
            let radius = size.x.min(size.y) * 0.35;

            painter.circle_stroke(
                center,
                radius,
                egui::Stroke::new(
                    1.0,
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 100),
                ),
            );

            let view_rotation = transform.rotation.inverse();
            for (label, axis, color) in [
                ("X", Vec3::X, egui::Color32::from_rgb(220, 90, 70)),
                ("Y", Vec3::Y, egui::Color32::from_rgb(80, 200, 130)),
                ("Z", Vec3::Z, egui::Color32::from_rgb(90, 140, 240)),
            ] {
                let mut direction = view_rotation * axis;
                if direction.length_squared() > f32::EPSILON {
                    direction = direction.normalize();
                }
                let tip = center + egui::vec2(direction.x, -direction.y) * radius;
                let stroke = egui::Stroke::new(2.0, color);
                painter.line_segment([center, tip], stroke);
                painter.text(
                    tip + egui::vec2(0.0, -4.0),
                    egui::Align2::CENTER_BOTTOM,
                    label,
                    egui::FontId::proportional(13.0),
                    color,
                );
            }
        });
}

fn draw_azimuth_overlay(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    transform: &GlobalTransform,
) {
    let transform = transform.compute_transform();
    let forward = transform.forward();
    let horizontal = Vec2::new(forward.x, forward.z);
    if horizontal.length_squared() < f32::EPSILON {
        return;
    }
    let mut azimuth = horizontal.x.atan2(horizontal.y).to_degrees();
    if azimuth < 0.0 {
        azimuth += 360.0;
    }

    let pos = egui::pos2(viewport_rect.min.x + 16.0, viewport_rect.min.y + 16.0);
    egui::Area::new(egui::Id::new("azimuth_overlay"))
        .current_pos(pos)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(format!("Azimuth {:03.0}°", azimuth))
                    .strong()
                    .color(egui::Color32::from_rgb(230, 230, 230)),
            );
        });
}

fn draw_scale_bar_overlay(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    transform: &GlobalTransform,
    camera: &Camera,
    controller: &CameraController,
) {
    let sample_length = 10.0;
    let Some(start) = camera.world_to_viewport(transform, controller.focus) else {
        return;
    };
    let Some(end) = camera.world_to_viewport(transform, controller.focus + Vec3::X * sample_length)
    else {
        return;
    };

    let pixel_length = (end.x - start.x).abs();
    if pixel_length <= f32::EPSILON {
        return;
    }

    let world_per_pixel = sample_length / pixel_length;
    let target_pixels = 120.0;
    let desired_world = world_per_pixel * target_pixels;
    let nice_world = nice_scale_length(desired_world);
    if nice_world <= 0.0 {
        return;
    }

    let bar_pixels = nice_world / world_per_pixel;
    let pixels_per_point = ctx.pixels_per_point();
    let bar_points = bar_pixels / pixels_per_point;
    let label = if nice_world >= 1000.0 {
        format!("{:.1} km", nice_world / 1000.0)
    } else {
        format!("{:.0} m", nice_world)
    };

    let pos = egui::pos2(viewport_rect.min.x + 16.0, viewport_rect.max.y - 56.0);
    egui::Area::new(egui::Id::new("scale_bar_overlay"))
        .current_pos(pos)
        .show(ctx, |ui| {
            let width = bar_points + 40.0;
            let height = 40.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            let line_y = rect.max.y - 12.0;
            let start_pos = egui::pos2(rect.min.x + 8.0, line_y);
            let end_pos = egui::pos2(start_pos.x + bar_points, line_y);
            let stroke = egui::Stroke::new(2.0, egui::Color32::from_rgb(230, 230, 230));

            painter.line_segment([start_pos, end_pos], stroke);
            painter.line_segment([start_pos, start_pos + egui::vec2(0.0, -6.0)], stroke);
            painter.line_segment([end_pos, end_pos + egui::vec2(0.0, -6.0)], stroke);
            painter.text(
                egui::pos2(start_pos.x + bar_points * 0.5, start_pos.y - 8.0),
                egui::Align2::CENTER_BOTTOM,
                label,
                egui::FontId::proportional(14.0),
                egui::Color32::from_rgb(230, 230, 230),
            );
        });
}

fn draw_topography_legend(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    topography: &TopographyData,
) {
    let width = 260.0;
    let height = 52.0;
    let pos = egui::pos2(
        viewport_rect.center().x - width * 0.5,
        viewport_rect.max.y - height - 20.0,
    );

    egui::Area::new(egui::Id::new("topography_legend"))
        .current_pos(pos)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            let gradient_rect = egui::Rect::from_min_size(
                rect.min + egui::vec2(12.0, 18.0),
                egui::vec2(width - 24.0, 16.0),
            );

            let segments = 128;
            for i in 0..segments {
                let t0 = i as f32 / segments as f32;
                let t1 = (i + 1) as f32 / segments as f32;
                let color = legend_color((t0 + t1) * 0.5);
                let x0 = egui::lerp(gradient_rect.x_range(), t0);
                let x1 = egui::lerp(gradient_rect.x_range(), t1);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, gradient_rect.min.y),
                        egui::pos2(x1, gradient_rect.max.y),
                    ),
                    egui::Rounding::ZERO,
                    color,
                );
            }
            painter.rect_stroke(
                gradient_rect,
                egui::Rounding::same(2.0),
                egui::Stroke::new(1.0, egui::Color32::from_rgb(240, 240, 240)),
            );

            painter.text(
                gradient_rect.left_top() - egui::vec2(0.0, 6.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{:.0} m", topography.min_height),
                egui::FontId::monospace(12.0),
                egui::Color32::from_rgb(230, 230, 230),
            );
            painter.text(
                gradient_rect.right_top() - egui::vec2(0.0, 6.0),
                egui::Align2::RIGHT_BOTTOM,
                format!("{:.0} m", topography.max_height),
                egui::FontId::monospace(12.0),
                egui::Color32::from_rgb(230, 230, 230),
            );
        });
}

fn legend_color(t: f32) -> egui::Color32 {
    let stops = [
        (0.0, (0.0, 0.2, 0.5)),
        (0.25, (0.0, 0.4, 0.1)),
        (0.5, (0.6, 0.6, 0.0)),
        (0.75, (0.6, 0.3, 0.05)),
        (1.0, (0.95, 0.95, 0.95)),
    ];

    let mut last = stops[0];
    for &(stop, color) in &stops {
        if t <= stop {
            let span = stop - last.0;
            let local_t = if span.abs() < f32::EPSILON {
                0.0
            } else {
                ((t - last.0) / span).clamp(0.0, 1.0)
            };
            let (r0, g0, b0) = last.1;
            let (r1, g1, b1) = color;
            let r = r0 + (r1 - r0) * local_t;
            let g = g0 + (g1 - g0) * local_t;
            let b = b0 + (b1 - b0) * local_t;
            return egui::Color32::from_rgb(
                (r * 255.0) as u8,
                (g * 255.0) as u8,
                (b * 255.0) as u8,
            );
        }
        last = (stop, color);
    }

    let (r, g, b) = stops.last().unwrap().1;
    egui::Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

fn gather_cursor_info(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    window: &Window,
    transform: &GlobalTransform,
    camera: &Camera,
    topography: Option<&TopographyData>,
) -> Option<(CursorDisplay, Vec3)> {
    let topo = topography?;
    let cursor_pos = window.cursor_position()?;
    let pixels_per_point = ctx.pixels_per_point();
    let pointer_pos = egui::pos2(
        cursor_pos.x / pixels_per_point,
        cursor_pos.y / pixels_per_point,
    );
    if !viewport_rect.contains(pointer_pos) {
        return None;
    }

    let ray = camera.viewport_to_world(transform, cursor_pos)?;
    let origin: Vec3 = ray.origin.into();
    let direction: Vec3 = ray.direction.into();
    if direction.y.abs() <= 1e-5 {
        return None;
    }
    let distance = (topo.origin[1] as f32 - origin.y) / direction.y;
    if distance <= 0.0 {
        return None;
    }
    let world_point = origin + direction * distance;
    let easting = world_point.x;
    let northing = world_point.z;
    let height = sample_topography_height(topo, easting, northing)?;

    let display = CursorDisplay {
        label: format!("E {:.2} m  N {:.2} m  Z {:.2} m", easting, northing, height),
        pointer_pos,
    };

    Some((display, world_point))
}

fn draw_cursor_label(ctx: &egui::Context, viewport_rect: egui::Rect, display: &CursorDisplay) {
    let pos = egui::pos2(viewport_rect.max.x - 220.0, viewport_rect.min.y + 16.0);
    egui::Area::new(egui::Id::new("cursor_overlay"))
        .current_pos(pos)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(&display.label)
                    .monospace()
                    .color(egui::Color32::from_rgb(230, 230, 230)),
            );
        });
}

fn draw_cursor_crosshair(ctx: &egui::Context, display: &CursorDisplay) {
    let size = 6.0;
    let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("cursor_crosshair"));
    let painter = ctx.layer_painter(layer);
    let center = display.pointer_pos;
    painter.line_segment(
        [
            egui::pos2(center.x - size, center.y),
            egui::pos2(center.x + size, center.y),
        ],
        egui::Stroke::new(1.5, egui::Color32::from_rgb(230, 230, 230)),
    );
    painter.line_segment(
        [
            egui::pos2(center.x, center.y - size),
            egui::pos2(center.x, center.y + size),
        ],
        egui::Stroke::new(1.5, egui::Color32::from_rgb(230, 230, 230)),
    );
}

fn nice_scale_length(length: f32) -> f32 {
    if length <= 0.0 {
        return 0.0;
    }
    let exponent = length.log10().floor();
    let base = length / 10f32.powf(exponent);
    let nice_base = if base < 1.5 {
        1.0
    } else if base < 3.5 {
        2.0
    } else if base < 7.5 {
        5.0
    } else {
        10.0
    };
    nice_base * 10f32.powf(exponent)
}

fn sample_topography_height(
    topography: &TopographyData,
    world_x: f32,
    world_z: f32,
) -> Option<f32> {
    if topography.grid_size[0] < 2 || topography.grid_size[1] < 2 {
        return None;
    }

    let rel_x = (world_x - topography.origin[0] as f32) / topography.resolution;
    let rel_z = (world_z - topography.origin[2] as f32) / topography.resolution;

    if rel_x < 0.0
        || rel_z < 0.0
        || rel_x > (topography.grid_size[0] - 1) as f32
        || rel_z > (topography.grid_size[1] - 1) as f32
    {
        return None;
    }

    let x0 = rel_x.floor() as usize;
    let z0 = rel_z.floor() as usize;
    let x1 = (x0 + 1).min(topography.grid_size[0] - 1);
    let z1 = (z0 + 1).min(topography.grid_size[1] - 1);
    let tx = rel_x - x0 as f32;
    let tz = rel_z - z0 as f32;

    let width = topography.grid_size[0];
    let idx = |x: usize, z: usize| z * width + x;

    let h00 = topography.heights[idx(x0, z0)];
    let h10 = topography.heights[idx(x1, z0)];
    let h01 = topography.heights[idx(x0, z1)];
    let h11 = topography.heights[idx(x1, z1)];

    if !(h00.is_finite() && h10.is_finite() && h01.is_finite() && h11.is_finite()) {
        return None;
    }

    let h0 = h00 * (1.0 - tx) + h10 * tx;
    let h1 = h01 * (1.0 - tx) + h11 * tx;
    let relative_height = h0 * (1.0 - tz) + h1 * tz;

    Some(topography.origin[1] as f32 + relative_height)
}

fn show_earthdata_settings(ctx: &egui::Context, creds: &mut EarthdataCredentials) {
    if let Some(message) = take_earthdata_login_prompt() {
        if !creds.settings_open {
            creds.edited_username = creds.username.clone().unwrap_or_default();
            creds.edited_password = creds.password.clone().unwrap_or_default();
        }
        creds.pending_message = Some(message);
        creds.settings_open = true;
    }

    egui::Area::new(egui::Id::new("earthdata_settings_button"))
        .anchor(egui::Align2::RIGHT_TOP, (-16.0, 16.0))
        .show(ctx, |ui| {
            if ui
                .add(
                    egui::Button::new("⚙")
                        .frame(false)
                        .min_size(egui::vec2(22.0, 22.0)),
                )
                .clicked()
            {
                creds.edited_username = creds.username.clone().unwrap_or_default();
                creds.edited_password = creds.password.clone().unwrap_or_default();
                creds.pending_message = None;
                creds.settings_open = true;
            }
        });

    if creds.settings_open {
        egui::Window::new("Earthdata Credentials")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_min_width(320.0);
                ui.label("NASA Earthdata credentials are required to download SRTM tiles directly from the source.");
                if let Some(message) = creds.pending_message.as_ref() {
                    ui.add_space(8.0);
                    ui.colored_label(egui::Color32::from_rgb(220, 80, 80), message);
                }
                ui.add_space(8.0);
                ui.label("Username (email)");
                ui.text_edit_singleline(&mut creds.edited_username);
                ui.label("Password");
                ui.add(
                    egui::TextEdit::singleline(&mut creds.edited_password)
                        .password(true)
                        .desired_width(220.0),
                );
                ui.checkbox(&mut creds.remember_me, "Remember me on this device");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        let user = creds.edited_username.trim().to_owned();
                        let pass = creds.edited_password.trim().to_owned();
                        creds.username = if user.is_empty() { None } else { Some(user) };
                        creds.password = if pass.is_empty() { None } else { Some(pass) };
                        creds.persist();
                        creds.apply_to_env();
                        creds.pending_message = None;
                        creds.settings_open = false;
                    }
                    if ui.button("Cancel").clicked() {
                        creds.settings_open = false;
                    }
                });
            });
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
