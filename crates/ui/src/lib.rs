use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts};
use directories::ProjectDirs;
use egui::epaint::Hsva;
use freefrog_io::project::{
    create_project, load_project, BoundingBox, Project, ProjectNode, ProjectNodeKind,
};
use freefrog_viz::{spawn_topography, CameraController};
use shared::{drain_progress_logs, FreeFrogError};
use std::collections::VecDeque;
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

fn splash_ui(mut contexts: EguiContexts) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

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
) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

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
                        "Saving workflow is not yet implemented; coming in a future release."
                            .into(),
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
                bounds.min[2], bounds.max[2]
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
            match &project.data.topography {
                Some(topography) => {
                    ui.label(
                        egui::RichText::new("Topography")
                            .size(14.0)
                            .color(ui.visuals().strong_text_color()),
                    );
                    ui.label(format!(
                        "Grid: {} × {} @ {:.0} m",
                        topography.grid_size[0], topography.grid_size[1], topography.resolution
                    ));
                    ui.label(format!(
                        "Elevation range: {:.1} – {:.1} m",
                        topography.min_height, topography.max_height
                    ));
                }
                None => {
                    ui.label(
                        egui::RichText::new(
                            "Topography not yet available. Check console logs for details.",
                        )
                        .italics(),
                    );
                }
            }

            ui.add_space(12.0);
            if ui.button("Plan Drillhole").clicked() {
                session.status = Some(
                    "Drillhole planning is on the roadmap; workflow integration is coming soon."
                        .into(),
                );
            }
            if ui.button("Add GIS Data").clicked() {
                session.status = Some("GIS import pipeline is under design.".into());
            }
            ui.add_space(8.0);
            if ui.button("← Back to Welcome").clicked() {
                next_state.set(UiState::Welcome);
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
    topography_entity: Option<Entity>,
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
    roots: Query<Entity, With<WorkspaceSceneRoot>>,
) {
    let Some(project) = session.current.as_ref() else {
        commands.remove_resource::<LicenseOutline>();
        if let Some(entity) = scene_state.topography_entity.take() {
            commands.entity(entity).despawn_recursive();
        }
        scene_state.project_root = None;
        return;
    };

    if scene_state.project_root.as_ref() == Some(&project.root) {
        return;
    }

    if let Some(entity) = scene_state.topography_entity.take() {
        commands.entity(entity).despawn_recursive();
    }

    let Some(root_entity) = roots.iter().next() else {
        return;
    };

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

    scene_state.project_root = Some(project.root.clone());

    if let Some(topography) = project.data.topography.as_ref() {
        if let Some(entity) = spawn_topography(
            &mut commands,
            root_entity,
            &mut meshes,
            &mut materials,
            topography,
        ) {
            scene_state.topography_entity = Some(entity);
        }
    }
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
