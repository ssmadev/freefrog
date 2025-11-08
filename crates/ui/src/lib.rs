//! bevy_egui based UI panels and layout systems.

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts};
use freefrog_io::project::{
    create_project, load_project, Project, ProjectMetadata, ProjectNode, ProjectNodeKind,
};
use shared::FreeFrogError;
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
}

#[derive(Resource, Default)]
struct NewProjectWizard {
    open: bool,
    name: String,
    base_dir: Option<PathBuf>,
    epsg: String,
    units: String,
    error: Option<String>,
}

#[derive(Event)]
struct OpenProjectRequest {
    path: PathBuf,
}

#[derive(Event)]
struct CreateProjectRequest {
    base_dir: PathBuf,
    name: String,
    epsg: u32,
    units: String,
}

impl Plugin for FreeFrogUiPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(UiState::Splash)
            .insert_resource(ProjectSession::default())
            .insert_resource(NewProjectWizard {
                epsg: "32632".to_string(),
                units: "m".to_string(),
                ..Default::default()
            })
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
            .add_systems(Update, workspace_ui.run_if(in_state(UiState::Workspace)));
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
    let ctx = contexts.ctx_mut();
    egui::CentralPanel::default()
        .frame(egui::Frame::none())
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(100.0);
                ui.heading("FreeFrog GEO");
                ui.add_space(12.0);
                ui.label("GEOSEEK - SSMA ortaklığında, Yağız GÜL tarafından programlanmıştır.");
                ui.add_space(24.0);
                ui.label("Rust + Bevy ile güçlendirilmiştir.");
            });
        });
}

fn welcome_ui(
    mut contexts: EguiContexts,
    mut new_project: ResMut<NewProjectWizard>,
    session: Res<ProjectSession>,
    mut open_events: EventWriter<OpenProjectRequest>,
) {
    let ctx = contexts.ctx_mut();
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.vertical(|ui| {
            ui.heading("FreeFrog GEO'ya hoş geldiniz");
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
                ui.label("Henüz kayıtlı proje yok.");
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

    let mut should_close = false;
    egui::Window::new("New Project")
        .collapsible(false)
        .resizable(false)
        .show(contexts.ctx_mut(), |ui| {
            ui.label("Project Name");
            ui.text_edit_singleline(&mut wizard.name);
            ui.add_space(8.0);

            ui.label("Base Directory");
            ui.horizontal(|ui| {
                let display = wizard
                    .base_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Select a directory…".to_string());
                ui.label(display);
                if ui.button("Browse…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        wizard.base_dir = Some(path);
                    }
                }
            });

            ui.add_space(8.0);

            ui.label("EPSG Code");
            ui.text_edit_singleline(&mut wizard.epsg);
            ui.label("Units");
            ui.text_edit_singleline(&mut wizard.units);

            if let Some(error) = &wizard.error {
                ui.add_space(8.0);
                ui.colored_label(egui::Color32::RED, error);
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Create").clicked() {
                    if wizard.name.trim().is_empty() {
                        wizard.error = Some("Lütfen proje adı girin.".into());
                        return;
                    }
                    if wizard.base_dir.is_none() {
                        wizard.error = Some("Lütfen ana dizini seçin.".into());
                        return;
                    }
                    match wizard.epsg.parse::<u32>() {
                        Ok(epsg) => {
                            let base_dir = wizard.base_dir.clone().unwrap();
                            create_events.send(CreateProjectRequest {
                                base_dir,
                                name: wizard.name.trim().to_owned(),
                                epsg,
                                units: wizard.units.trim().to_owned(),
                            });
                            should_close = true;
                        }
                        Err(_) => {
                            wizard.error = Some("EPSG değeri sayı olmalıdır.".into());
                        }
                    }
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
        wizard.base_dir = None;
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
                session.status = Some(format!("Project '{}' loaded.", project.metadata.name));
                update_recent(&mut session.recent, &project.root);
                session.current = Some(project);
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                session.status = Some(format!("Proje yüklenemedi: {}", human_error(err)));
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
        let target = event.base_dir.join(&event.name);
        let metadata = ProjectMetadata {
            name: event.name.clone(),
            epsg: event.epsg,
            units: event.units.clone(),
        };
        match create_project(&target, metadata) {
            Ok(project) => {
                session.status = Some(format!(
                    "Yeni proje oluşturuldu: '{}'",
                    project.metadata.name
                ));
                update_recent(&mut session.recent, &project.root);
                session.current = Some(project);
                next_state.set(UiState::Workspace);
            }
            Err(err) => {
                session.status = Some(format!("Proje oluşturulamadı: {}", human_error(err)));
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
                        "Save iş akışı henüz hazır değil; ilerleyen sürümlerde eklenecek.".into(),
                    );
                    ui.close_menu();
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.button("Preferences").clicked() {
                    session.status = Some("Preferences paneli yakında eklenecek.".into());
                    ui.close_menu();
                }
            });
        });
    });

    egui::TopBottomPanel::top("workspace_header").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading(&project.metadata.name);
            ui.separator();
            ui.label(format!("EPSG: {}", project.metadata.epsg));
            ui.label(format!("Units: {}", project.metadata.units));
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

            ui.label(format!("Collars: {}", project.data.collars.len()));
            ui.label(format!("Surveys: {}", project.data.surveys.len()));
            ui.label(format!("Assays: {}", project.data.assays.len()));
            ui.label(format!("Lithologies: {}", project.data.lithologies.len()));

            ui.add_space(12.0);
            if ui.button("Plan Drillhole").clicked() {
                session.status =
                    Some("Drillhole planlama paneli henüz hazır değil; veri iş akışından sonra eklenecek."
                        .into());
            }
            if ui.button("Add GIS Data").clicked() {
                session.status =
                    Some("GIS veri içe aktarma iş akışı planlama aşamasında.".into());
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

    egui::CentralPanel::default().show(ctx, |ui| {
        ui.add_space(8.0);
        ui.label("Demonstrasyon sahnesi yüklenmiş durumda; placeholder küp sahneyi temsil ediyor.");
        ui.label("Sürükle-bırak ve kuyu görselleştirme iş akışları bu alanda devreye girecek.");
    });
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

fn update_recent(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|p| p != path);
    recent.insert(0, path.to_path_buf());
    if recent.len() > 8 {
        recent.truncate(8);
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
