fn load_logo_texture(
    ctx: &egui::Context,
    cache: &mut LogoTexture,
    alpha: f32,
    key: &'static str,
) -> (egui::TextureId, egui::Vec2) {
    let needs_reload = cache
        .handle
        .as_ref()
        .map_or(true, |_| (cache.alpha - alpha).abs() > f32::EPSILON);

    if needs_reload {
        let (rgba, width, height) = branding::ui_logo_rgba(alpha);
        let mut image = egui::ColorImage::new(
            [width as usize, height as usize],
            egui::Color32::TRANSPARENT,
        );
        for (idx, pixel) in image.pixels.iter_mut().enumerate() {
            let base = idx * 4;
            *pixel = egui::Color32::from_rgba_unmultiplied(
                rgba[base],
                rgba[base + 1],
                rgba[base + 2],
                rgba[base + 3],
            );
        }
        let handle = ctx.load_texture(
            key,
            egui::ImageData::Color(image.into()),
            egui::TextureOptions::LINEAR,
        );
        cache.handle = Some(handle);
        cache.size = egui::vec2(width as f32, height as f32);
        cache.alpha = alpha;
    }

    let handle = cache
        .handle
        .as_ref()
        .expect("logo texture should be loaded");
    (handle.id(), cache.size)
}

use bevy::math::primitives::{Cuboid, Cylinder, Sphere};
use bevy::prelude::*;
use bevy::render::alpha::AlphaMode;
use bevy::window::PrimaryWindow;
use bevy_egui::{egui, EguiContexts};
use directories::ProjectDirs;
use egui::{epaint::Hsva, TextureHandle};
use freefrog_geodata::{CollarRecord, SurveyRecord};
use freefrog_io::project::{
    create_project, create_project_checkpoint, load_project, BoundingBox, Project,
};
use freefrog_io::remove_topography;
use freefrog_io::terrain::{generate_satellite_imagery, generate_topography};
use freefrog_io::TopographyData;
use image;
use freefrog_viz::{
    spawn_topography, CameraController, GridSettings, MainCamera, MouseControlSettings,
    OrbitCameraTarget, SunLightSettings,
};
use serde::{Deserialize, Serialize};
use serde_json;
use shared::{
    branding::{self, PRODUCT_NAME, PRODUCT_SHORT, STORAGE_APP_NAME, STORAGE_DOMAIN, STORAGE_ORG},
    drain_progress_logs,
    drilling::{
        CollarLocation, Drillhole, DrillholeStatus, DrillingCrew, DrillingProject, Rig,
        ShiftLength, ShiftPlan, ShiftSlot, MudPumpPosition, SurveyPoint, IntervalGroup, IntervalRecord, IntervalVisualization,
    },
    take_earthdata_login_prompt, FreeFrogError,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use csv::Writer;
use zip::{write::FileOptions, CompressionMethod, ZipWriter};
const VERSION: &str = env!("CARGO_PKG_VERSION");
const LEGACY_STORAGE_ORG: &str = "FreeFrog";
const LEGACY_STORAGE_APP: &str = "FreeFrog GEO";
const DRILLING_DATA_FILE: &str = "drilling.json";

pub struct GeoseekUiPlugin;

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

        if let Some(dirs) = ProjectDirs::from(STORAGE_DOMAIN, STORAGE_ORG, STORAGE_APP_NAME) {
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

        if session.recent.is_empty() {
            if let Some(legacy_dirs) =
                ProjectDirs::from(STORAGE_DOMAIN, LEGACY_STORAGE_ORG, LEGACY_STORAGE_APP)
            {
                let legacy_path = legacy_dirs
                    .data_local_dir()
                    .to_path_buf()
                    .join("recent_projects.json");
                if let Ok(file) = File::open(&legacy_path) {
                    if let Ok(recent) = serde_json::from_reader::<_, Vec<PathBuf>>(file) {
                        session.recent = recent.into_iter().filter(|path| path.exists()).collect();
                    }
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

        if let Some(dirs) = ProjectDirs::from(STORAGE_DOMAIN, STORAGE_ORG, STORAGE_APP_NAME) {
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

        if creds.username.is_none() && creds.password.is_none() {
            if let Some(legacy_dirs) =
                ProjectDirs::from(STORAGE_DOMAIN, LEGACY_STORAGE_ORG, LEGACY_STORAGE_APP)
            {
                let legacy_path = legacy_dirs
                    .data_local_dir()
                    .to_path_buf()
                    .join("earthdata_credentials.json");
                if let Ok(file) = File::open(&legacy_path) {
                    if let Ok(stored) = serde_json::from_reader::<_, StoredCredentials>(file) {
                        creds.username = stored.username;
                        creds.password = stored.password;
                        creds.remember_me = true;
                    }
                }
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

#[derive(Default)]
struct LogoTexture {
    handle: Option<TextureHandle>,
    size: egui::Vec2,
    alpha: f32,
}

type WelcomeLogoTexture = LogoTexture;
type WorkspaceLogoTexture = LogoTexture;

#[derive(Hash, Eq, PartialEq, Clone, Copy)]
enum SceneNodeId {
    LicenceBoundary,
    Topography,
    SatelliteImagery,
    Drillholes,
    Collars,
    Surveys,
    Intervals,
    Points,
}

#[derive(Clone, Serialize, Deserialize)]
struct SceneLayerState {
    visible: bool,
    #[serde(with = "color_serde")]
    color: Color,
    use_color_gradient: bool, // For topography: enable height-based color gradient
}

// Helper module for Color serialization
mod color_serde {
    use bevy::prelude::Color;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(color: &Color, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let srgba = color.to_srgba();
        [srgba.red, srgba.green, srgba.blue, srgba.alpha].serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Color, D::Error>
    where
        D: Deserializer<'de>,
    {
        let [r, g, b, a] = <[f32; 4]>::deserialize(deserializer)?;
        Ok(Color::srgba(r, g, b, a))
    }
}

impl SceneLayerState {
    fn new(visible: bool, color: Color) -> Self {
        Self { 
            visible, 
            color,
            use_color_gradient: true, // Default to true for topography
        }
    }
    
    fn new_with_gradient(visible: bool, color: Color, use_color_gradient: bool) -> Self {
        Self { 
            visible, 
            color,
            use_color_gradient,
        }
    }
}

#[derive(Resource)]
struct SceneLayers {
    nodes: HashMap<SceneNodeId, SceneLayerState>,
    dirty: bool,
    needs_remesh: bool, // True when topography mesh needs to be rebuilt (color gradient or texture change)
    storage_path: Option<PathBuf>,
}

#[derive(Clone, Copy)]
struct DrillholeVisualStyle {
    color: Color,
    opacity: f32,
    trace_radius: f32,
    use_cylinder: bool,
}

impl Default for DrillholeVisualStyle {
    fn default() -> Self {
        Self {
            color: Color::srgb(0.18, 0.7, 1.0),
            opacity: 1.0,
            trace_radius: 0.18,
            use_cylinder: false,
        }
    }
}

#[derive(Resource)]
struct DrillingWorkspace {
    projects: Vec<DrillingProject>,
    loaded_projects: HashSet<u64>,
    project_styles: HashMap<u64, DrillholeVisualStyle>,
    next_project_id: u64,
    next_drillhole_id: u64,
    next_rig_id: u64,
    next_crew_id: u64,
    next_interval_group_id: u64,
    version: u64,
    dirty: bool,
}

impl Default for DrillingWorkspace {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            loaded_projects: HashSet::new(),
            project_styles: HashMap::new(),
            next_project_id: 1,
            next_drillhole_id: 1,
            next_rig_id: 1,
            next_crew_id: 1,
            next_interval_group_id: 1,
            version: 1,
            dirty: false,
        }
    }
}

impl DrillingWorkspace {
    fn create_project(&mut self, name: String, prefix: String) -> &mut DrillingProject {
        let id = self.next_project_id;
        self.next_project_id += 1;
        self.projects
            .push(DrillingProject::new(id, name, prefix.to_uppercase()));
        self.project_styles
            .insert(id, DrillholeVisualStyle::default());
        self.mark_changed();
        self.projects.last_mut().unwrap()
    }

    fn remove_project(&mut self, id: u64) -> Option<DrillingProject> {
        self.loaded_projects.remove(&id);
        self.project_styles.remove(&id);
        let removed = if let Some(idx) = self.projects.iter().position(|p| p.id == id) {
            Some(self.projects.remove(idx))
        } else {
            None
        };
        if removed.is_some() {
            self.mark_changed();
        }
        removed
    }

    fn next_drillhole_id(&mut self) -> u64 {
        let id = self.next_drillhole_id;
        self.next_drillhole_id += 1;
        id
    }

    fn next_rig_id(&mut self) -> u64 {
        let id = self.next_rig_id;
        self.next_rig_id += 1;
        id
    }

    fn next_crew_id(&mut self) -> u64 {
        let id = self.next_crew_id;
        self.next_crew_id += 1;
        id
    }
    
    fn next_interval_group_id(&mut self) -> u64 {
        let id = self.next_interval_group_id;
        self.next_interval_group_id += 1;
        id
    }

    fn mark_changed(&mut self) {
        self.dirty = true;
        self.version = self.version.wrapping_add(1);
    }

    fn project_style(&self, id: u64) -> DrillholeVisualStyle {
        self.project_styles.get(&id).cloned().unwrap_or_default()
    }

    fn project_style_mut(&mut self, id: u64) -> &mut DrillholeVisualStyle {
        self.project_styles
            .entry(id)
            .or_insert_with(DrillholeVisualStyle::default)
    }

    fn dirty(&self) -> bool {
        self.dirty
    }

    fn reset(&mut self) {
        let next_version = self.version.wrapping_add(1);
        *self = Self::default();
        self.version = next_version;
        self.dirty = false;
    }

    fn save_if_dirty(&mut self, project_root: &Path) -> io::Result<bool> {
        if !self.dirty {
            return Ok(false);
        }
        self.save_to_disk(project_root)?;
        self.dirty = false;
        Ok(true)
    }

    fn save_to_disk(&self, project_root: &Path) -> io::Result<()> {
        let path = project_root.join(DRILLING_DATA_FILE);
        let persisted = PersistedDrillingWorkspace::from(self);
        let file = File::create(path)?;
        serde_json::to_writer_pretty(file, &persisted)
            .map_err(|err| io::Error::new(ErrorKind::Other, err))
    }

    fn load_from_disk(&mut self, project_root: &Path) -> io::Result<bool> {
        let path = project_root.join(DRILLING_DATA_FILE);
        if !path.exists() {
            self.reset();
            return Ok(false);
        }

        let file = File::open(path)?;
        let persisted: PersistedDrillingWorkspace = serde_json::from_reader(file)
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;

        self.projects = persisted.projects;
        self.loaded_projects = persisted.loaded_projects.into_iter().collect();
        self.project_styles = persisted
            .project_styles
            .into_iter()
            .map(|(id, style)| (id, style.into()))
            .collect();
        self.loaded_projects
            .retain(|id| self.projects.iter().any(|project| project.id == *id));
        self.next_project_id = persisted.next_project_id;
        self.next_drillhole_id = persisted.next_drillhole_id;
        self.next_rig_id = persisted.next_rig_id;
        self.next_crew_id = persisted.next_crew_id;
        self.version = self.version.wrapping_add(1);
        self.dirty = false;

        for project in &self.projects {
            self.project_styles
                .entry(project.id)
                .or_insert_with(DrillholeVisualStyle::default);
        }

        Ok(true)
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedDrillingWorkspace {
    projects: Vec<DrillingProject>,
    loaded_projects: Vec<u64>,
    project_styles: HashMap<u64, PersistedDrillholeStyle>,
    next_project_id: u64,
    next_drillhole_id: u64,
    next_rig_id: u64,
    next_crew_id: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedDrillholeStyle {
    color: [f32; 3],
    opacity: f32,
    trace_radius: f32,
    use_cylinder: bool,
}

impl From<&DrillingWorkspace> for PersistedDrillingWorkspace {
    fn from(workspace: &DrillingWorkspace) -> Self {
        Self {
            projects: workspace.projects.clone(),
            loaded_projects: workspace.loaded_projects.iter().copied().collect(),
            project_styles: workspace
                .project_styles
                .iter()
                .map(|(id, style)| (*id, PersistedDrillholeStyle::from(style)))
                .collect(),
            next_project_id: workspace.next_project_id,
            next_drillhole_id: workspace.next_drillhole_id,
            next_rig_id: workspace.next_rig_id,
            next_crew_id: workspace.next_crew_id,
        }
    }
}

impl From<&DrillholeVisualStyle> for PersistedDrillholeStyle {
    fn from(style: &DrillholeVisualStyle) -> Self {
        let srgba = style.color.to_srgba();
        Self {
            color: [srgba.red, srgba.green, srgba.blue],
            opacity: style.opacity,
            trace_radius: style.trace_radius,
            use_cylinder: style.use_cylinder,
        }
    }
}

impl From<PersistedDrillholeStyle> for DrillholeVisualStyle {
    fn from(data: PersistedDrillholeStyle) -> Self {
        let [r, g, b] = data.color;
        Self {
            color: Color::srgb(r, g, b),
            opacity: data.opacity.clamp(0.05, 1.0),
            trace_radius: data.trace_radius.clamp(0.02, 2.5),
            use_cylinder: data.use_cylinder,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum DataTableKind {
    Collar,
    Survey,
    Interval,
    Point,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TableWindowKey {
    project_id: u64,
    kind: DataTableKind,
}

impl TableWindowKey {
    fn new(project_id: u64, kind: DataTableKind) -> Self {
        Self { project_id, kind }
    }
}

#[derive(Resource)]
struct DrillholeUiState {
    new_project_name: String,
    new_project_prefix: String,
    selected_project: Option<u64>,
    editor_project: Option<u64>,
    rig_settings_open: bool,
    drillhole_form: DrillholeFormState,
    rig_form: RigFormState,
    awaiting_pick: bool,
    style_editor: Option<DrillholeStyleEditor>,
    open_data_tables: HashSet<TableWindowKey>,
    setup_coords_window: Option<SetupCoordsWindow>,
    interval_group_editor: Option<IntervalGroupEditor>,
    visible_interval_group: Option<(u64, u64)>, // (project_id, group_id)
    preview_interval_group: Option<(u64, u64)>, // (project_id, group_id) for preview window
}

#[derive(Clone)]
struct IntervalGroupEditor {
    project_id: u64,
    group_id: Option<u64>, // None for new, Some(id) for edit
    name: String,
    custom_columns: Vec<String>,
    open: bool,
    // Visualization settings
    color_column: Option<String>,
    min_value: Option<f32>,
    max_value: Option<f32>,
    opacity: f32,
    thickness: f32,
}

#[derive(Clone)]
struct SetupCoordsWindow {
    project_id: u64,
    drillhole_id: u64,
    open: bool,
}

struct DrillholeFormState {
    name: String,
    easting: f32,
    northing: f32,
    elevation: f32,
    azimuth: f32,
    dip: f32,
    planned_depth: f32,
    status_index: usize,
    rig_selection: Option<u64>,
    crew_selection: Option<u64>,
    use_cursor_height: bool,
    edit_id: Option<u64>,
}

impl DrillholeFormState {
    fn reset(&mut self) {
        self.name.clear();
        self.easting = 0.0;
        self.northing = 0.0;
        self.elevation = 0.0;
        self.azimuth = 0.0;
        self.dip = -90.0;
        self.planned_depth = 120.0;
        self.status_index = 0;
        self.rig_selection = None;
        self.crew_selection = None;
        self.use_cursor_height = true;
        self.edit_id = None;
    }

    fn populate_from(&mut self, drillhole: &Drillhole) {
        self.name = drillhole.name.clone();
        self.easting = drillhole.collar.easting;
        self.northing = drillhole.collar.northing;
        self.elevation = drillhole.collar.elevation;
        self.azimuth = drillhole.azimuth_deg;
        self.dip = drillhole.dip_deg;
        self.planned_depth = drillhole.planned_depth;
        self.status_index = DrillholeStatus::ALL
            .iter()
            .position(|status| status == &drillhole.status)
            .unwrap_or(0);
        self.rig_selection = drillhole.rig_id;
        self.crew_selection = drillhole.crew_ids.first().copied();
        self.use_cursor_height = false;
        self.edit_id = Some(drillhole.id);
    }
}

struct RigFormState {
    rig_id: String,
    company: String,
    shift_length_index: usize,
    day: bool,
    swing: bool,
    night: bool,
    crews: Vec<CrewEntry>,
    new_crew_name: String,
    new_crew_slot_index: usize,
    // Optional rig dimensions
    length: Option<f32>,
    width: Option<f32>,
    height: Option<f32>,
    // Optional rig color
    color: [f32; 4], // RGBA
    use_custom_color: bool,
    // Mud pump and site configuration
    mud_pump_position: Option<MudPumpPosition>,
    mud_pit_length: Option<f32>,
    mud_pit_width: Option<f32>,
    mud_pit_distance: Option<f32>,
    drill_site_size: Option<f32>,
    // Edit mode
    edit_id: Option<u64>,
}

impl RigFormState {
    fn reset(&mut self) {
        self.rig_id.clear();
        self.company.clear();
        self.shift_length_index = 0;
        self.day = true;
        self.swing = false;
        self.night = false;
        self.crews.clear();
        self.new_crew_name.clear();
        self.new_crew_slot_index = 0;
        self.length = None;
        self.width = None;
        self.height = None;
        self.color = [0.2, 0.6, 0.9, 1.0]; // Default blue color
        self.use_custom_color = false;
        self.mud_pump_position = None;
        self.mud_pit_length = None;
        self.mud_pit_width = None;
        self.mud_pit_distance = None;
        self.drill_site_size = None;
        self.edit_id = None;
    }
}

fn shift_slot_label(slot: ShiftSlot, length: ShiftLength) -> &'static str {
    match (length, slot) {
        (ShiftLength::Hours8, ShiftSlot::Day) => "Day (08:00 – 16:00)",
        (ShiftLength::Hours8, ShiftSlot::Swing) => "Swing (16:00 – 00:00)",
        (ShiftLength::Hours8, ShiftSlot::Night) => "Night (00:00 – 08:00)",
        (ShiftLength::Hours12, ShiftSlot::Day) => "Day (06:00 – 18:00)",
        (ShiftLength::Hours12, ShiftSlot::Swing) => "Swing (unused)",
        (ShiftLength::Hours12, ShiftSlot::Night) => "Night (18:00 – 06:00)",
    }
}

fn normalize_rig_shift_flags(form: &mut RigFormState, length: ShiftLength) -> bool {
    let mut changed = false;
    if matches!(length, ShiftLength::Hours12) && form.swing {
        form.swing = false;
        changed = true;
    }
    if !form.day && !form.swing && !form.night {
        form.day = true;
        changed = true;
    }
    changed
}

fn render_shift_plan_controls(
    ui: &mut egui::Ui,
    form: &mut RigFormState,
    length: ShiftLength,
) -> bool {
    let mut local_changed = false;
    ui.vertical(|ui| match length {
        ShiftLength::Hours8 => {
            if ui
                .checkbox(&mut form.day, shift_slot_label(ShiftSlot::Day, length))
                .changed()
            {
                local_changed = true;
            }
            if ui
                .checkbox(&mut form.swing, shift_slot_label(ShiftSlot::Swing, length))
                .changed()
            {
                local_changed = true;
            }
            if ui
                .checkbox(&mut form.night, shift_slot_label(ShiftSlot::Night, length))
                .changed()
            {
                local_changed = true;
            }
        }
        ShiftLength::Hours12 => {
            if ui
                .checkbox(&mut form.day, shift_slot_label(ShiftSlot::Day, length))
                .changed()
            {
                local_changed = true;
            }
            form.swing = false;
            if ui
                .checkbox(&mut form.night, shift_slot_label(ShiftSlot::Night, length))
                .changed()
            {
                local_changed = true;
            }
        }
    });

    if normalize_rig_shift_flags(form, length) {
        local_changed = true;
    }

    local_changed
}

fn build_shift_plan_from_form(form: &RigFormState, length: ShiftLength) -> ShiftPlan {
    let mut plan = ShiftPlan {
        day: form.day,
        swing: matches!(length, ShiftLength::Hours8) && form.swing,
        night: form.night,
    };
    if !plan.day && !plan.swing && !plan.night {
        plan.day = true;
    }
    plan
}

fn shift_plan_summary(plan: &ShiftPlan, length: ShiftLength) -> String {
    let mut parts = Vec::new();
    if plan.day {
        parts.push(shift_slot_label(ShiftSlot::Day, length));
    }
    if matches!(length, ShiftLength::Hours8) && plan.swing {
        parts.push(shift_slot_label(ShiftSlot::Swing, length));
    }
    if plan.night {
        parts.push(shift_slot_label(ShiftSlot::Night, length));
    }

    if parts.is_empty() {
        "None".into()
    } else {
        parts.join(", ")
    }
}

#[derive(Clone)]
struct CrewEntry {
    name: String,
    slot: ShiftSlot,
}

impl Default for DrillholeFormState {
    fn default() -> Self {
        let mut form = Self {
            name: String::new(),
            easting: 0.0,
            northing: 0.0,
            elevation: 0.0,
            azimuth: 0.0,
            dip: -90.0,
            planned_depth: 120.0,
            status_index: 0,
            rig_selection: None,
            crew_selection: None,
            use_cursor_height: true,
            edit_id: None,
        };
        form.reset();
        form
    }
}

impl Default for RigFormState {
    fn default() -> Self {
        Self {
            rig_id: String::new(),
            company: String::new(),
            shift_length_index: 0,
            day: true,
            swing: false,
            night: false,
            crews: Vec::new(),
            new_crew_name: String::new(),
            new_crew_slot_index: 0,
            length: None,
            width: None,
            height: None,
            color: [0.2, 0.6, 0.9, 1.0],
            use_custom_color: false,
            mud_pump_position: None,
            mud_pit_length: None,
            mud_pit_width: None,
            mud_pit_distance: None,
            drill_site_size: None,
            edit_id: None,
        }
    }
}

impl Default for DrillholeUiState {
    fn default() -> Self {
        Self {
            new_project_name: String::new(),
            new_project_prefix: "DP".into(),
            selected_project: None,
            editor_project: None,
            rig_settings_open: false,
            drillhole_form: DrillholeFormState::default(),
            rig_form: RigFormState::default(),
            awaiting_pick: false,
            style_editor: None,
            open_data_tables: HashSet::new(),
            setup_coords_window: None,
            interval_group_editor: None,
            visible_interval_group: None,
            preview_interval_group: None,
        }
    }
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
            SceneLayerState::new_with_gradient(true, Color::srgba(1.0, 1.0, 1.0, 1.0), true),
        );
        nodes.insert(
            SceneNodeId::SatelliteImagery,
            SceneLayerState::new(true, Color::WHITE),
        );
        nodes.insert(
            SceneNodeId::Drillholes,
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

        let storage_path = if let Some(dirs) = ProjectDirs::from(STORAGE_DOMAIN, STORAGE_ORG, STORAGE_APP_NAME) {
            let data_dir = dirs.data_local_dir().to_path_buf();
            let _ = fs::create_dir_all(&data_dir);
            Some(data_dir.join("scene_layers.json"))
        } else {
            None
        };

        Self {
            nodes,
            dirty: false,
            needs_remesh: false,
            storage_path,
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
    Drillhole(u64),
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
struct GenerateSatelliteImageryRequest {
    project_root: PathBuf,
}

#[derive(Event)]
struct SaveCheckpointRequest {
    project_root: PathBuf,
    label: Option<String>,
}

#[derive(Resource, Default)]
struct DrillholePreview {
    data: Option<PendingPreview>,
}

struct PendingPreview {
    project_id: u64,
    editing_id: Option<u64>,
    drillhole: DraftDrillhole,
}

#[derive(Clone)]
struct DraftDrillhole {
    collar: CollarLocation,
    azimuth: f32,
    dip: f32,
    planned_depth: f32,
}

impl Plugin for GeoseekUiPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(UiState::Splash)
            .insert_resource(ProjectSession::load())
            .insert_resource(NewProjectWizard::default())
            .insert_resource(SplashTimer(Timer::from_seconds(2.0, TimerMode::Once)))
            .insert_resource(EarthdataCredentials::load())
            .insert_resource(DrillingWorkspace::default())
            .insert_resource(DrillholeUiState::default())
            .insert_resource(SceneLayers::default())
            .insert_resource(WorkspacePanels::default())
            .insert_resource(DrillholePreview::default())
            .add_event::<OpenProjectRequest>()
            .add_event::<CreateProjectRequest>()
            .add_event::<ZoomToNodeRequest>()
            .add_event::<DeleteSceneNodeRequest>()
            .add_event::<GenerateTopographyRequest>()
            .add_event::<GenerateSatelliteImageryRequest>()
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
                    handle_generate_satellite_imagery,
                    handle_save_checkpoint,
                    sync_workspace_scene,
                    update_drillhole_scene,
                    handle_zoom_to_node,
                    apply_scene_layers,
                    draw_license_outline,
                    animate_highlight_pulse,
                )
                    .run_if(in_state(UiState::Workspace)),
            )
            .add_systems(Update, workspace_ui.run_if(in_state(UiState::Workspace)))
            .add_systems(OnExit(UiState::Workspace), cleanup_workspace_scene)
            .add_systems(Update, (collect_progress_logs, draw_rig_boundaries));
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

fn splash_ui(
    mut contexts: EguiContexts,
    mut creds: ResMut<EarthdataCredentials>,
    mut logo_cache: Local<WelcomeLogoTexture>,
) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    let (logo_id, logo_size) = load_logo_texture(ctx, &mut *logo_cache, 1.0, "geoseek_logo_splash");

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
                let scale = 160.0 / logo_size.y.max(1.0);
                ui.add(egui::Image::new((logo_id, logo_size * scale)));
                ui.add_space(32.0);
                let title = egui::RichText::new(PRODUCT_NAME)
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
    mut logo_cache: Local<WelcomeLogoTexture>,
) {
    let Some(ctx) = contexts.try_ctx_mut() else {
        return;
    };

    let (logo_id, logo_size) =
        load_logo_texture(ctx, &mut *logo_cache, 1.0, "geoseek_logo_welcome");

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
                            let scale = 140.0 / logo_size.y.max(1.0);
                            ui.add(egui::Image::new((logo_id, logo_size * scale)));
                            ui.add_space(18.0);
                            ui.heading(format!("Welcome to {PRODUCT_NAME}"));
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
                                .id_source("welcome_console_scroll")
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
        .id_source("welcome_recent_scroll")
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
            ui.label("Licence Polygon (GeoPackage)");
            ui.horizontal(|ui| {
                ui.label(wizard.license_display());
                if ui.button("Select File...").clicked() {
                    let mut dialog = rfd::FileDialog::new();
                    dialog = dialog.add_filter("Licence Polygon", &["gpkg"]);
                    if let Some(path) = dialog.pick_file() {
                        wizard.license_path = Some(path);
                        wizard.error = None;
                    }
                }
            });

            ui.label(
                egui::RichText::new("Only GeoPackage (GPKG) format is supported. Coordinates will be automatically detected from the file.")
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
    mut drilling: ResMut<DrillingWorkspace>,
    mut scene_layers: ResMut<SceneLayers>,
    mut drill_ui: ResMut<DrillholeUiState>,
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
                *drill_ui = DrillholeUiState::default();

                let project_root = session.current.as_ref().unwrap().root.clone();
                match drilling.load_from_disk(&project_root) {
                    Ok(_) => {
                        let visible = !drilling.loaded_projects.is_empty();
                        scene_layers.state_mut(SceneNodeId::Drillholes).visible = visible;
                        scene_layers.dirty = true;
                    }
                    Err(err) => {
                        drilling.reset();
                        scene_layers.state_mut(SceneNodeId::Drillholes).visible = false;
                        scene_layers.dirty = true;
                        session.status = Some(format!(
                            "Project loaded, but drilling data could not be read: {err}"
                        ));
                        session.push_log(format!("Failed to load drilling data: {err}"));
                    }
                }
                sync_drilling_to_project(&mut session, &drilling);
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
    mut drilling: ResMut<DrillingWorkspace>,
    mut scene_layers: ResMut<SceneLayers>,
    mut drill_ui: ResMut<DrillholeUiState>,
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
                drilling.reset();
                *drill_ui = DrillholeUiState::default();
                scene_layers.state_mut(SceneNodeId::Drillholes).visible = false;
                scene_layers.dirty = true;
                sync_drilling_to_project(&mut session, &drilling);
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
    scene_state: Res<WorkspaceSceneState>,
    mut orbit_target: ResMut<OrbitCameraTarget>,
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
                ZoomTarget::Drillhole(id) => {
                    if let Some(position) = scene_state.drillhole_positions.get(&id) {
                        focus_camera_on_point(&mut transform, &mut controller, *position);
                        orbit_target.point = Some(*position);
                    }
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
            let color = scene_layers.color(SceneNodeId::Topography);
            material.base_color = color;
            let alpha = color.to_srgba().alpha;
            material.alpha_mode = if alpha < 0.999 {
                AlphaMode::Blend
            } else {
                AlphaMode::Opaque
            };
        }
    }

    if let Some(entity) = scene_state.entities.get(&SceneNodeId::Drillholes) {
        if let Ok(mut visibility) = visibility_query.get_mut(*entity) {
            *visibility = if scene_layers.visible(SceneNodeId::Drillholes) {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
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

fn handle_generate_satellite_imagery(
    mut events: EventReader<GenerateSatelliteImageryRequest>,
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

    let Some(project) = session.current.clone() else {
        session.push_log("Cannot generate satellite imagery: no project is loaded.");
        return;
    };

    if project.root != project_root {
        session.push_log("Satellite imagery request ignored: project has changed.");
        return;
    }

    session.status = Some("Generating satellite imagery…".into());
    session.push_log("Toolbox: Generating satellite imagery overlay…");

    let result = generate_satellite_imagery(&project.root, &project.metadata.license)
        .and_then(|_| load_project(&project.root));

    match result {
        Ok(updated) => {
            session.push_log("Satellite imagery generation finished.");
            session.status = Some("Satellite imagery ready.".into());
            session.current = Some(updated);
            if let Some(ref mut state) = scene_state {
                state.project_root = None; // Force scene refresh
                state.cached_texture = None; // Clear texture cache to reload new imagery
                state.cached_texture_path = None;
            }
        }
        Err(err) => {
            let message = human_error(err);
            session.push_log(format!("Satellite imagery generation failed: {message}"));
            session.status = Some(format!("Satellite imagery generation failed: {message}"));
        }
    }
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
    mut events: ParamSet<(
        EventWriter<OpenProjectRequest>,
        EventWriter<ZoomToNodeRequest>,
        EventWriter<DeleteSceneNodeRequest>,
        EventWriter<GenerateTopographyRequest>,
        EventWriter<GenerateSatelliteImageryRequest>,
        EventWriter<SaveCheckpointRequest>,
    )>,
    mut scene_layers: ResMut<SceneLayers>,
    mut earthdata: ResMut<EarthdataCredentials>,
    mut panels: ResMut<WorkspacePanels>,
    mut sun_settings: ResMut<SunLightSettings>,
    mut mouse_settings: ResMut<MouseControlSettings>,
    mut orbit_target: ResMut<OrbitCameraTarget>,
    mut drilling: ResMut<DrillingWorkspace>,
    mut drill_ui: ResMut<DrillholeUiState>,
    mut preview: ResMut<DrillholePreview>,
    mut workspace_logo: Local<WorkspaceLogoTexture>,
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

    let (logo_texture_id, logo_size) =
        load_logo_texture(ctx, &mut *workspace_logo, 0.82, "geoseek_logo_workspace");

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
                        events.p0().send(OpenProjectRequest { path });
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
                            events.p5().send(SaveCheckpointRequest {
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
            ui.horizontal(|ui| {
                if ui.button("🔄 Refresh Scene").clicked() {
                    // Force scene refresh by incrementing drilling version
                    drilling.version += 1;
                }
                ui.label("Refresh scene after making changes");
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_source("workspace_scene_tree")
                .show(ui, |ui| {
                    let (zoom_requests, delete_topography) = render_scene_tree(
                        ui,
                        &project,
                        &mut scene_layers,
                        &mut drilling,
                        &mut drill_ui,
                        &mut session,
                    );
                    {
                        let mut zoom_events = events.p1();
                        for target in zoom_requests {
                            zoom_events.send(ZoomToNodeRequest { target });
                        }
                    }
                    if delete_topography {
                        events.p2().send(DeleteSceneNodeRequest {
                            target: DeleteTarget::Topography,
                        });
                    }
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
                                events.p3().send(GenerateTopographyRequest {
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
                    let state = scene_layers.state_mut(SceneNodeId::Topography);
                    let mut color = state.color.to_srgba();
                    let mut opacity = color.alpha;
                    if ui
                        .add(
                            egui::Slider::new(&mut opacity, 0.05..=1.0)
                                .text("Opacity")
                                .clamp_to_range(true),
                        )
                        .changed()
                    {
                        color.alpha = opacity;
                        state.color = Color::srgba(color.red, color.green, color.blue, color.alpha);
                        scene_layers.dirty = true;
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
                    egui::CollapsingHeader::new("Satellite Imagery")
                        .default_open(true)
                        .show(ui, |ui| {
                            let imagery_exists = project.root.join("topography").join("satellite_imagery.png").exists();
                            let button_label = if imagery_exists {
                                "Regenerate Satellite Imagery"
                            } else {
                                "Generate Satellite Imagery"
                            };
                            let button = ui.add_enabled(
                                !session.generating_topography,
                                egui::Button::new(button_label)
                                    .min_size(egui::vec2(ui.available_width(), 40.0)),
                            );
                            if button.clicked() {
                                events.p4().send(GenerateSatelliteImageryRequest {
                                    project_root: project.root.clone(),
                                });
                                session.status =
                                    Some("Preparing satellite imagery generation…".into());
                            }

                            ui.add_space(8.0);
                            ui.label("Satellite imagery downloads aerial/satellite image tiles and overlays them on the topography mesh. Requires an internet connection.");
                            
                            if imagery_exists {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new("Satellite imagery is available and will be displayed on the topography.")
                                        .color(ui.visuals().strong_text_color()),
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
                                    0.005..=0.08,
                                    )
                                    .text("Orbit sensitivity"),
                                )
                                .changed();
                        mouse_changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut mouse_settings.pan_sensitivity,
                                    0.2..=1.5,
                                )
                                .text("Pan sensitivity"),
                            )
                            .changed();
                            mouse_changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut mouse_settings.zoom_sensitivity,
                                    0.05..=2.0,
                                    )
                                    .text("Zoom sensitivity"),
                                )
                                .changed();
                        mouse_changed |= ui
                            .add(
                                egui::Slider::new(&mut mouse_settings.smoothing, 4.0..=24.0)
                                    .text("Motion smoothing"),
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

                    ui.add_space(16.0);
                    egui::CollapsingHeader::new("Drillhole Manager")
                        .default_open(true)
                        .show(ui, |ui| {
                            drillhole_manager_ui(
                                ui,
                                &mut drilling,
                                &mut drill_ui,
                                &mut scene_layers,
                                &mut session,
                            );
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
                ui.heading(format!("{PRODUCT_SHORT} Workspace Console"));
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
                .id_source("workspace_console_scroll")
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
                // Only show legend if color gradient is enabled
                if scene_layers.state(SceneNodeId::Topography).use_color_gradient {
                    draw_topography_legend(ctx, viewport_rect, topography);
                }
            }
        }

        if let Some(display) = gather_cursor_info(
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
            orbit_target.point = Some(display.world_point);
            cursor_display = Some(display);
        }
    }

    if let Some(display) = cursor_display {
        if draw_cursor_label(ctx, viewport_rect, &display) {
            session.status = Some("Coordinates copied to clipboard.".into());
        }
        draw_cursor_crosshair(ctx, &display);

        if drill_ui.awaiting_pick {
            let picked =
                ctx.input(|input| input.pointer.button_clicked(egui::PointerButton::Primary));
            if picked {
                drill_ui.awaiting_pick = false;
                drill_ui.drillhole_form.easting = display.world_point.x;
                drill_ui.drillhole_form.northing = display.world_point.z;
                drill_ui.drillhole_form.elevation = display.world_point.y;

                if let Some(project_id) = drill_ui.editor_project {
                    preview.data = Some(PendingPreview {
                        project_id,
                        editing_id: drill_ui.drillhole_form.edit_id,
                        drillhole: DraftDrillhole {
                            collar: CollarLocation {
                                easting: drill_ui.drillhole_form.easting,
                                northing: drill_ui.drillhole_form.northing,
                                elevation: drill_ui.drillhole_form.elevation,
                            },
                            azimuth: drill_ui.drillhole_form.azimuth,
                            dip: drill_ui.drillhole_form.dip,
                            planned_depth: drill_ui.drillhole_form.planned_depth.max(0.0),
                        },
                    });
                }
                session.status = Some("Collar coordinates captured from terrain.".into());
            }
        }

        let right_click_copy = ctx.input(|input| {
            if input.pointer.button_clicked(egui::PointerButton::Secondary) {
                if let Some(pos) = input.pointer.interact_pos() {
                    return viewport_rect.contains(pos);
                }
            }
            false
        });
        if right_click_copy {
            ctx.output_mut(|o| o.copied_text = display.label.clone());
            session.status = Some("Coordinates copied to clipboard.".into());
        }
    } else if drill_ui.awaiting_pick {
        let picked = ctx.input(|input| input.pointer.button_clicked(egui::PointerButton::Primary));
        if picked {
            session.status =
                Some("Cursor must hover a scene object to capture coordinates.".into());
        }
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

    egui::Area::new(egui::Id::new("geoseek_watermark"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -20.0))
        .movable(false)
        .interactable(false)
        .show(ctx, |ui| {
            let target_height = 80.0;
            let scale = target_height / logo_size.y.max(1.0);
            ui.add(egui::Image::new((logo_texture_id, logo_size * scale)));
        });

    drillhole_editor_window(
        ctx,
        &mut drilling,
        &mut drill_ui,
        &mut session,
        &mut scene_layers,
        &mut preview,
        project.data.topography.as_ref(),
    );

    drillhole_style_window(ctx, &mut drilling, &mut scene_layers, &mut drill_ui);
    setup_coords_window(ctx, &mut drilling, &mut drill_ui);
    interval_group_editor_window(ctx, &mut drilling, &mut drill_ui);
    interval_group_preview_window(ctx, &drilling, &mut drill_ui);
    
    // Render data group windows separately to avoid borrowing conflicts
    let open_windows: Vec<TableWindowKey> = drill_ui.open_data_tables.iter().copied().collect();
    let mut needs_dirty_flag = false;
    for key in open_windows {
        // Find project index first to avoid borrowing issues
        let project_idx = drilling.projects.iter().position(|p| p.id == key.project_id);
        if let Some(idx) = project_idx {
            let mut open = true;
            let title = format!("{} – {}", drilling.projects[idx].name, table_kind_title(key.kind));
            egui::Window::new(title)
                .open(&mut open)
                .default_width(table_kind_default_width(key.kind))
                .show(ctx, |ui| {
                    // Now we can mutably borrow the project
                    let project = &mut drilling.projects[idx];
                    match key.kind {
                        DataTableKind::Collar => draw_collar_table(ui, project),
                        DataTableKind::Survey => {
                            if draw_survey_table(ui, project) {
                                needs_dirty_flag = true;
                            }
                        }
                        DataTableKind::Interval => {
                            if draw_interval_table(ui, project) {
                                needs_dirty_flag = true;
                            }
                        }
                        DataTableKind::Point => {
                            ui.label("No point data yet for this project.");
                        }
                    }
                });
            if !open {
                drill_ui.open_data_tables.remove(&key);
            }
        } else {
            drill_ui.open_data_tables.remove(&key);
        }
    }
    if needs_dirty_flag {
        drilling.dirty = true;
    }
    
    sync_drilling_to_project(&mut session, &drilling);
    autosave_drilling_workspace(&mut session, &mut drilling);
    autosave_scene_layers(&mut scene_layers);
}

#[derive(Component)]
struct WorkspaceSceneRoot;

#[derive(Resource, Default)]
struct WorkspaceSceneState {
    project_root: Option<PathBuf>,
    entities: HashMap<SceneNodeId, Entity>,
    materials: HashMap<SceneNodeId, Handle<StandardMaterial>>,
    drilling_projects: HashMap<u64, DrillProjectRender>,
    drilling_version: u64,
    loaded_drill_projects: HashSet<u64>,
    drillhole_positions: HashMap<u64, Vec3>,
    preview: Option<DrillholePreviewRender>,
    cached_texture: Option<Handle<Image>>, // Cache satellite imagery texture
    cached_texture_path: Option<PathBuf>, // Track which file is cached
}

struct DrillProjectRender {
    root: Entity,
    drillholes: HashMap<u64, DrillholeRenderInstance>,
}

struct DrillholeRenderInstance {
    point: Entity,
    trace: Entity,
    rig_prism: Option<Entity>, // Rig body (cuboid)
    rig_mast: Option<Entity>,  // Rig mast (cylinder)
    site_boundary: Option<Entity>, // Drill site boundary lines
    mud_pit_boundary: Option<Entity>, // Mud pit boundary lines
    interval_segments: Vec<Entity>, // Interval visualization segments
}

struct DrillholePreviewRender {
    point: Entity,
    trace: Entity,
    hidden_drillhole: Option<u64>,
    project_id: u64,
}

#[derive(Component)]
struct DrillholePreviewMarker;

struct DrillholeStyleEditor {
    project_id: u64,
    open: bool,
}

#[derive(Component)]
struct SiteBoundaryLines {
    center: Vec3,
    size: f32,
    azimuth_deg: f32,
}

#[derive(Component)]
struct MudPitBoundaryLines {
    center: Vec3,
    length: f32,
    width: f32,
    distance: f32,
    azimuth_deg: f32,
    pump_position: Option<MudPumpPosition>,
}

#[derive(Component)]
struct HighlightPulse {
    base_color: Color,
    speed: f32,
    phase: f32,
    material: Handle<StandardMaterial>,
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
    mut images: ResMut<Assets<Image>>,
    mut scene_layers: ResMut<SceneLayers>,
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
        scene_state.cached_texture = None;
        scene_state.cached_texture_path = None;
        scene_layers.needs_remesh = false;
        grid_settings.enabled = false;
        return;
    };

    // Check if we need to remesh topography
    let should_remesh = scene_layers.needs_remesh;
    let project_changed = scene_state.project_root.as_ref().map(|p| p != &project.root).unwrap_or(true);
    
    // Early return if nothing changed and we don't need to remesh
    // BUT: We still need to set up the scene (outline, grid, camera) on first load
    let is_first_load = scene_state.project_root.is_none();
    if !project_changed && !should_remesh && !is_first_load {
        return;
    }
    
    if should_remesh {
        // Remove existing topography entity to force remesh
        if let Some(entity) = scene_state.entities.remove(&SceneNodeId::Topography) {
            commands.entity(entity).despawn_recursive();
        }
        scene_state.materials.remove(&SceneNodeId::Topography);
        scene_layers.needs_remesh = false;
    }

    if project_changed && !should_remesh {
        for (_, entity) in scene_state.entities.drain() {
            commands.entity(entity).despawn_recursive();
        }
        scene_state.materials.clear();
        // Clear texture cache on project change
        scene_state.cached_texture = None;
        scene_state.cached_texture_path = None;
    }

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
    }
    
    // Always align camera on project change or first load, even if outline is empty
    // This ensures camera controller is properly synchronized with transform
    if project_changed || is_first_load {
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
        
        // Try to load satellite imagery texture if it exists (with caching)
        let texture_handle = {
            let imagery_path = project.root.join("topography").join("satellite_imagery.png");
            
            // Check if we already have this texture cached
            if let Some(ref cached_path) = scene_state.cached_texture_path {
                if cached_path == &imagery_path && scene_state.cached_texture.is_some() {
                    // Use cached texture
                    scene_state.cached_texture.clone()
                } else {
                    // Path changed, need to reload
                    None
                }
            } else {
                None
            }
        };
        
        // Load texture only if not cached and file exists
        let texture_handle = if texture_handle.is_none() {
            let imagery_path = project.root.join("topography").join("satellite_imagery.png");
            if imagery_path.exists() {
                // Manually load the image file
                match std::fs::read(&imagery_path) {
                    Ok(bytes) => {
                        match image::load_from_memory(&bytes) {
                            Ok(img) => {
                                let rgba = img.to_rgba8();
                                let size = bevy::render::render_resource::Extent3d {
                                    width: rgba.width(),
                                    height: rgba.height(),
                                    depth_or_array_layers: 1,
                                };
                                let image = bevy::prelude::Image::new(
                                    size,
                                    bevy::render::render_resource::TextureDimension::D2,
                                    rgba.into_raw(),
                                    bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
                                    bevy::render::render_asset::RenderAssetUsages::RENDER_WORLD,
                                );
                                let handle = images.add(image);
                                // Cache the texture
                                scene_state.cached_texture = Some(handle.clone());
                                scene_state.cached_texture_path = Some(imagery_path);
                                Some(handle)
                            }
                            Err(e) => {
                                eprintln!("Failed to decode satellite imagery: {}", e);
                                None
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to read satellite imagery file: {}", e);
                        None
                    }
                }
            } else {
                None
            }
        } else {
            texture_handle
        };
        
        let use_color_gradient = topography_state.use_color_gradient;
        let satellite_visible = scene_layers.visible(SceneNodeId::SatelliteImagery);
        
        // Only use texture if satellite imagery is visible, otherwise use color gradient
        let final_texture_handle = if satellite_visible {
            texture_handle
        } else {
            None
        };
        
        if let Some((entity, material)) = spawn_topography(
            &mut commands,
            root_entity,
            &mut meshes,
            &mut materials,
            topography,
            topography_state.color,
            topography_state.visible,
            final_texture_handle,
            use_color_gradient,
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

fn focus_camera_on_point(
    transform: &mut Transform,
    controller: &mut CameraController,
    point: Vec3,
) {
    controller.focus = point;
    controller.target_focus = point;
    controller.distance = controller.distance.max(20.0).min(controller.max_distance);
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
    drilling: &mut DrillingWorkspace,
    drill_ui: &mut DrillholeUiState,
    session: &mut ProjectSession,
) -> (Vec<ZoomTarget>, bool) {
    let mut zoom_requests = Vec::new();
    let mut delete_topography = false;

    {
        let state = scene_layers.state_mut(SceneNodeId::LicenceBoundary);
        let (changed, _) = scene_item_ui(
            ui,
            "Licence Boundary",
            state,
            || zoom_requests.push(ZoomTarget::LicenceBoundary),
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
                || zoom_requests.push(ZoomTarget::Topography),
                true,
            );
            if changed {
                scene_layers.dirty = true;
            }
            deleted
        };
        if deleted {
            delete_topography = true;
        }
        
        // Add color gradient toggle for topography
        ui.indent("topography_gradient", |ui| {
            let state = scene_layers.state_mut(SceneNodeId::Topography);
            let mut use_gradient = state.use_color_gradient;
            if ui.checkbox(&mut use_gradient, "Show color gradient").changed() {
                state.use_color_gradient = use_gradient;
                scene_layers.dirty = true;
                scene_layers.needs_remesh = true;
            }
        });
        
        // Add Satellite Imagery toggle
        let imagery_exists = project.root.join("topography").join("satellite_imagery.png").exists();
        if imagery_exists {
            let (_was_visible, changed, visibility_changed) = {
                let state = scene_layers.state_mut(SceneNodeId::SatelliteImagery);
                let was_visible = state.visible;
                let (changed, _) = scene_item_ui(
                    ui,
                    "Satellite Imagery",
                    state,
                    || {}, // No zoom for satellite imagery
                    false,
                );
                let visibility_changed = was_visible != state.visible;
                (was_visible, changed, visibility_changed)
            };
            if changed {
                scene_layers.dirty = true;
                // If visibility changed, we need to remesh topography
                if visibility_changed {
                    scene_layers.needs_remesh = true;
                }
            }
        } else {
            ui.add_enabled(false, egui::Label::new("Satellite Imagery (not generated)"));
        }
    } else {
        ui.add_enabled(false, egui::Label::new("Topography (not generated)"));
    }

    ui.separator();
    ui.heading("Drillholes");
    let (drill_layer_visible, layer_changed) = {
        let state = scene_layers.state_mut(SceneNodeId::Drillholes);
        let (changed, _) = scene_item_ui(ui, "Drillholes", state, || {}, false);
        (state.visible, changed)
    };
    if layer_changed {
        scene_layers.dirty = true;
    }
    if drill_layer_visible {
        if drilling.projects.is_empty() {
            ui.label("No drilling projects. Use the Drillhole Manager to add one.");
        } else {
            ui.indent("drillhole_tree", |ui| {
                let mut remove_project = None;
                for idx in 0..drilling.projects.len() {
                    let (project_id, project_name, drillhole_count, rig_count) = {
                        let project = &drilling.projects[idx];
                        (
                            project.id,
                            project.name.clone(),
                            project.drillholes.len(),
                            project.rigs.len(),
                        )
                    };

                    let selected = drill_ui.selected_project == Some(project_id);
                    let label = format!(
                        "{} ({} drillholes, {} rigs)",
                        project_name, drillhole_count, rig_count
                    );
                    let response = ui.selectable_label(selected, label);
                    if response.clicked() {
                        drill_ui.selected_project = Some(project_id);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Edit style…").clicked() {
                            drill_ui.style_editor = Some(DrillholeStyleEditor {
                                project_id,
                                open: true,
                            });
                            ui.close_menu();
                        }
                    });

                    ui.horizontal(|ui| {
                        let mut loaded = drilling.loaded_projects.contains(&project_id);
                        let load_resp = ui
                            .toggle_value(&mut loaded, "Load to scene")
                            .on_hover_text("Toggle visibility of this project in the 3D view");
                        if load_resp.changed() {
                            if loaded {
                                drilling.loaded_projects.insert(project_id);
                                if let Some(state) =
                                    scene_layers.nodes.get_mut(&SceneNodeId::Drillholes)
                                {
                                    state.visible = true;
                                }
                            } else {
                                drilling.loaded_projects.remove(&project_id);
                            }
                            scene_layers.dirty = true;
                        }

                        if ui.small_button("Edit").clicked() {
                            drill_ui.drillhole_form.reset();
                            drill_ui.editor_project = Some(project_id);
                            drill_ui.selected_project = Some(project_id);
                        }

                        if ui.small_button("Delete").clicked() {
                            remove_project = Some(project_id);
                        }
                    });

                    if drilling.loaded_projects.contains(&project_id) {
                        let project = &drilling.projects[idx];
                        ui.indent(format!("drillhole_list_{}", project_id), |ui| {
                            if project.drillholes.is_empty() {
                                ui.label("No drillholes defined for this project.");
                                return;
                            }
                            for drillhole in &project.drillholes {
                                let label_text = format!(
                                    "{} ({})",
                                    drillhole.name,
                                    drillhole.status.label()
                                );
                                let response = ui.selectable_label(false, &label_text);
                                response.context_menu(|ui| {
                                    if ui.button("Zoom to drillhole").clicked() {
                                        zoom_requests.push(ZoomTarget::Drillhole(drillhole.id));
                                        ui.close_menu();
                                    }
                                    
                                    // Check if rig has dimensions
                                    let has_rig_dimensions = drillhole.rig_id.and_then(|rig_id| {
                                        project.rigs.iter().find(|r| r.id == rig_id)
                                    }).and_then(|rig| {
                                        if let (Some(_), Some(_), Some(_)) = (rig.length, rig.width, rig.height) {
                                            Some(())
                                        } else {
                                            None
                                        }
                                    }).is_some();
                                    
                                    if has_rig_dimensions {
                                        ui.separator();
                                        if ui.button("Get Setup Coordinates").clicked() {
                                            drill_ui.setup_coords_window = Some(SetupCoordsWindow {
                                                project_id,
                                                drillhole_id: drillhole.id,
                                                open: true,
                                            });
                                            ui.close_menu();
                                        }
                                    }
                                });
                                
                                ui.horizontal(|ui| {
                                    if ui.small_button("Zoom").clicked() {
                                        zoom_requests.push(ZoomTarget::Drillhole(drillhole.id));
                                    }
                                });
                            }
                        });
                    }

                    ui.add_space(6.0);
                }

                if let Some(project_id) = remove_project {
                    drilling.remove_project(project_id);
                    drilling.loaded_projects.remove(&project_id);
                    if drill_ui.selected_project == Some(project_id) {
                        drill_ui.selected_project = None;
                    }
                    if drill_ui.editor_project == Some(project_id) {
                        drill_ui.editor_project = None;
                        drill_ui.drillhole_form.reset();
                    }
                    if drill_ui
                        .style_editor
                        .as_ref()
                        .map(|editor| editor.project_id)
                        == Some(project_id)
                    {
                        drill_ui.style_editor = None;
                    }
                }
            });
        }
    }

    ui.separator();
    ui.heading("Data Groups");
    draw_data_group_tables(ui, drilling, drill_ui);

    ui.separator();

    (zoom_requests, delete_topography)
}

fn drillhole_style_menu(ui: &mut egui::Ui, style: &mut DrillholeVisualStyle) -> bool {
    let mut changed = false;

    let mut rgb = {
        let srgb = style.color.to_srgba();
        [srgb.red, srgb.green, srgb.blue]
    };
    ui.horizontal(|ui| {
        ui.label("Color");
        if ui
            .color_edit_button_rgb(&mut rgb)
            .on_hover_text("Set drillhole color for this project")
            .changed()
        {
            style.color = Color::srgba(rgb[0], rgb[1], rgb[2], 1.0);
            changed = true;
        }
    });

    let opacity_resp = ui
        .add(
            egui::Slider::new(&mut style.opacity, 0.1..=1.0)
                .text("Opacity")
                .clamp_to_range(true),
        )
        .on_hover_text("Adjust overall opacity for collars and traces");
    if opacity_resp.changed() {
        changed = true;
    }

    let thickness_resp = ui
        .add(
            egui::Slider::new(&mut style.trace_radius, 0.05..=0.75)
                .text("Trace thickness (m)")
                .clamp_to_range(true),
        )
        .on_hover_text("Controls the radius of generated drill traces");
    if thickness_resp.changed() {
        changed = true;
    }

    let cylinder_resp = ui
        .checkbox(&mut style.use_cylinder, "Render traceline as 3D cylinder")
        .on_hover_text("Toggle between a simple bar and a round cylinder representation");
    if cylinder_resp.changed() {
        changed = true;
    }

    changed
}

fn drillhole_style_window(
    ctx: &egui::Context,
    drilling: &mut DrillingWorkspace,
    scene_layers: &mut SceneLayers,
    ui_state: &mut DrillholeUiState,
) {
    let Some(editor) = ui_state.style_editor.as_mut() else {
        return;
    };

    let Some(project_name) = drilling
        .projects
        .iter()
        .find(|p| p.id == editor.project_id)
        .map(|p| p.name.clone())
    else {
        ui_state.style_editor = None;
        return;
    };

    if !editor.open {
        ui_state.style_editor = None;
        return;
    }

    let mut open = editor.open;
    let title = format!("Drillhole Style – {}", project_name);
    egui::Window::new(title)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            let style = drilling.project_style_mut(editor.project_id);
            let mut changed = drillhole_style_menu(ui, style);

            ui.add_space(6.0);
            if ui.button("Reset to defaults").clicked() {
                *style = DrillholeVisualStyle::default();
                changed = true;
            }

            if changed {
                drilling.mark_changed();
                scene_layers.dirty = true;
            }
        });

    editor.open = open;
    if !editor.open {
        ui_state.style_editor = None;
    }
}

fn setup_coords_window(
    ctx: &egui::Context,
    drilling: &DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
) {
    let Some(window) = ui_state.setup_coords_window.as_mut() else {
        return;
    };

    let Some(project) = drilling.projects.iter().find(|p| p.id == window.project_id) else {
        ui_state.setup_coords_window = None;
        return;
    };

    let Some(drillhole) = project.drillholes.iter().find(|d| d.id == window.drillhole_id) else {
        ui_state.setup_coords_window = None;
        return;
    };

    let Some(rig) = drillhole.rig_id.and_then(|rig_id| {
        project.rigs.iter().find(|r| r.id == rig_id)
    }) else {
        ui_state.setup_coords_window = None;
        return;
    };

    let (Some(length), Some(width), Some(_height)) = (rig.length, rig.width, rig.height) else {
        ui_state.setup_coords_window = None;
        return;
    };

    if !window.open {
        ui_state.setup_coords_window = None;
        return;
    }

    // Calculate rig corner coordinates
    let azimuth_rad = drillhole.azimuth_deg.to_radians();
    let cos_az = azimuth_rad.cos();
    let sin_az = azimuth_rad.sin();
    
    // Rig center is at collar
    let center_e = drillhole.collar.easting;
    let center_n = drillhole.collar.northing;
    let center_z = drillhole.collar.elevation;
    
    // Rig orientation: length is along azimuth direction, width is perpendicular (right side)
    // Azimuth: 0° = North (+Z), 90° = East (+X), clockwise
    // Front of rig is in azimuth direction
    // Front-left corner (A) - left side when facing azimuth direction
    let a_e = center_e + (length * 0.5) * sin_az - (width * 0.5) * cos_az;
    let a_n = center_n + (length * 0.5) * cos_az + (width * 0.5) * sin_az;
    
    // Front-right corner (B) - right side when facing azimuth direction
    let b_e = center_e + (length * 0.5) * sin_az + (width * 0.5) * cos_az;
    let b_n = center_n + (length * 0.5) * cos_az - (width * 0.5) * sin_az;
    
    // Rear-right corner (C) - back-right of rig
    let c_e = center_e - (length * 0.5) * sin_az + (width * 0.5) * cos_az;
    let c_n = center_n - (length * 0.5) * cos_az - (width * 0.5) * sin_az;

    let mut open = window.open;
    let title = format!("Setup Coordinates – {}", drillhole.name);
    egui::Window::new(title)
        .open(&mut open)
        .collapsible(true)
        .resizable(true)
        .default_size(egui::vec2(900.0, 600.0))
        .vscroll(true)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.heading("Rig Setup Coordinates");
            });
            
            ui.add_space(12.0);
            
            // 3D visualization diagram (top view)
            ui.label(egui::RichText::new("Top View Diagram").heading());
            ui.add_space(6.0);
            
            let diagram_size = egui::vec2(400.0, 300.0);
            let (rect, response) = ui.allocate_exact_size(diagram_size, egui::Sense::hover());
            
            // Draw diagram
            let painter = ui.painter();
            let center = rect.center();
            
            // Draw rig outline (rectangle) - calculate 4th corner (rear-left)
            let d_e = center_e - (length * 0.5) * sin_az - (width * 0.5) * cos_az;
            let d_n = center_n - (length * 0.5) * cos_az + (width * 0.5) * sin_az;
            
            // Calculate bounding box of rig corners
            let corners_e = [a_e, b_e, c_e, d_e];
            let corners_n = [a_n, b_n, c_n, d_n];
            let min_e = corners_e.iter().fold(f32::INFINITY, |a, &b| a.min(b));
            let max_e = corners_e.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
            let min_n = corners_n.iter().fold(f32::INFINITY, |a, &b| a.min(b));
            let max_n = corners_n.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
            
            let rig_width_e = max_e - min_e;
            let rig_width_n = max_n - min_n;
            let rig_size = rig_width_e.max(rig_width_n);
            
            // Scale to fit in diagram with padding (use 80% of available space)
            let available_size = diagram_size.x.min(diagram_size.y) * 0.8;
            let scale_factor = if rig_size > 0.0 {
                available_size / rig_size
            } else {
                1.0
            };
            let rig_corners = [
                egui::pos2(center.x + (a_e - center_e) * scale_factor, center.y + (a_n - center_n) * scale_factor),
                egui::pos2(center.x + (b_e - center_e) * scale_factor, center.y + (b_n - center_n) * scale_factor),
                egui::pos2(center.x + (c_e - center_e) * scale_factor, center.y + (c_n - center_n) * scale_factor),
                egui::pos2(center.x + (d_e - center_e) * scale_factor, center.y + (d_n - center_n) * scale_factor),
            ];
            
            // Draw rig rectangle
            painter.line_segment([rig_corners[0], rig_corners[1]], egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 150, 255)));
            painter.line_segment([rig_corners[1], rig_corners[2]], egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 150, 255)));
            painter.line_segment([rig_corners[2], rig_corners[3]], egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 150, 255)));
            painter.line_segment([rig_corners[3], rig_corners[0]], egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 150, 255)));
            
            // Draw stake points (using same scale_factor calculated above)
            let stake_a_pos = egui::pos2(center.x + (a_e - center_e) * scale_factor, center.y + (a_n - center_n) * scale_factor);
            let stake_b_pos = egui::pos2(center.x + (b_e - center_e) * scale_factor, center.y + (b_n - center_n) * scale_factor);
            let stake_c_pos = egui::pos2(center.x + (c_e - center_e) * scale_factor, center.y + (c_n - center_n) * scale_factor);
            
            painter.circle_filled(stake_a_pos, 5.0, egui::Color32::from_rgb(255, 100, 100));
            painter.text(stake_a_pos + egui::vec2(8.0, -8.0), egui::Align2::LEFT_TOP, "A", egui::FontId::proportional(14.0), egui::Color32::WHITE);
            
            painter.circle_filled(stake_b_pos, 5.0, egui::Color32::from_rgb(100, 255, 100));
            painter.text(stake_b_pos + egui::vec2(8.0, -8.0), egui::Align2::LEFT_TOP, "B", egui::FontId::proportional(14.0), egui::Color32::WHITE);
            
            painter.circle_filled(stake_c_pos, 5.0, egui::Color32::from_rgb(255, 255, 100));
            painter.text(stake_c_pos + egui::vec2(8.0, -8.0), egui::Align2::LEFT_TOP, "C", egui::FontId::proportional(14.0), egui::Color32::WHITE);
            
            // Draw azimuth direction arrow
            let arrow_start = center;
            let arrow_end = egui::pos2(center.x + sin_az * 50.0, center.y + cos_az * 50.0);
            painter.line_segment([arrow_start, arrow_end], egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 200, 0)));
            // Draw arrowhead
            let arrow_dir = (arrow_end - arrow_start).normalized();
            let arrow_perp = egui::vec2(-arrow_dir.y, arrow_dir.x);
            let arrowhead1 = arrow_end - arrow_dir * 8.0 + arrow_perp * 4.0;
            let arrowhead2 = arrow_end - arrow_dir * 8.0 - arrow_perp * 4.0;
            painter.line_segment([arrow_end, arrowhead1], egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 200, 0)));
            painter.line_segment([arrow_end, arrowhead2], egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 200, 0)));
            painter.text(arrow_end + egui::vec2(5.0, -5.0), egui::Align2::LEFT_TOP, format!("Az: {:.0}°", drillhole.azimuth_deg), 
                        egui::FontId::proportional(10.0), egui::Color32::from_rgb(255, 200, 0));
            
            ui.add_space(12.0);
            
            ui.label(egui::RichText::new("Purpose").heading());
            ui.label("These coordinates are used for the three-stake method to orient the drill rig on site. The three stakes (A, B, C) define the rig's position and orientation.");
            
            ui.add_space(8.0);
            
            ui.label(egui::RichText::new("⚠️ Important Warning").color(egui::Color32::from_rgb(255, 200, 0)));
            ui.label(egui::RichText::new("If the drillhole collar coordinates were not surveyed using DGPS (Differential GPS), do NOT use these coordinates for rig orientation. Use traditional surveying methods instead.").color(egui::Color32::from_rgb(255, 100, 100)));
            
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            
            ui.label(egui::RichText::new("Rig Dimensions").heading());
            ui.horizontal(|ui| {
                ui.label(format!("Length: {:.2} m", length));
                ui.label(format!("Width: {:.2} m", width));
                ui.label(format!("Height: {:.2} m", rig.height.unwrap_or(0.0)));
            });
            
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            
            ui.label(egui::RichText::new("Stake Coordinates").heading());
            
            // Corner A (Front-left)
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Stake A (Front-Left)").strong());
            ui.horizontal(|ui| {
                ui.label(format!("Easting: {:.3}", a_e));
                ui.label(format!("Northing: {:.3}", a_n));
                ui.label(format!("Elevation: {:.3}", center_z));
            });
            let coord_a = format!("{:.3}, {:.3}, {:.3}", a_e, a_n, center_z);
            ui.horizontal(|ui| {
                if ui.button("📋 Copy A").clicked() {
                    ui.output_mut(|o| o.copied_text = coord_a.clone());
                }
                ui.label(egui::RichText::new(&coord_a).monospace());
            });
            
            ui.add_space(8.0);
            
            // Corner B (Front-right)
            ui.label(egui::RichText::new("Stake B (Front-Right)").strong());
            ui.horizontal(|ui| {
                ui.label(format!("Easting: {:.3}", b_e));
                ui.label(format!("Northing: {:.3}", b_n));
                ui.label(format!("Elevation: {:.3}", center_z));
            });
            let coord_b = format!("{:.3}, {:.3}, {:.3}", b_e, b_n, center_z);
            ui.horizontal(|ui| {
                if ui.button("📋 Copy B").clicked() {
                    ui.output_mut(|o| o.copied_text = coord_b.clone());
                }
                ui.label(egui::RichText::new(&coord_b).monospace());
            });
            
            ui.add_space(8.0);
            
            // Corner C (Rear-right)
            ui.label(egui::RichText::new("Stake C (Rear-Right)").strong());
            ui.horizontal(|ui| {
                ui.label(format!("Easting: {:.3}", c_e));
                ui.label(format!("Northing: {:.3}", c_n));
                ui.label(format!("Elevation: {:.3}", center_z));
            });
            let coord_c = format!("{:.3}, {:.3}, {:.3}", c_e, c_n, center_z);
            ui.horizontal(|ui| {
                if ui.button("📋 Copy C").clicked() {
                    ui.output_mut(|o| o.copied_text = coord_c.clone());
                }
                ui.label(egui::RichText::new(&coord_c).monospace());
            });
            
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            
            // Copy all button
            let all_coords = format!("A: {}\nB: {}\nC: {}", coord_a, coord_b, coord_c);
            if ui.button("📋 Copy All Coordinates").clicked() {
                ui.output_mut(|o| o.copied_text = all_coords.clone());
            }
            
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            
            ui.label(egui::RichText::new("Drillhole Information").heading());
            ui.label(format!("Azimuth: {:.1}°", drillhole.azimuth_deg));
            ui.label(format!("Dip: {:.1}°", drillhole.dip_deg));
            ui.label(format!("Planned Depth: {:.1} m", drillhole.planned_depth));
            
            // Mud pit coordinates
            if let (Some((pit_length, pit_width)), Some(pit_distance)) = (rig.mud_pit_size, rig.mud_pit_distance) {
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                
                ui.label(egui::RichText::new("Mud Pit Coordinates").heading());
                ui.label(format!("Pit size: {:.2} × {:.2} m, Distance: {:.2} m", pit_length, pit_width, pit_distance));
                
                // Calculate mud pit position based on mud pump position
                let (pit_offset_e, pit_offset_n) = match rig.mud_pump_position {
                    Some(MudPumpPosition::Left) => {
                        // Left side: perpendicular to azimuth, left direction
                        (-pit_distance * cos_az, pit_distance * sin_az)
                    }
                    Some(MudPumpPosition::Right) => {
                        // Right side: perpendicular to azimuth, right direction
                        (pit_distance * cos_az, -pit_distance * sin_az)
                    }
                    Some(MudPumpPosition::Rear) => {
                        // Rear: opposite to azimuth
                        (-pit_distance * sin_az, -pit_distance * cos_az)
                    }
                    None => {
                        // Default: right side
                        (pit_distance * cos_az, -pit_distance * sin_az)
                    }
                };
                
                let pit_center_e = center_e + pit_offset_e;
                let pit_center_n = center_n + pit_offset_n;
                
                // Mud pit corners (rectangle)
                let pit_a_e = pit_center_e + (pit_length * 0.5) * sin_az - (pit_width * 0.5) * cos_az;
                let pit_a_n = pit_center_n + (pit_length * 0.5) * cos_az + (pit_width * 0.5) * sin_az;
                
                let pit_b_e = pit_center_e + (pit_length * 0.5) * sin_az + (pit_width * 0.5) * cos_az;
                let pit_b_n = pit_center_n + (pit_length * 0.5) * cos_az - (pit_width * 0.5) * sin_az;
                
                let pit_c_e = pit_center_e - (pit_length * 0.5) * sin_az + (pit_width * 0.5) * cos_az;
                let pit_c_n = pit_center_n - (pit_length * 0.5) * cos_az - (pit_width * 0.5) * sin_az;
                
                let pit_d_e = pit_center_e - (pit_length * 0.5) * sin_az - (pit_width * 0.5) * cos_az;
                let pit_d_n = pit_center_n - (pit_length * 0.5) * cos_az + (pit_width * 0.5) * sin_az;
                
                ui.label(egui::RichText::new("Corner A").strong());
                let pit_coord_a = format!("{:.3}, {:.3}, {:.3}", pit_a_e, pit_a_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = pit_coord_a.clone());
                    }
                    ui.label(egui::RichText::new(&pit_coord_a).monospace());
                });
                
                ui.label(egui::RichText::new("Corner B").strong());
                let pit_coord_b = format!("{:.3}, {:.3}, {:.3}", pit_b_e, pit_b_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = pit_coord_b.clone());
                    }
                    ui.label(egui::RichText::new(&pit_coord_b).monospace());
                });
                
                ui.label(egui::RichText::new("Corner C").strong());
                let pit_coord_c = format!("{:.3}, {:.3}, {:.3}", pit_c_e, pit_c_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = pit_coord_c.clone());
                    }
                    ui.label(egui::RichText::new(&pit_coord_c).monospace());
                });
                
                ui.label(egui::RichText::new("Corner D").strong());
                let pit_coord_d = format!("{:.3}, {:.3}, {:.3}", pit_d_e, pit_d_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = pit_coord_d.clone());
                    }
                    ui.label(egui::RichText::new(&pit_coord_d).monospace());
                });
                
                let all_pit_coords = format!("A: {}\nB: {}\nC: {}\nD: {}", pit_coord_a, pit_coord_b, pit_coord_c, pit_coord_d);
                if ui.button("📋 Copy All Mud Pit Coordinates").clicked() {
                    ui.output_mut(|o| o.copied_text = all_pit_coords.clone());
                }
            }
            
            // Drill site coordinates
            if let Some(site_size) = rig.drill_site_size {
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                
                ui.label(egui::RichText::new("Drill Site Coordinates (Square)").heading());
                ui.label(format!("Site size: {:.2} × {:.2} m", site_size, site_size));
                
                // Square site centered on rig
                let half_size = site_size * 0.5;
                let site_a_e = center_e + half_size * sin_az - half_size * cos_az;
                let site_a_n = center_n + half_size * cos_az + half_size * sin_az;
                
                let site_b_e = center_e + half_size * sin_az + half_size * cos_az;
                let site_b_n = center_n + half_size * cos_az - half_size * sin_az;
                
                let site_c_e = center_e - half_size * sin_az + half_size * cos_az;
                let site_c_n = center_n - half_size * cos_az - half_size * sin_az;
                
                let site_d_e = center_e - half_size * sin_az - half_size * cos_az;
                let site_d_n = center_n - half_size * cos_az + half_size * sin_az;
                
                ui.label(egui::RichText::new("Corner A").strong());
                let site_coord_a = format!("{:.3}, {:.3}, {:.3}", site_a_e, site_a_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = site_coord_a.clone());
                    }
                    ui.label(egui::RichText::new(&site_coord_a).monospace());
                });
                
                ui.label(egui::RichText::new("Corner B").strong());
                let site_coord_b = format!("{:.3}, {:.3}, {:.3}", site_b_e, site_b_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = site_coord_b.clone());
                    }
                    ui.label(egui::RichText::new(&site_coord_b).monospace());
                });
                
                ui.label(egui::RichText::new("Corner C").strong());
                let site_coord_c = format!("{:.3}, {:.3}, {:.3}", site_c_e, site_c_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = site_coord_c.clone());
                    }
                    ui.label(egui::RichText::new(&site_coord_c).monospace());
                });
                
                ui.label(egui::RichText::new("Corner D").strong());
                let site_coord_d = format!("{:.3}, {:.3}, {:.3}", site_d_e, site_d_n, center_z);
                ui.horizontal(|ui| {
                    if ui.button("📋 Copy").clicked() {
                        ui.output_mut(|o| o.copied_text = site_coord_d.clone());
                    }
                    ui.label(egui::RichText::new(&site_coord_d).monospace());
                });
                
                let all_site_coords = format!("A: {}\nB: {}\nC: {}\nD: {}", site_coord_a, site_coord_b, site_coord_c, site_coord_d);
                if ui.button("📋 Copy All Drill Site Coordinates").clicked() {
                    ui.output_mut(|o| o.copied_text = all_site_coords.clone());
                }
            }
        });

    window.open = open;
    if !window.open {
        ui_state.setup_coords_window = None;
    }
}

fn draw_data_group_tables(
    ui: &mut egui::Ui,
    drilling: &mut DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
) {
    if drilling.projects.is_empty() {
        ui.add_space(6.0);
        ui.label("No drilling projects available.");
        return;
    }

    ui.add_space(4.0);
    ui.label("Select a drilling project under each table to open its data.");

    data_group_section(
        ui,
        drilling,
        ui_state,
        DataTableKind::Collar,
        "Collar tables",
    );
    data_group_section(
        ui,
        drilling,
        ui_state,
        DataTableKind::Survey,
        "Survey tables",
    );
    data_group_section(
        ui,
        drilling,
        ui_state,
        DataTableKind::Interval,
        "Interval tables",
    );
    data_group_section(ui, drilling, ui_state, DataTableKind::Point, "Point tables");
}

fn data_group_entry(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let response = ui
        .selectable_label(false, label)
        .on_hover_text("Open table in a separate window");
    if response.hovered() {
        ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
    }
    response
}

fn data_group_section(
    ui: &mut egui::Ui,
    drilling: &mut DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
    kind: DataTableKind,
    title: &str,
) {
    ui.add_space(6.0);
    ui.strong(title);
    ui.indent(title, |ui| {
        for project in &mut drilling.projects {
            let drillhole_count = project.drillholes.len();
            let label = match kind {
                DataTableKind::Collar => {
                    format!("{} – {} drillholes", project.name, drillhole_count)
                }
                DataTableKind::Survey => format!("{} – {} surveys", project.name, drillhole_count),
                DataTableKind::Interval => format!("{} – intervals", project.name),
                DataTableKind::Point => format!("{} – points", project.name),
            };
            let response = data_group_entry(ui, &label);
            if response.clicked() {
                ui_state
                    .open_data_tables
                    .insert(TableWindowKey::new(project.id, kind));
            }
            
            // Add context menu for Interval tables
            if kind == DataTableKind::Interval {
                response.context_menu(|ui| {
                    if ui.button("Add Interval Group").clicked() {
                        // Open interval group creation dialog
                        ui_state.interval_group_editor = Some(IntervalGroupEditor {
                            project_id: project.id,
                            group_id: None,
                            name: String::new(),
                            custom_columns: Vec::new(),
                            open: true,
                            color_column: None,
                            min_value: None,
                            max_value: None,
                            opacity: 0.8,
                            thickness: 1.0,
                        });
                        ui.close_menu();
                    }
                    if ui.button("Import").clicked() {
                        // TODO: Import functionality
                        ui.close_menu();
                    }
                });
                
                // Show interval groups as children of this project entry
                if !project.interval_groups.is_empty() {
                    ui.indent(format!("interval_groups_{}", project.id), |ui| {
                        let mut group_to_delete: Option<u64> = None;
                        
                        for group in &project.interval_groups {
                            let response = ui.selectable_label(false, &group.name);
                            response.context_menu(|ui| {
                                let is_visible = ui_state.visible_interval_group == Some((project.id, group.id));
                                if ui.button(if is_visible { "Hide in Scene" } else { "Toggle in Scene" }).clicked() {
                                    if is_visible {
                                        ui_state.visible_interval_group = None;
                                    } else {
                                        ui_state.visible_interval_group = Some((project.id, group.id));
                                    }
                                    ui.close_menu();
                                }
                                if ui.button("Preview").clicked() {
                                    ui_state.preview_interval_group = Some((project.id, group.id));
                                    ui.close_menu();
                                }
                                if ui.button("Edit").clicked() {
                                    ui_state.interval_group_editor = Some(IntervalGroupEditor {
                                        project_id: project.id,
                                        group_id: Some(group.id),
                                        name: group.name.clone(),
                                        custom_columns: group.custom_columns.clone(),
                                        open: true,
                                        color_column: group.visualization.color_column.clone(),
                                        min_value: group.visualization.min_value,
                                        max_value: group.visualization.max_value,
                                        opacity: group.visualization.opacity,
                                        thickness: group.visualization.thickness,
                                    });
                                    ui.close_menu();
                                }
                                if ui.button("Delete").clicked() {
                                    group_to_delete = Some(group.id);
                                    ui.close_menu();
                                }
                                if ui.button("Export").clicked() {
                                    // TODO: Export functionality
                                    ui.close_menu();
                                }
                            });
                        }
                        
                        // Handle deletion after the loop to avoid borrowing conflicts
                        if let Some(group_id) = group_to_delete {
                            // Remove the group from the project
                            if let Some(index) = project.interval_groups.iter().position(|g| g.id == group_id) {
                                project.interval_groups.remove(index);
                            }
                            
                            // Remove all interval data for this group from all drillholes
                            for drillhole in &mut project.drillholes {
                                drillhole.intervals.remove(&group_id);
                            }
                            
                            // Clear visibility if this group was visible
                            if ui_state.visible_interval_group == Some((project.id, group_id)) {
                                ui_state.visible_interval_group = None;
                            }
                            
                            // Clear preview if this group was being previewed
                            if ui_state.preview_interval_group == Some((project.id, group_id)) {
                                ui_state.preview_interval_group = None;
                            }
                            
                            drilling.dirty = true;
                        }
                    });
                }
            }
        }
    });
}


fn table_kind_title(kind: DataTableKind) -> &'static str {
    match kind {
        DataTableKind::Collar => "Collar Table",
        DataTableKind::Survey => "Survey Table",
        DataTableKind::Interval => "Interval Table",
        DataTableKind::Point => "Point Table",
    }
}

fn table_kind_default_width(kind: DataTableKind) -> f32 {
    match kind {
        DataTableKind::Collar => 720.0,
        DataTableKind::Survey => 640.0,
        DataTableKind::Interval => 480.0,
        DataTableKind::Point => 480.0,
    }
}

fn draw_collar_table(ui: &mut egui::Ui, project: &DrillingProject) {
    if project.drillholes.is_empty() {
        ui.label("No drillholes defined yet for this project.");
        return;
    }

    egui::ScrollArea::both()
        .id_source(format!("collar_table_scroll_{}", project.id))
        .show(ui, |ui| {
            egui::Grid::new(format!("collar_table_grid_{}", project.id))
                .striped(true)
                .min_col_width(90.0)
                .show(ui, |ui| {
                    ui.strong("Hole ID");
                    ui.strong("Azimuth (°)");
                    ui.strong("Dip (°)");
                    ui.strong("Easting");
                    ui.strong("Northing");
                    ui.strong("Elevation");
                    ui.strong("Depth (m)");
                    ui.strong("Rig");
                    ui.strong("Status");
                    ui.end_row();

                    for drillhole in &project.drillholes {
                        let collar = &drillhole.collar;
                        ui.label(drillhole.name.clone());
                        ui.label(format!("{:.1}", drillhole.azimuth_deg));
                        ui.label(format!("{:.1}", drillhole.dip_deg));
                        ui.label(format!("{:.2}", collar.easting));
                        ui.label(format!("{:.2}", collar.northing));
                        ui.label(format!("{:.2}", collar.elevation));
                        ui.label(format!("{:.2}", drillhole.planned_depth));
                        ui.label(rig_display_name(project, drillhole.rig_id));
                        ui.label(drillhole.status.label());
                        ui.end_row();
                    }
                });
        });
}

fn draw_survey_table(
    ui: &mut egui::Ui,
    project: &mut DrillingProject,
) -> bool {
    let mut dirty = false;
    if project.drillholes.is_empty() {
        ui.label("No surveys available yet for this project.");
        return dirty;
    }

    // Store selected drillhole ID in a persistent way
    let combo_id = format!("survey_hole_select_{}", project.id);
    let mut selected_hole_id = ui.data(|d| d.get_temp::<Option<u64>>(egui::Id::new(&combo_id))).flatten();
    
    ui.horizontal(|ui| {
        ui.label("Select drillhole:");
        let selected_text = selected_hole_id
            .and_then(|id| project.drillholes.iter().find(|d| d.id == id))
            .map(|d| d.name.as_str())
            .unwrap_or("Select...");
        
        egui::ComboBox::from_id_source(&combo_id)
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                if ui.selectable_label(selected_hole_id.is_none(), "All drillholes").clicked() {
                    selected_hole_id = None;
                }
                for drillhole in &project.drillholes {
                    let is_selected = selected_hole_id == Some(drillhole.id);
                    if ui.selectable_label(is_selected, &drillhole.name).clicked() {
                        selected_hole_id = Some(drillhole.id);
                    }
                }
            });
    });
    
    // Store the selection
    ui.data_mut(|d| d.insert_temp(egui::Id::new(&combo_id), selected_hole_id));

    ui.separator();

    egui::ScrollArea::both()
        .id_source(format!("survey_table_scroll_{}", project.id))
        .show(ui, |ui| {
            for drillhole in &mut project.drillholes {
                // Filter by selected drillhole if one is selected
                if let Some(selected_id) = selected_hole_id {
                    if drillhole.id != selected_id {
                        continue;
                    }
                }
                
                ui.collapsing(format!("{} - Survey Points", drillhole.name), |ui| {
                    // Show planned survey if no actual survey data
                    if drillhole.survey_points.is_empty() {
                        ui.label(egui::RichText::new("Using planned azimuth/dip (no survey data)").italics());
                        ui.horizontal(|ui| {
                            ui.label("Depth: 0.0 →");
                            ui.label(format!("{:.2} m", drillhole.planned_depth));
                            ui.label(format!("Azimuth: {:.2}°, Dip: {:.2}°", drillhole.azimuth_deg, drillhole.dip_deg));
                        });
                        ui.separator();
                    }

                    // Display and edit survey points
                    egui::Grid::new(format!("survey_points_grid_{}_{}", project.id, drillhole.id))
                        .striped(true)
                        .min_col_width(100.0)
                        .num_columns(5)
                        .show(ui, |ui| {
                            ui.strong("Depth (m)");
                            ui.strong("Azimuth (°)");
                            ui.strong("Dip (°)");
                            ui.strong("");
                            ui.strong("");
                            ui.end_row();

                            // Sort survey points by depth - use indices to maintain references
                            let mut sorted_indices: Vec<usize> = (0..drillhole.survey_points.len()).collect();
                            sorted_indices.sort_by(|&a, &b| {
                                drillhole.survey_points[a].depth.partial_cmp(&drillhole.survey_points[b].depth).unwrap()
                            });

                            let mut to_remove = None;
                            for &point_idx in &sorted_indices {
                                let point = &mut drillhole.survey_points[point_idx];
                                
                                // Inline editing - directly editable fields
                                let depth_id = format!("survey_depth_{}_{}_{}", project.id, drillhole.id, point_idx);
                                let azimuth_id = format!("survey_azimuth_{}_{}_{}", project.id, drillhole.id, point_idx);
                                let dip_id = format!("survey_dip_{}_{}_{}", project.id, drillhole.id, point_idx);
                                
                                let mut depth_str = format!("{:.2}", point.depth);
                                let mut azimuth_str = format!("{:.2}", point.azimuth_deg);
                                let mut dip_str = format!("{:.2}", point.dip_deg);
                                
                                // Check if this point is being edited
                                let is_editing = ui.data(|d| d.get_temp::<bool>(egui::Id::new(&depth_id)).unwrap_or(false));
                                
                                if is_editing {
                                    // Edit mode - show text inputs
                                    if ui.add(egui::TextEdit::singleline(&mut depth_str)
                                        .desired_width(80.0)
                                        .id(egui::Id::new(&depth_id))).changed() {
                                        if let Ok(new_depth) = depth_str.parse::<f32>() {
                                            point.depth = new_depth;
                                            dirty = true;
                                        }
                                    }
                                    
                                    if ui.add(egui::TextEdit::singleline(&mut azimuth_str)
                                        .desired_width(80.0)
                                        .id(egui::Id::new(&azimuth_id))).changed() {
                                        if let Ok(new_azimuth) = azimuth_str.parse::<f32>() {
                                            point.azimuth_deg = new_azimuth;
                                            dirty = true;
                                        }
                                    }
                                    
                                    if ui.add(egui::TextEdit::singleline(&mut dip_str)
                                        .desired_width(80.0)
                                        .id(egui::Id::new(&dip_id))).changed() {
                                        if let Ok(new_dip) = dip_str.parse::<f32>() {
                                            point.dip_deg = new_dip;
                                            dirty = true;
                                        }
                                    }
                                    
                                    if ui.small_button("Done").clicked() {
                                        ui.data_mut(|d| d.insert_temp(egui::Id::new(&depth_id), false));
                                    }
                                } else {
                                    // View mode - show labels
                                    ui.label(format!("{:.2}", point.depth));
                                    ui.label(format!("{:.2}", point.azimuth_deg));
                                    ui.label(format!("{:.2}", point.dip_deg));
                                    
                                    if ui.small_button("Edit").clicked() {
                                        ui.data_mut(|d| d.insert_temp(egui::Id::new(&depth_id), true));
                                    }
                                }
                                
                                if ui.small_button("Delete").clicked() {
                                    to_remove = Some(point_idx);
                                }
                                ui.end_row();
                            }

                            if let Some(idx) = to_remove {
                                drillhole.survey_points.remove(idx);
                                dirty = true;
                            }
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Add Survey Point").clicked() {
                            // Add new survey point at planned depth if empty, or at last point depth + 30m
                            let new_depth = if drillhole.survey_points.is_empty() {
                                drillhole.planned_depth
                            } else {
                                let max_depth = drillhole.survey_points.iter()
                                    .map(|p| p.depth)
                                    .fold(0.0, f32::max);
                                (max_depth + 30.0).min(drillhole.planned_depth)
                            };
                            
                            drillhole.survey_points.push(SurveyPoint {
                                depth: new_depth,
                                azimuth_deg: drillhole.azimuth_deg,
                                dip_deg: drillhole.dip_deg,
                            });
                            dirty = true;
                        }
                    });
                });
            }
        });
    dirty
}

fn draw_interval_table(
    ui: &mut egui::Ui,
    project: &mut DrillingProject,
) -> bool {
    let mut dirty = false;
    
    if project.interval_groups.is_empty() {
        ui.label("No interval groups defined yet. Right-click on the project name in 'Interval tables' to add one.");
        return dirty;
    }
    
    // Show interval groups
    let combo_id = format!("interval_group_select_{}", project.id);
    let mut selected_group_id = ui.data(|d| d.get_temp::<Option<u64>>(egui::Id::new(&combo_id))).flatten();
    
    ui.horizontal(|ui| {
        ui.label("Select interval group:");
        
        let selected_text = selected_group_id
            .and_then(|id| project.interval_groups.iter().find(|g| g.id == id))
            .map(|g| g.name.as_str())
            .unwrap_or("Select...");
        
        egui::ComboBox::from_id_source(&combo_id)
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                for group in &project.interval_groups {
                    let is_selected = selected_group_id == Some(group.id);
                    if ui.selectable_label(is_selected, &group.name).clicked() {
                        selected_group_id = Some(group.id);
                    }
                }
            });
    });
    
    // Store the selection
    ui.data_mut(|d| d.insert_temp(egui::Id::new(&combo_id), selected_group_id));
    
    ui.separator();
    
    if let Some(group_id) = selected_group_id {
        if let Some(group) = project.interval_groups.iter().find(|g| g.id == group_id) {
            ui.label(format!("Interval Group: {}", group.name));
            ui.label(format!("Columns: Hole_ID, From, To, {}", group.custom_columns.join(", ")));
            ui.separator();
            
            // Show interval data for each drillhole
            egui::ScrollArea::both()
                .id_source(format!("interval_table_scroll_{}_{}", project.id, group_id))
                .show(ui, |ui| {
                    for drillhole in &mut project.drillholes {
                        ui.collapsing(format!("{} - Intervals", drillhole.name), |ui| {
                            let intervals = drillhole.intervals.entry(group_id).or_insert_with(Vec::new);
                            
                            // Display intervals in a grid
                            egui::Grid::new(format!("intervals_grid_{}_{}_{}", project.id, group_id, drillhole.id))
                                .striped(true)
                                .min_col_width(80.0)
                                .num_columns(3 + group.custom_columns.len())
                                .show(ui, |ui| {
                                    // Header
                                    ui.strong("From");
                                    ui.strong("To");
                                    for col in &group.custom_columns {
                                        ui.strong(col);
                                    }
                                    ui.strong("");
                                    ui.end_row();
                                    
                                    let mut to_remove = None;
                                    for (idx, interval) in intervals.iter_mut().enumerate() {
                                        let mut from_str = format!("{:.2}", interval.from);
                                        let mut to_str = format!("{:.2}", interval.to);
                                        
                                        let edit_id = format!("interval_edit_{}_{}_{}_{}", project.id, group_id, drillhole.id, idx);
                                        let is_editing = ui.data(|d| d.get_temp::<bool>(egui::Id::new(&edit_id)).unwrap_or(false));
                                        
                                        if is_editing {
                                            if ui.add(egui::TextEdit::singleline(&mut from_str)
                                                .desired_width(60.0)).changed() {
                                                if let Ok(new_from) = from_str.parse::<f32>() {
                                                    interval.from = new_from;
                                                    dirty = true;
                                                }
                                            }
                                            
                                            if ui.add(egui::TextEdit::singleline(&mut to_str)
                                                .desired_width(60.0)).changed() {
                                                if let Ok(new_to) = to_str.parse::<f32>() {
                                                    interval.to = new_to;
                                                    dirty = true;
                                                }
                                            }
                                            
                                            for col_idx in 0..group.custom_columns.len() {
                                                if col_idx < interval.custom_values.len() {
                                                    let mut val = interval.custom_values[col_idx].clone();
                                                    if ui.add(egui::TextEdit::singleline(&mut val)
                                                        .desired_width(80.0)).changed() {
                                                        interval.custom_values[col_idx] = val;
                                                        dirty = true;
                                                    }
                                                } else {
                                                    interval.custom_values.push(String::new());
                                                }
                                            }
                                            
                                            if ui.small_button("Done").clicked() {
                                                ui.data_mut(|d| d.insert_temp(egui::Id::new(&edit_id), false));
                                            }
                                        } else {
                                            ui.label(format!("{:.2}", interval.from));
                                            ui.label(format!("{:.2}", interval.to));
                                            for col_idx in 0..group.custom_columns.len() {
                                                let val = interval.custom_values.get(col_idx)
                                                    .map(|s| s.as_str())
                                                    .unwrap_or("");
                                                ui.label(val);
                                            }
                                            
                                            if ui.small_button("Edit").clicked() {
                                                ui.data_mut(|d| d.insert_temp(egui::Id::new(&edit_id), true));
                                            }
                                        }
                                        
                                        if ui.small_button("Delete").clicked() {
                                            to_remove = Some(idx);
                                        }
                                        ui.end_row();
                                    }
                                    
                                    if let Some(idx) = to_remove {
                                        intervals.remove(idx);
                                        dirty = true;
                                    }
                                });
                            
                            ui.separator();
                            if ui.button("Add Interval").clicked() {
                                intervals.push(IntervalRecord {
                                    hole_id: drillhole.name.clone(),
                                    from: 0.0,
                                    to: 10.0,
                                    custom_values: vec![String::new(); group.custom_columns.len()],
                                });
                                dirty = true;
                            }
                        });
                    }
                });
        }
    }
    
    dirty
}

fn interval_group_editor_window(
    ctx: &egui::Context,
    drilling: &mut DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
) {
    let Some(mut editor) = ui_state.interval_group_editor.take() else {
        return;
    };
    
    if !editor.open {
        return;
    }
    
    let title = if editor.group_id.is_some() {
        "Edit Interval Group"
    } else {
        "Add Interval Group"
    };
    
    let project_id = editor.project_id;
    let group_id = editor.group_id;
    let mut should_save = false;
    let mut name_to_save = String::new();
    let mut columns_to_save = Vec::new();
    let mut viz_to_save: Option<IntervalVisualization> = None;
    
    let mut open = editor.open;
    let mut close_requested = false;
    
    egui::Window::new(title)
        .open(&mut open)
        .default_width(500.0)
        .show(ctx, |ui| {
            ui.label("Group name:");
            ui.text_edit_singleline(&mut editor.name);
            
            ui.add_space(8.0);
            ui.label("Custom columns (besides Hole_ID, From, To):");
            ui.horizontal(|ui| {
                let new_col_id = format!("new_col_input_{}", project_id);
                let mut new_col = ui.data(|d| d.get_temp::<String>(egui::Id::new(&new_col_id))).unwrap_or_default();
                ui.text_edit_singleline(&mut new_col);
                ui.data_mut(|d| d.insert_temp(egui::Id::new(&new_col_id), new_col.clone()));
                if ui.button("Add Column").clicked() && !new_col.trim().is_empty() {
                    editor.custom_columns.push(new_col.trim().to_string());
                    // Clear the input after adding
                    ui.data_mut(|d| d.insert_temp(egui::Id::new(&new_col_id), String::new()));
                }
            });
            
            ui.add_space(4.0);
            let mut to_remove = None;
            for (idx, col) in editor.custom_columns.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(col);
                    if ui.small_button("Remove").clicked() {
                        to_remove = Some(idx);
                    }
                });
            }
            if let Some(idx) = to_remove {
                editor.custom_columns.remove(idx);
            }
            
            ui.add_space(12.0);
            ui.separator();
            ui.label("Visualization Settings");
            
            // Color column selection
            ui.horizontal(|ui| {
                ui.label("Color by column:");
                let mut color_col_options = vec!["None".to_string()];
                color_col_options.extend(editor.custom_columns.iter().cloned());
                
                let selected_idx = editor.color_column.as_ref()
                    .and_then(|col| color_col_options.iter().position(|c| c == col))
                    .unwrap_or(0);
                
                egui::ComboBox::from_id_source(format!("color_col_{}", project_id))
                    .selected_text(color_col_options.get(selected_idx).unwrap_or(&"None".to_string()))
                    .show_ui(ui, |ui| {
                        for (idx, opt) in color_col_options.iter().enumerate() {
                            if ui.selectable_label(selected_idx == idx, opt).clicked() {
                                if idx == 0 {
                                    editor.color_column = None;
                                } else {
                                    editor.color_column = Some(opt.clone());
                                }
                            }
                        }
                    });
            });
            
            if let Some(ref col_name) = editor.color_column {
                // Check if column is numeric by looking at existing data
                let mut is_numeric = false;
                if let Some(proj) = drilling.projects.iter().find(|p| p.id == project_id) {
                    if let Some(col_idx) = proj.interval_groups.iter()
                        .find(|g| g.id == group_id.unwrap_or(0))
                        .and_then(|g| g.custom_columns.iter().position(|c| c == col_name)) {
                        // Check if values are numeric
                        for drillhole in &proj.drillholes {
                            if let Some(intervals) = drillhole.intervals.get(&group_id.unwrap_or(0)) {
                                for interval in intervals {
                                    if let Some(val) = interval.custom_values.get(col_idx) {
                                        if val.parse::<f32>().is_ok() {
                                            is_numeric = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            if is_numeric {
                                break;
                            }
                        }
                    }
                }
                
                if is_numeric {
                    ui.label("Numeric column detected - using gradient coloring");
                    ui.horizontal(|ui| {
                        ui.label("Min value (optional):");
                        let mut min_str = editor.min_value.map(|v| format!("{:.2}", v)).unwrap_or_default();
                        ui.text_edit_singleline(&mut min_str);
                        if let Ok(val) = min_str.parse::<f32>() {
                            editor.min_value = Some(val);
                        } else if min_str.trim().is_empty() {
                            editor.min_value = None;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Max value (optional):");
                        let mut max_str = editor.max_value.map(|v| format!("{:.2}", v)).unwrap_or_default();
                        ui.text_edit_singleline(&mut max_str);
                        if let Ok(val) = max_str.parse::<f32>() {
                            editor.max_value = Some(val);
                        } else if max_str.trim().is_empty() {
                            editor.max_value = None;
                        }
                    });
                } else {
                    ui.label("Category column - using discrete colors");
                    ui.add_space(4.0);
                    
                    // Show and allow editing category colors
                    if let Some(ref col_name) = editor.color_column {
                        // Collect all categories from existing data
                        let mut categories = std::collections::HashSet::new();
                        if let Some(proj) = drilling.projects.iter().find(|p| p.id == project_id) {
                            if let Some(col_idx) = proj.interval_groups.iter()
                                .find(|g| g.id == group_id.unwrap_or(0))
                                .and_then(|g| g.custom_columns.iter().position(|c| c == col_name)) {
                                for drillhole in &proj.drillholes {
                                    if let Some(intervals) = drillhole.intervals.get(&group_id.unwrap_or(0)) {
                                        for interval in intervals {
                                            if let Some(val) = interval.custom_values.get(col_idx) {
                                                if !val.trim().is_empty() && val.parse::<f32>().is_err() {
                                                    categories.insert(val.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        
                        if !categories.is_empty() {
                            let mut sorted_categories: Vec<String> = categories.into_iter().collect();
                            sorted_categories.sort();
                            
                            ui.label("Category colors:");
                            ui.indent("category_colors", |ui| {
                                for category in sorted_categories {
                                    ui.horizontal(|ui| {
                                        ui.label(&category);
                                        
                                        // Get or create color for this category
                                        let color_id = format!("cat_color_{}_{}", project_id, category);
                                        let mut color = ui.data(|d| {
                                            d.get_temp::<[f32; 4]>(egui::Id::new(&color_id))
                                        }).unwrap_or_else(|| {
                                            // Try to get from existing group, or generate new
                                            if let Some(proj) = drilling.projects.iter().find(|p| p.id == project_id) {
                                                if let Some(group) = proj.interval_groups.iter()
                                                    .find(|g| g.id == group_id.unwrap_or(0)) {
                                                    group.visualization.category_colors
                                                        .get(&category)
                                                        .copied()
                                                        .unwrap_or_else(|| {
                                                            let colors = generate_category_colors(&[category.clone()]);
                                                            colors.get(&category).copied().unwrap_or([0.5, 0.5, 0.5, 1.0])
                                                        })
                                                } else {
                                                    let colors = generate_category_colors(&[category.clone()]);
                                                    colors.get(&category).copied().unwrap_or([0.5, 0.5, 0.5, 1.0])
                                                }
                                            } else {
                                                let colors = generate_category_colors(&[category.clone()]);
                                                colors.get(&category).copied().unwrap_or([0.5, 0.5, 0.5, 1.0])
                                            }
                                        });
                                        
                                        // Color picker
                                        let mut color_rgb = [color[0], color[1], color[2]];
                                        if ui.color_edit_button_rgb(&mut color_rgb).changed() {
                                            color[0] = color_rgb[0];
                                            color[1] = color_rgb[1];
                                            color[2] = color_rgb[2];
                                            ui.data_mut(|d| d.insert_temp(egui::Id::new(&color_id), color));
                                        } else {
                                            ui.data_mut(|d| d.insert_temp(egui::Id::new(&color_id), color));
                                        }
                                    });
                                }
                            });
                        }
                    }
                }
            }
            
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Opacity:");
                ui.add(egui::Slider::new(&mut editor.opacity, 0.0..=1.0));
            });
            
            ui.horizontal(|ui| {
                ui.label("Thickness multiplier:");
                ui.add(egui::Slider::new(&mut editor.thickness, 0.1..=3.0));
            });
            
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close_requested = true;
                }
                if ui.button(if group_id.is_some() { "Save" } else { "Add" }).clicked() {
                    if !editor.name.trim().is_empty() {
                        name_to_save = editor.name.trim().to_string();
                        columns_to_save = editor.custom_columns.clone();
                        // Prepare visualization settings
                        let mut viz = IntervalVisualization::default();
                        viz.color_column = editor.color_column.clone();
                        viz.min_value = editor.min_value;
                        viz.max_value = editor.max_value;
                        viz.opacity = editor.opacity;
                        viz.thickness = editor.thickness;
                        // Generate category colors if needed
                        if let Some(ref col_name) = viz.color_column {
                            if let Some(proj) = drilling.projects.iter().find(|p| p.id == project_id) {
                                if let Some(col_idx) = proj.interval_groups.iter()
                                    .find(|g| g.id == group_id.unwrap_or(0))
                                    .and_then(|g| g.custom_columns.iter().position(|c| c == col_name)) {
                                    let mut categories = std::collections::HashSet::new();
                                    for drillhole in &proj.drillholes {
                                        if let Some(intervals) = drillhole.intervals.get(&group_id.unwrap_or(0)) {
                                            for interval in intervals {
                                                if let Some(val) = interval.custom_values.get(col_idx) {
                                                    if !val.trim().is_empty() && val.parse::<f32>().is_err() {
                                                        categories.insert(val.clone());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    // Load colors from UI data or use existing/generated colors
                                    for category in categories {
                                        let color_id = format!("cat_color_{}_{}", project_id, category);
                                        if let Some(existing_group) = proj.interval_groups.iter()
                                            .find(|g| g.id == group_id.unwrap_or(0)) {
                                            // Try to get from existing group first
                                            if let Some(&color) = existing_group.visualization.category_colors.get(&category) {
                                                viz.category_colors.insert(category.clone(), color);
                                            } else {
                                                // Try to get from UI data
                                                let color = ctx.data(|d| {
                                                    d.get_temp::<[f32; 4]>(egui::Id::new(&color_id))
                                                }).unwrap_or_else(|| {
                                                    let colors = generate_category_colors(&[category.clone()]);
                                                    colors.get(&category).copied().unwrap_or([0.5, 0.5, 0.5, 1.0])
                                                });
                                                viz.category_colors.insert(category, color);
                                            }
                                        } else {
                                            // New group - get from UI data or generate
                                            let color = ctx.data(|d| {
                                                d.get_temp::<[f32; 4]>(egui::Id::new(&color_id))
                                            }).unwrap_or_else(|| {
                                                let colors = generate_category_colors(&[category.clone()]);
                                                colors.get(&category).copied().unwrap_or([0.5, 0.5, 0.5, 1.0])
                                            });
                                            viz.category_colors.insert(category, color);
                                        }
                                    }
                                }
                            }
                        }
                        viz_to_save = Some(viz);
                        should_save = true;
                        close_requested = true;
                    }
                }
            });
        });
    
    if close_requested {
        open = false;
    }
    
    // Save outside the window closure to avoid borrowing conflicts
    if should_save {
        // Get new_id before borrowing projects
        let new_id = if group_id.is_none() {
            Some(drilling.next_interval_group_id())
        } else {
            None
        };
        
        if let Some(project) = drilling.projects.iter_mut().find(|p| p.id == project_id) {
            if let Some(existing_id) = group_id {
                // Edit existing
                if let Some(group) = project.interval_groups.iter_mut().find(|g| g.id == existing_id) {
                    group.name = name_to_save;
                    group.custom_columns = columns_to_save;
                    if let Some(viz) = viz_to_save {
                        group.visualization = viz;
                    }
                }
            } else if let Some(id) = new_id {
                // Add new
                project.interval_groups.push(IntervalGroup {
                    id,
                    name: name_to_save,
                    custom_columns: columns_to_save,
                    visualization: viz_to_save.unwrap_or_default(),
                });
            }
            drilling.dirty = true;
        }
    }
    
    // Update editor state and put it back
    editor.open = open;
    if open {
        ui_state.interval_group_editor = Some(editor);
    }
}

fn interval_group_preview_window(
    ctx: &egui::Context,
    drilling: &DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
) {
    let Some((project_id, group_id)) = ui_state.preview_interval_group else {
        return;
    };
    
    let Some(project) = drilling.projects.iter().find(|p| p.id == project_id) else {
        ui_state.preview_interval_group = None;
        return;
    };
    
    let Some(group) = project.interval_groups.iter().find(|g| g.id == group_id) else {
        ui_state.preview_interval_group = None;
        return;
    };
    
    let title = format!("Preview: {} - {}", project.name, group.name);
    let mut open = true;
    let mut close_requested = false;
    
    // Collect all intervals for this group from all drillholes
    let mut all_intervals: Vec<(&String, &IntervalRecord)> = Vec::new();
    for drillhole in &project.drillholes {
        if let Some(intervals) = drillhole.intervals.get(&group_id) {
            for interval in intervals {
                all_intervals.push((&drillhole.name, interval));
            }
        }
    }
    
    // Sort by hole_id, then by from depth
    all_intervals.sort_by(|a, b| {
        match a.0.cmp(b.0) {
            std::cmp::Ordering::Equal => a.1.from.partial_cmp(&b.1.from).unwrap_or(std::cmp::Ordering::Equal),
            other => other,
        }
    });
    
    egui::Window::new(&title)
        .open(&mut open)
        .default_size([800.0, 600.0])
        .show(ctx, |ui| {
            ui.label(format!("Interval Group: {}", group.name));
            ui.label(format!("Columns: Hole_ID, From, To, {}", group.custom_columns.join(", ")));
            ui.separator();
            
            if all_intervals.is_empty() {
                ui.label("No interval data available for this group.");
                ui.label("Add intervals in the Interval Tables window.");
            } else {
                egui::ScrollArea::both()
                    .id_source(format!("interval_preview_scroll_{}_{}", project_id, group_id))
                    .show(ui, |ui| {
                        egui::Grid::new(format!("interval_preview_grid_{}_{}", project_id, group_id))
                            .num_columns(3 + group.custom_columns.len())
                            .striped(true)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                // Header row
                                ui.strong("Hole_ID");
                                ui.strong("From (m)");
                                ui.strong("To (m)");
                                for col_name in &group.custom_columns {
                                    ui.strong(col_name);
                                }
                                ui.end_row();
                                
                                // Data rows
                                for (hole_id, interval) in &all_intervals {
                                    ui.label(hole_id.as_str());
                                    ui.label(format!("{:.2}", interval.from));
                                    ui.label(format!("{:.2}", interval.to));
                                    
                                    for (col_idx, _col_name) in group.custom_columns.iter().enumerate() {
                                        let value = interval.custom_values.get(col_idx)
                                            .map(|s| s.as_str())
                                            .unwrap_or("");
                                        ui.label(value);
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(format!("Total intervals: {}", all_intervals.len()));
                if ui.button("Close").clicked() {
                    close_requested = true;
                }
            });
        });
    
    if close_requested {
        open = false;
    }
    
    if !open {
        ui_state.preview_interval_group = None;
    }
}

// Turbo color palette: converts value in [0, 1] to RGB
fn turbo_color(t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    // Turbo colormap approximation (simplified version)
    // Based on: https://ai.googleblog.com/2019/08/turbo-improved-rainbow-colormap-for.html
    let r = if t < 0.25 {
        let x = t * 4.0;
        0.0 + x * 0.0
    } else if t < 0.5 {
        let x = (t - 0.25) * 4.0;
        0.0 + x * 0.0
    } else if t < 0.75 {
        let x = (t - 0.5) * 4.0;
        0.0 + x * 0.0
    } else {
        let x = (t - 0.75) * 4.0;
        0.0 + x * 1.0
    };
    
    // Simplified turbo approximation - using a more accurate version
    let r = (34.61 + t * (1172.33 - t * (10793.56 - t * (33300.12 - t * (38394.49 - t * 14825.05))))) / 255.0;
    let g = (23.31 + t * (557.33 + t * (1225.33 - t * (6034.15 - t * (10236.66 - t * 4332.06))))) / 255.0;
    let b = (27.2 + t * (3211.1 - t * (15327.97 - t * (27814.12 - t * (22569.18 - t * 6838.66))))) / 255.0;
    
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

// Generate category colors automatically
fn generate_category_colors(categories: &[String]) -> std::collections::HashMap<String, [f32; 4]> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    
    let mut color_map = std::collections::HashMap::new();
    let mut sorted_categories = categories.to_vec();
    sorted_categories.sort();
    
    // Use a color palette with good distinction
    let base_colors: &[[f32; 3]] = &[
        [0.9, 0.1, 0.1], // Red
        [0.1, 0.9, 0.1], // Green
        [0.1, 0.1, 0.9], // Blue
        [0.9, 0.9, 0.1], // Yellow
        [0.9, 0.1, 0.9], // Magenta
        [0.1, 0.9, 0.9], // Cyan
        [1.0, 0.5, 0.0], // Orange
        [0.5, 0.0, 1.0], // Purple
        [0.0, 0.5, 1.0], // Light Blue
        [1.0, 0.0, 0.5], // Pink
        [0.5, 1.0, 0.0], // Lime
        [0.0, 1.0, 0.5], // Spring Green
    ];
    
    for (idx, category) in sorted_categories.iter().enumerate() {
        let color_idx = idx % base_colors.len();
        let base_color = base_colors[color_idx];
        // Add some variation based on hash for more categories
        let mut hasher = DefaultHasher::new();
        category.hash(&mut hasher);
        let hash = hasher.finish();
        let variation = ((hash % 100) as f32 / 100.0) * 0.2 - 0.1; // -0.1 to 0.1
        
        let color = [
            (base_color[0] + variation).clamp(0.0, 1.0),
            (base_color[1] + variation).clamp(0.0, 1.0),
            (base_color[2] + variation).clamp(0.0, 1.0),
            1.0,
        ];
        color_map.insert(category.clone(), color);
    }
    
    color_map
}

fn rig_display_name(project: &DrillingProject, rig_id: Option<u64>) -> String {
    match rig_id {
        Some(id) => {
            if let Some(rig) = project.rigs.iter().find(|r| r.id == id) {
                if rig.active {
                    rig.rig_id.clone()
                } else {
                    format!("{} (Suspended)", rig.rig_id)
                }
            } else {
                "Removed".into()
            }
        }
        None => "-".into(),
    }
}

fn sync_drilling_to_project(session: &mut ProjectSession, drilling: &DrillingWorkspace) {
    let Some(project) = session.current.as_mut() else {
        return;
    };

    let mut collars = Vec::new();
    let mut surveys = Vec::new();

    for project_data in &drilling.projects {
        for drillhole in &project_data.drillholes {
            let collar = &drillhole.collar;
            collars.push(CollarRecord {
                hole_id: drillhole.name.clone(),
                x: collar.easting as f64,
                y: collar.northing as f64,
                z: collar.elevation as f64,
                elevation: Some(collar.elevation as f64),
            });

            surveys.push(SurveyRecord {
                hole_id: drillhole.name.clone(),
                depth: 0.0,
                azimuth_deg: drillhole.azimuth_deg as f64,
                dip_deg: drillhole.dip_deg as f64,
            });
            let depth = drillhole.planned_depth.max(0.0) as f64;
            surveys.push(SurveyRecord {
                hole_id: drillhole.name.clone(),
                depth,
                azimuth_deg: drillhole.azimuth_deg as f64,
                dip_deg: drillhole.dip_deg as f64,
            });
        }
    }

    project.data.collars = collars;
    project.data.surveys = surveys;
}

fn autosave_drilling_workspace(session: &mut ProjectSession, workspace: &mut DrillingWorkspace) {
    let Some(project) = session.current.as_ref() else {
        return;
    };

    if !workspace.dirty() {
        return;
    }

    if let Err(err) = workspace.save_if_dirty(&project.root) {
        session.status = Some(format!("Failed to save drilling data: {err}"));
        session.push_log(format!("Failed to save drilling data: {err}"));
    }
}

fn autosave_scene_layers(scene_layers: &mut SceneLayers) {
    // Scene layers state is managed in memory only
    // The dirty flag is used to trigger scene updates, not persistence
    // Scene layer visibility/state could be persisted in the future if needed
    if scene_layers.dirty {
        // Reset dirty flag after scene updates are processed
        // (actual updates happen in sync_workspace_scene)
    }
}

fn export_drilling_project(
    project: &DrillingProject,
    session: &mut ProjectSession,
) -> Result<PathBuf, String> {
    // Ask user to select export location
    let Some(export_path) = rfd::FileDialog::new()
        .set_file_name(&format!("{}.zip", project.name))
        .add_filter("ZIP Archive", &["zip"])
        .save_file()
    else {
        return Err("Export cancelled by user.".into());
    };

    // Create ZIP file
    let file = File::create(&export_path)
        .map_err(|e| format!("Failed to create ZIP file: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let options = FileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    // Export Collar table
    let mut collar_csv = Vec::new();
    {
        let mut writer = Writer::from_writer(&mut collar_csv);
        writer.write_record(&["HOLE_ID", "X", "Y", "Z", "ELEV", "AZIMUTH_deg", "DIP_deg", "DEPTH_m", "RIG", "STATUS"])
            .map_err(|e| format!("Failed to write collar header: {e}"))?;
        
        for drillhole in &project.drillholes {
            let collar = &drillhole.collar;
            let rig_name = drillhole.rig_id
                .and_then(|rig_id| project.rigs.iter().find(|r| r.id == rig_id))
                .map(|rig| rig.rig_id.as_str())
                .unwrap_or("");
            let status = drillhole.status.label();
            
            writer.write_record(&[
                &drillhole.name,
                &format!("{:.6}", collar.easting as f64),
                &format!("{:.6}", collar.northing as f64),
                &format!("{:.6}", collar.elevation as f64),
                &format!("{:.6}", collar.elevation as f64),
                &format!("{:.6}", drillhole.azimuth_deg as f64),
                &format!("{:.6}", drillhole.dip_deg as f64),
                &format!("{:.6}", drillhole.planned_depth as f64),
                rig_name,
                status,
            ]).map_err(|e| format!("Failed to write collar record: {e}"))?;
        }
        writer.flush().map_err(|e| format!("Failed to flush collar CSV: {e}"))?;
    }
    zip.start_file("COLLAR/collar.csv", options)
        .map_err(|e| format!("Failed to add collar CSV to ZIP: {e}"))?;
    zip.write_all(&collar_csv)
        .map_err(|e| format!("Failed to write collar CSV to ZIP: {e}"))?;

    // Export Survey table
    let mut survey_csv = Vec::new();
    {
        let mut writer = Writer::from_writer(&mut survey_csv);
        writer.write_record(&["HOLE_ID", "DEPTH", "AZIMUTH_deg", "DIP_deg"])
            .map_err(|e| format!("Failed to write survey header: {e}"))?;
        
        for drillhole in &project.drillholes {
            // Start point (depth 0)
            writer.write_record(&[
                &drillhole.name,
                "0.0",
                &format!("{:.6}", drillhole.azimuth_deg as f64),
                &format!("{:.6}", drillhole.dip_deg as f64),
            ]).map_err(|e| format!("Failed to write survey start record: {e}"))?;
            
            // End point (planned depth)
            let depth = drillhole.planned_depth.max(0.0) as f64;
            writer.write_record(&[
                &drillhole.name,
                &format!("{:.6}", depth),
                &format!("{:.6}", drillhole.azimuth_deg as f64),
                &format!("{:.6}", drillhole.dip_deg as f64),
            ]).map_err(|e| format!("Failed to write survey end record: {e}"))?;
        }
        writer.flush().map_err(|e| format!("Failed to flush survey CSV: {e}"))?;
    }
    zip.start_file("SURVEY/survey.csv", options)
        .map_err(|e| format!("Failed to add survey CSV to ZIP: {e}"))?;
    zip.write_all(&survey_csv)
        .map_err(|e| format!("Failed to write survey CSV to ZIP: {e}"))?;

    // Export Interval (Assay) table - empty with headers
    let mut assay_csv = Vec::new();
    {
        let mut writer = Writer::from_writer(&mut assay_csv);
        writer.write_record(&["HOLE_ID", "FROM", "TO", "AU_ppm", "CU_pct"])
            .map_err(|e| format!("Failed to write assay header: {e}"))?;
        writer.flush().map_err(|e| format!("Failed to flush assay CSV: {e}"))?;
    }
    zip.start_file("ASSAY/assay.csv", options)
        .map_err(|e| format!("Failed to add assay CSV to ZIP: {e}"))?;
    zip.write_all(&assay_csv)
        .map_err(|e| format!("Failed to write assay CSV to ZIP: {e}"))?;

    // Export Interval (Lithology) table - empty with headers
    let mut lith_csv = Vec::new();
    {
        let mut writer = Writer::from_writer(&mut lith_csv);
        writer.write_record(&["HOLE_ID", "FROM", "TO", "CODE", "DESCRIPTION"])
            .map_err(|e| format!("Failed to write lithology header: {e}"))?;
        writer.flush().map_err(|e| format!("Failed to flush lithology CSV: {e}"))?;
    }
    zip.start_file("LITH/lithology.csv", options)
        .map_err(|e| format!("Failed to add lithology CSV to ZIP: {e}"))?;
    zip.write_all(&lith_csv)
        .map_err(|e| format!("Failed to write lithology CSV to ZIP: {e}"))?;

    // Export Point table - empty with placeholder header
    let mut point_csv = Vec::new();
    {
        let mut writer = Writer::from_writer(&mut point_csv);
        writer.write_record(&["HOLE_ID", "DEPTH", "X", "Y", "Z"])
            .map_err(|e| format!("Failed to write point header: {e}"))?;
        writer.flush().map_err(|e| format!("Failed to flush point CSV: {e}"))?;
    }
    zip.start_file("POINT/point.csv", options)
        .map_err(|e| format!("Failed to add point CSV to ZIP: {e}"))?;
    zip.write_all(&point_csv)
        .map_err(|e| format!("Failed to write point CSV to ZIP: {e}"))?;

    // Finalize ZIP
    zip.finish()
        .map_err(|e| format!("Failed to finalize ZIP file: {e}"))?;

    Ok(export_path)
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
    world_point: Vec3,
}

fn drillhole_manager_ui(
    ui: &mut egui::Ui,
    workspace: &mut DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
    scene_layers: &mut SceneLayers,
    session: &mut ProjectSession,
) {
    ui.label("Create a drilling project to organise planned holes.");
    ui.add_space(6.0);
    egui::Grid::new("drill_project_create")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            ui.label("Project name");
            ui.text_edit_singleline(&mut ui_state.new_project_name);
            ui.end_row();

            ui.label("Code prefix");
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut ui_state.new_project_prefix);
                ui.label("(used for automatic hole naming)");
            });
            ui.end_row();
        });

    if ui
        .add_enabled(
            !ui_state.new_project_name.trim().is_empty()
                && !ui_state.new_project_prefix.trim().is_empty(),
            egui::Button::new("Add drilling project"),
        )
        .clicked()
    {
        let name = ui_state.new_project_name.trim().to_owned();
        let prefix = ui_state.new_project_prefix.trim().to_uppercase();
        let project_id = {
            let project = workspace.create_project(name.clone(), prefix.clone());
            project.id
        };
        workspace.loaded_projects.insert(project_id);
        scene_layers.state_mut(SceneNodeId::Drillholes).visible = true;
        scene_layers.dirty = true;
        session.status = Some(format!("Drilling project '{name}' created."));
        ui_state.new_project_name.clear();
        ui_state.new_project_prefix = prefix;
    }

    ui.add_space(12.0);
    if workspace.projects.is_empty() {
        ui.label(
            egui::RichText::new("No drilling projects yet.")
                .italics()
                .weak(),
        );
        return;
    }

    egui::Grid::new("drill_project_list")
        .striped(true)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.strong("Project");
            ui.strong("Holes");
            ui.strong("Rigs");
            ui.strong("Actions");
            ui.end_row();

            let mut remove_project = None;

            for project in &workspace.projects {
                let selected = ui_state.selected_project == Some(project.id);
                if ui
                    .selectable_label(selected, &project.name)
                    .on_hover_text("Select project")
                    .clicked()
                {
                    ui_state.selected_project = Some(project.id);
                }

                ui.label(project.drillholes.len().to_string());
                ui.label(project.rigs.len().to_string());
                ui.horizontal(|ui| {
                    let mut loaded = workspace.loaded_projects.contains(&project.id);
                    if ui.toggle_value(&mut loaded, "Load").changed() {
                        if loaded {
                            workspace.loaded_projects.insert(project.id);
                            scene_layers.state_mut(SceneNodeId::Drillholes).visible = true;
                        } else {
                            workspace.loaded_projects.remove(&project.id);
                        }
                        scene_layers.dirty = true;
                    }

                    if ui.small_button("Edit").clicked() {
                        ui_state.drillhole_form.reset();
                        ui_state.editor_project = Some(project.id);
                        ui_state.selected_project = Some(project.id);
                    }

                    if ui.small_button("Delete").clicked() {
                        remove_project = Some(project.id);
                    }
                });

                ui.end_row();
            }

            if let Some(project_id) = remove_project {
                workspace.remove_project(project_id);
                workspace.loaded_projects.remove(&project_id);
                if ui_state.selected_project == Some(project_id) {
                    ui_state.selected_project = None;
                }
                if ui_state.editor_project == Some(project_id) {
                    ui_state.editor_project = None;
                    ui_state.drillhole_form.reset();
                }
                session.status = Some("Drilling project removed.".into());
            }
        });
}

fn drillhole_editor_window(
    ctx: &egui::Context,
    workspace: &mut DrillingWorkspace,
    ui_state: &mut DrillholeUiState,
    session: &mut ProjectSession,
    scene_layers: &mut SceneLayers,
    preview: &mut DrillholePreview,
    topography: Option<&TopographyData>,
) {
    let Some(project_id) = ui_state.editor_project else {
        return;
    };

    let Some(index) = workspace
        .projects
        .iter()
        .position(|project| project.id == project_id)
    else {
        ui_state.editor_project = None;
        return;
    };

    #[derive(Clone)]
    struct DrillholeCreateAction {
        name: String,
        collar: CollarLocation,
        azimuth: f32,
        dip: f32,
        planned_depth: f32,
        status: DrillholeStatus,
        rig_id: Option<u64>,
        crew_id: Option<u64>,
    }

    struct DrillholeUpdateAction {
        id: u64,
        name: Option<String>,
        collar: CollarLocation,
        azimuth: f32,
        dip: f32,
        planned_depth: f32,
        status: DrillholeStatus,
        rig_id: Option<u64>,
        crew_id: Option<u64>,
    }

    struct RigCreateAction {
        rig_id: String,
        company: String,
        shift_length: ShiftLength,
        plan: ShiftPlan,
        crews: Vec<CrewEntry>,
        length: Option<f32>,
        width: Option<f32>,
        height: Option<f32>,
        color: Option<[f32; 4]>,
        mud_pump_position: Option<MudPumpPosition>,
        mud_pit_size: Option<(f32, f32)>,
        mud_pit_distance: Option<f32>,
        drill_site_size: Option<f32>,
        edit_id: Option<u64>, // If Some, update existing rig; if None, create new
    }

    #[derive(Default)]
    struct EditorActions {
        remove_drillhole: Option<u64>,
        update_drillhole: Option<DrillholeUpdateAction>,
        add_drillhole: Option<DrillholeCreateAction>,
        create_rig: Option<RigCreateAction>,
        status: Option<String>,
        reset_drill_form: bool,
        reset_rig_form: bool,
    }

    impl EditorActions {
        fn set_status<S: Into<String>>(&mut self, msg: S) {
            if self.status.is_none() {
                self.status = Some(msg.into());
            }
        }
    }

    let mut actions = EditorActions::default();
    let project_snapshot = workspace.projects[index].clone();
    let project_id = project_snapshot.id;
    let project_name = project_snapshot.name.clone();
    let mut open = true;
    egui::Window::new(format!("Drilling Project: {project_name}"))
        .open(&mut open)
        .resizable(true)
        .scroll([false, true])
        .show(ctx, |ui| {
            let project = &project_snapshot;
            ui.heading("Drillholes");
            ui.add_space(4.0);
            if project.drillholes.is_empty() {
                ui.label(egui::RichText::new("No drillholes defined yet.").italics());
            } else {
                egui::Grid::new("drillhole_list")
                    .num_columns(2)
                    .striped(true)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for drillhole in &project.drillholes {
                            ui.label(format!(
                                "{} | E {:.2} N {:.2} Z {:.2} | Az {:.1}° Dip {:.1}° | {}",
                                drillhole.name,
                                drillhole.collar.easting,
                                drillhole.collar.northing,
                                drillhole.collar.elevation,
                                drillhole.azimuth_deg,
                                drillhole.dip_deg,
                                drillhole.status.label()
                            ));
                            ui.horizontal(|ui| {
                                if ui.small_button("Edit").clicked() {
                                    ui_state.drillhole_form.populate_from(drillhole);
                                    ui_state.drillhole_form.rig_selection = drillhole.rig_id;
                                    ui_state.drillhole_form.crew_selection =
                                        drillhole.crew_ids.first().copied();
                                }
                                if ui.small_button("Remove").clicked() {
                                    actions.remove_drillhole = Some(drillhole.id);
                                }
                            });
                            ui.end_row();
                        }
                    });
            }

            ui.add_space(12.0);
            ui.separator();
            ui.heading(if ui_state.drillhole_form.edit_id.is_some() {
                "Edit drillhole"
            } else {
                "Add drillhole"
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut ui_state.drillhole_form.name);
            });
            ui.horizontal(|ui| {
                ui.label("Easting");
                ui.add(egui::DragValue::new(&mut ui_state.drillhole_form.easting).speed(1.0));
                ui.label("Northing");
                ui.add(egui::DragValue::new(&mut ui_state.drillhole_form.northing).speed(1.0));
            });
            ui.horizontal(|ui| {
                ui.label("Elevation");
                ui.add(egui::DragValue::new(&mut ui_state.drillhole_form.elevation).speed(0.5));
                if let Some(topo) = topography {
                    if ui.button("Fit to topo").clicked() {
                        let east = ui_state.drillhole_form.easting as f64;
                        let north = ui_state.drillhole_form.northing as f64;
                        match topo.sample_height(east, north) {
                            Some(height) => {
                                ui_state.drillhole_form.elevation = height;
                                actions.set_status("Elevation fitted to topography.");
                            }
                            None => {
                                actions.set_status("Point is outside topography extent.");
                            }
                        }
                    }
                }
            });

            ui.horizontal(|ui| {
                let button_label = if ui_state.awaiting_pick {
                    "Picking… (click terrain or press to cancel)"
                } else {
                    "Pick from scene"
                };
                if ui.button(button_label).clicked() {
                    ui_state.awaiting_pick = !ui_state.awaiting_pick;
                    if ui_state.awaiting_pick {
                        actions.set_status("Click the topography to capture collar coordinates.");
                    }
                }
                if ui_state.awaiting_pick && ui.button("Cancel").clicked() {
                    ui_state.awaiting_pick = false;
                }
            });

            ui.horizontal(|ui| {
                ui.label("Azimuth");
                ui.add(
                    egui::Slider::new(&mut ui_state.drillhole_form.azimuth, 0.0..=359.0)
                        .suffix("°"),
                );
                ui.label("Dip");
                ui.add(
                    egui::Slider::new(&mut ui_state.drillhole_form.dip, -90.0..=90.0).suffix("°"),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Planned depth");
                ui.add(
                    egui::DragValue::new(&mut ui_state.drillhole_form.planned_depth)
                        .speed(1.0)
                        .suffix(" m"),
                );
            });

            if !DrillholeStatus::ALL.is_empty() {
                ui_state.drillhole_form.status_index = ui_state
                    .drillhole_form
                    .status_index
                    .min(DrillholeStatus::ALL.len() - 1);
            }

            egui::ComboBox::from_label("Status")
                .selected_text(DrillholeStatus::ALL[ui_state.drillhole_form.status_index].label())
                .show_ui(ui, |ui| {
                    for (idx, status) in DrillholeStatus::ALL.iter().enumerate() {
                        if ui
                            .selectable_label(
                                ui_state.drillhole_form.status_index == idx,
                                status.label(),
                            )
                            .clicked()
                        {
                            ui_state.drillhole_form.status_index = idx;
                        }
                    }
                });

            if !project.rigs.is_empty() {
                egui::ComboBox::from_label("Rig")
                    .selected_text(match ui_state.drillhole_form.rig_selection {
                        Some(rig_id) => project
                            .rigs
                            .iter()
                            .find(|rig| rig.id == rig_id)
                            .map(|rig| rig.rig_id.as_str())
                            .unwrap_or("Unassigned"),
                        None => "Unassigned",
                    })
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                ui_state.drillhole_form.rig_selection.is_none(),
                                "Unassigned",
                            )
                            .clicked()
                        {
                            ui_state.drillhole_form.rig_selection = None;
                            ui_state.drillhole_form.crew_selection = None;
                        }
                        for rig in &project.rigs {
                            if ui
                                .selectable_label(
                                    ui_state.drillhole_form.rig_selection == Some(rig.id),
                                    rig.rig_id.as_str(),
                                )
                                .clicked()
                            {
                                ui_state.drillhole_form.rig_selection = Some(rig.id);
                                if !rig.crews.iter().any(|crew| {
                                    Some(crew.id) == ui_state.drillhole_form.crew_selection
                                }) {
                                    ui_state.drillhole_form.crew_selection = None;
                                }
                            }
                        }
                    });

                if let Some(rig_id) = ui_state.drillhole_form.rig_selection {
                    if let Some(rig) = project.rigs.iter().find(|rig| rig.id == rig_id) {
                        if ui_state.drillhole_form.edit_id.is_some() {
                            let crew_label = ui_state
                                .drillhole_form
                                .crew_selection
                                .and_then(|crew_id| {
                                    rig.crews.iter().find(|crew| crew.id == crew_id)
                                })
                                .map(|crew| format!("{} ({})", crew.name, crew.slot.label()))
                                .unwrap_or_else(|| "No crew assigned".to_string());
                            ui.label(format!("Crew: {crew_label}"));
                        } else {
                            egui::ComboBox::from_label("Crew")
                                .selected_text(match ui_state.drillhole_form.crew_selection {
                                    Some(crew_id) => rig
                                        .crews
                                        .iter()
                                        .find(|crew| crew.id == crew_id)
                                        .map(|crew| crew.name.as_str())
                                        .unwrap_or("Unassigned"),
                                    None => "Unassigned",
                                })
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            ui_state.drillhole_form.crew_selection.is_none(),
                                            "Unassigned",
                                        )
                                        .clicked()
                                    {
                                        ui_state.drillhole_form.crew_selection = None;
                                    }
                                    for crew in &rig.crews {
                                        if ui
                                            .selectable_label(
                                                ui_state.drillhole_form.crew_selection
                                                    == Some(crew.id),
                                                format!("{} ({})", crew.name, crew.slot.label()),
                                            )
                                            .clicked()
                                        {
                                            ui_state.drillhole_form.crew_selection = Some(crew.id);
                                        }
                                    }
                                });
                        }
                    }
                }
            }

            let current_status = DrillholeStatus::ALL[ui_state.drillhole_form.status_index];

            let current_draft = DraftDrillhole {
                collar: CollarLocation {
                    easting: ui_state.drillhole_form.easting,
                    northing: ui_state.drillhole_form.northing,
                    elevation: ui_state.drillhole_form.elevation,
                },
                azimuth: ui_state.drillhole_form.azimuth,
                dip: ui_state.drillhole_form.dip,
                planned_depth: ui_state.drillhole_form.planned_depth.max(0.0),
            };

            preview.data = Some(PendingPreview {
                project_id,
                editing_id: ui_state.drillhole_form.edit_id,
                drillhole: current_draft.clone(),
            });

            ui.add_space(6.0);
            let button_label = if ui_state.drillhole_form.edit_id.is_some() {
                "Apply changes"
            } else {
                "Add drillhole"
            };
            if ui.button(button_label).clicked() {
                let status = current_status;
                let collar = CollarLocation {
                    easting: ui_state.drillhole_form.easting,
                    northing: ui_state.drillhole_form.northing,
                    elevation: ui_state.drillhole_form.elevation,
                };

                if let Some(edit_id) = ui_state.drillhole_form.edit_id {
                    let name = ui_state.drillhole_form.name.trim();
                    actions.update_drillhole = Some(DrillholeUpdateAction {
                        id: edit_id,
                        name: if name.is_empty() {
                            None
                        } else {
                            Some(name.to_owned())
                        },
                        collar,
                        azimuth: ui_state.drillhole_form.azimuth,
                        dip: ui_state.drillhole_form.dip,
                        planned_depth: ui_state.drillhole_form.planned_depth.max(0.0),
                        status,
                        rig_id: ui_state.drillhole_form.rig_selection,
                        crew_id: ui_state.drillhole_form.crew_selection,
                    });
                    actions.set_status("Drillhole details updated.");
                    actions.reset_drill_form = true;
                } else {
                    actions.add_drillhole = Some(DrillholeCreateAction {
                        name: ui_state.drillhole_form.name.clone(),
                        collar,
                        azimuth: ui_state.drillhole_form.azimuth,
                        dip: ui_state.drillhole_form.dip,
                        planned_depth: ui_state.drillhole_form.planned_depth.max(0.0),
                        status,
                        rig_id: ui_state.drillhole_form.rig_selection,
                        crew_id: ui_state.drillhole_form.crew_selection,
                    });
                    actions.set_status("Drillhole added to project.");
                    actions.reset_drill_form = true;
                }
            }

            ui.add_space(18.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut ui_state.rig_settings_open, "Rig settings");
                ui.label("Manage drill rigs and crews.");
            });

            if ui_state.rig_settings_open {
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut ui_state.rig_form.rig_id)
                        .hint_text("Rig identifier"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut ui_state.rig_form.company)
                        .hint_text("Drilling contractor"),
                );

                if !ShiftLength::ALL.is_empty() {
                    let max = ShiftLength::ALL.len() - 1;
                    ui_state.rig_form.shift_length_index =
                        ui_state.rig_form.shift_length_index.min(max);
                }

                let mut shift_length_changed = false;
                egui::ComboBox::from_label("Shift length")
                    .selected_text(ShiftLength::ALL[ui_state.rig_form.shift_length_index].label())
                    .show_ui(ui, |ui| {
                        for (idx, length) in ShiftLength::ALL.iter().enumerate() {
                            if ui
                                .selectable_label(
                                    ui_state.rig_form.shift_length_index == idx,
                                    length.label(),
                                )
                                .clicked()
                            {
                                if ui_state.rig_form.shift_length_index != idx {
                                    ui_state.rig_form.shift_length_index = idx;
                                    shift_length_changed = true;
                                }
                            }
                        }
                    });

                let shift_length = ShiftLength::ALL[ui_state.rig_form.shift_length_index];
                if shift_length_changed {
                    normalize_rig_shift_flags(&mut ui_state.rig_form, shift_length);
                }

                ui.add_space(6.0);
                render_shift_plan_controls(ui, &mut ui_state.rig_form, shift_length);

                ui.add_space(6.0);
                ui.label("Crew members");
                let mut remove_idx = None;
                for (idx, crew) in ui_state.rig_form.crews.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{} ({})",
                            crew.name,
                            shift_slot_label(crew.slot, shift_length)
                        ));
                        if ui.small_button("Remove").clicked() {
                            remove_idx = Some(idx);
                        }
                    });
                }
                if let Some(idx) = remove_idx {
                    ui_state.rig_form.crews.remove(idx);
                }

                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut ui_state.rig_form.new_crew_name)
                            .hint_text("Crew member"),
                    );
                    let available_slots: &[ShiftSlot] = match shift_length {
                        ShiftLength::Hours8 => ShiftSlot::ALL,
                        ShiftLength::Hours12 => &[ShiftSlot::Day, ShiftSlot::Night],
                    };
                    ui_state.rig_form.new_crew_slot_index = ui_state
                        .rig_form
                        .new_crew_slot_index
                        .min(available_slots.len() - 1);
                    egui::ComboBox::from_label("Shift")
                        .selected_text(shift_slot_label(
                            available_slots[ui_state.rig_form.new_crew_slot_index],
                            shift_length,
                        ))
                        .show_ui(ui, |ui| {
                            for (idx, slot) in available_slots.iter().enumerate() {
                                if ui
                                    .selectable_label(
                                        ui_state.rig_form.new_crew_slot_index == idx,
                                        shift_slot_label(*slot, shift_length),
                                    )
                                    .clicked()
                                {
                                    ui_state.rig_form.new_crew_slot_index = idx;
                                }
                            }
                        });
                    if ui
                        .button("Add crew")
                        .on_hover_text("Add crew member to this rig")
                        .clicked()
                    {
                        if !ui_state.rig_form.new_crew_name.trim().is_empty() {
                            let available_slots: &[ShiftSlot] = match shift_length {
                                ShiftLength::Hours8 => ShiftSlot::ALL,
                                ShiftLength::Hours12 => &[ShiftSlot::Day, ShiftSlot::Night],
                            };
                            let slot = available_slots[ui_state.rig_form.new_crew_slot_index];
                            ui_state.rig_form.crews.push(CrewEntry {
                                name: ui_state.rig_form.new_crew_name.trim().to_owned(),
                                slot,
                            });
                            ui_state.rig_form.new_crew_name.clear();
                        } else {
                            actions.set_status("Crew member name cannot be empty.");
                        }
                    }
                });

                ui.add_space(12.0);
                ui.separator();
                ui.label(egui::RichText::new("Rig Dimensions (Optional)").heading());
                ui.label("Enter rig dimensions in meters for 3D visualization.");
                
                ui.horizontal(|ui| {
                    ui.label("Length (m):");
                    let mut length_str = ui_state.rig_form.length.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut length_str).changed() {
                        ui_state.rig_form.length = length_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                
                ui.horizontal(|ui| {
                    ui.label("Width (m):");
                    let mut width_str = ui_state.rig_form.width.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut width_str).changed() {
                        ui_state.rig_form.width = width_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                
                ui.horizontal(|ui| {
                    ui.label("Height (m):");
                    let mut height_str = ui_state.rig_form.height.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut height_str).changed() {
                        ui_state.rig_form.height = height_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                
                ui.add_space(6.0);
                ui.checkbox(&mut ui_state.rig_form.use_custom_color, "Use custom color");
                if ui_state.rig_form.use_custom_color {
                    ui.horizontal(|ui| {
                        ui.label("Color:");
                        let mut rgb = [
                            ui_state.rig_form.color[0],
                            ui_state.rig_form.color[1],
                            ui_state.rig_form.color[2],
                        ];
                        if ui.color_edit_button_rgb(&mut rgb).changed() {
                            ui_state.rig_form.color[0] = rgb[0];
                            ui_state.rig_form.color[1] = rgb[1];
                            ui_state.rig_form.color[2] = rgb[2];
                        }
                    });
                }
                
                ui.add_space(12.0);
                ui.separator();
                ui.label(egui::RichText::new("Mud Pump & Site Configuration (Optional)").heading());
                
                ui.horizontal(|ui| {
                    ui.label("Mud pump position:");
                    let mut pos_idx = ui_state.rig_form.mud_pump_position.map(|p| match p {
                        MudPumpPosition::Left => 0,
                        MudPumpPosition::Right => 1,
                        MudPumpPosition::Rear => 2,
                    }).unwrap_or(0);
                    egui::ComboBox::from_id_source("mud_pump_pos")
                        .selected_text(match pos_idx {
                            0 => "Left",
                            1 => "Right",
                            2 => "Rear",
                            _ => "None",
                        })
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(pos_idx == 0, "Left").clicked() {
                                pos_idx = 0;
                                ui_state.rig_form.mud_pump_position = Some(MudPumpPosition::Left);
                            }
                            if ui.selectable_label(pos_idx == 1, "Right").clicked() {
                                pos_idx = 1;
                                ui_state.rig_form.mud_pump_position = Some(MudPumpPosition::Right);
                            }
                            if ui.selectable_label(pos_idx == 2, "Rear").clicked() {
                                pos_idx = 2;
                                ui_state.rig_form.mud_pump_position = Some(MudPumpPosition::Rear);
                            }
                        });
                    if ui.button("Clear").clicked() {
                        ui_state.rig_form.mud_pump_position = None;
                    }
                });
                
                ui.add_space(6.0);
                ui.label("Mud pit dimensions:");
                ui.horizontal(|ui| {
                    ui.label("Length (m):");
                    let mut length_str = ui_state.rig_form.mud_pit_length.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut length_str).changed() {
                        ui_state.rig_form.mud_pit_length = length_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Width (m):");
                    let mut width_str = ui_state.rig_form.mud_pit_width.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut width_str).changed() {
                        ui_state.rig_form.mud_pit_width = width_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Distance from rig (m):");
                    let mut dist_str = ui_state.rig_form.mud_pit_distance.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut dist_str).changed() {
                        ui_state.rig_form.mud_pit_distance = dist_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                
                ui.add_space(6.0);
                ui.label("Drill site size (square):");
                ui.horizontal(|ui| {
                    ui.label("Side length (m):");
                    let mut size_str = ui_state.rig_form.drill_site_size.map(|v| v.to_string()).unwrap_or_default();
                    if ui.text_edit_singleline(&mut size_str).changed() {
                        ui_state.rig_form.drill_site_size = size_str.parse::<f32>().ok().filter(|&v| v > 0.0);
                    }
                });
                
                ui.add_space(6.0);
                if let Some(edit_id) = ui_state.rig_form.edit_id {
                    // Edit mode
                    if ui.button("Update rig").clicked() {
                        let rig_id = ui_state.rig_form.rig_id.trim();
                        let company = ui_state.rig_form.company.trim();
                        if rig_id.is_empty() {
                            actions.set_status("Rig ID cannot be empty.");
                        } else if company.is_empty() {
                            actions.set_status("Rig company cannot be empty.");
                        } else {
                            let shift_length = ShiftLength::ALL[ui_state.rig_form.shift_length_index];
                            let plan = build_shift_plan_from_form(&ui_state.rig_form, shift_length);
                            actions.create_rig = Some(RigCreateAction {
                                rig_id: rig_id.to_owned(),
                                company: company.to_owned(),
                                shift_length,
                                plan,
                                crews: ui_state.rig_form.crews.clone(),
                                length: ui_state.rig_form.length,
                                width: ui_state.rig_form.width,
                                height: ui_state.rig_form.height,
                                color: if ui_state.rig_form.use_custom_color {
                                    Some(ui_state.rig_form.color)
                                } else {
                                    None
                                },
                                mud_pump_position: ui_state.rig_form.mud_pump_position,
                                mud_pit_size: if let (Some(l), Some(w)) = (ui_state.rig_form.mud_pit_length, ui_state.rig_form.mud_pit_width) {
                                    Some((l, w))
                                } else {
                                    None
                                },
                                mud_pit_distance: ui_state.rig_form.mud_pit_distance,
                                drill_site_size: ui_state.rig_form.drill_site_size,
                                edit_id: Some(edit_id),
                            });
                            actions.set_status("Rig updated.");
                            actions.reset_rig_form = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        actions.reset_rig_form = true;
                    }
                } else {
                    // Create mode
                    if ui.button("Create rig").clicked() {
                        let rig_id = ui_state.rig_form.rig_id.trim();
                        let company = ui_state.rig_form.company.trim();
                        if rig_id.is_empty() {
                            actions.set_status("Rig ID cannot be empty.");
                        } else if company.is_empty() {
                            actions.set_status("Rig company cannot be empty.");
                        } else {
                            let shift_length = ShiftLength::ALL[ui_state.rig_form.shift_length_index];
                            let plan = build_shift_plan_from_form(&ui_state.rig_form, shift_length);
                            actions.create_rig = Some(RigCreateAction {
                                rig_id: rig_id.to_owned(),
                                company: company.to_owned(),
                                shift_length,
                                plan,
                                crews: ui_state.rig_form.crews.clone(),
                                length: ui_state.rig_form.length,
                                width: ui_state.rig_form.width,
                                height: ui_state.rig_form.height,
                                color: if ui_state.rig_form.use_custom_color {
                                    Some(ui_state.rig_form.color)
                                } else {
                                    None
                                },
                                mud_pump_position: ui_state.rig_form.mud_pump_position,
                                mud_pit_size: if let (Some(l), Some(w)) = (ui_state.rig_form.mud_pit_length, ui_state.rig_form.mud_pit_width) {
                                    Some((l, w))
                                } else {
                                    None
                                },
                                mud_pit_distance: ui_state.rig_form.mud_pit_distance,
                                drill_site_size: ui_state.rig_form.drill_site_size,
                                edit_id: None,
                            });
                            actions.set_status("Rig added to project.");
                            actions.reset_rig_form = true;
                        }
                    }
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.heading("Rigs");
            let mut remove_rig = None;
            if project.rigs.is_empty() {
                ui.label(egui::RichText::new("No rigs defined yet.").italics());
            } else {
                for rig in &project.rigs {
                    ui.group(|ui| {
                        let current_active = workspace.projects[index]
                            .rigs
                            .iter()
                            .find(|r| r.id == rig.id)
                            .map(|r| r.active)
                            .unwrap_or(true);
                        let mut new_active = current_active;
                        ui.horizontal(|ui| {
                            ui.strong(&rig.rig_id);
                            ui.label(&rig.company);
                            if ui.checkbox(&mut new_active, "Active").changed() {
                                if let Some(actual) = workspace.projects[index]
                                    .rigs
                                    .iter_mut()
                                    .find(|r| r.id == rig.id)
                                {
                                    actual.active = new_active;
                                    workspace.mark_changed();
                                }
                            }
                            if !new_active {
                                ui.colored_label(
                                    egui::Color32::from_rgb(200, 90, 90),
                                    "(Suspended)",
                                );
                            }
                            if ui.small_button("Edit").clicked() {
                                // Load rig data into form for editing
                                if let Some(actual_rig) = workspace.projects[index]
                                    .rigs
                                    .iter()
                                    .find(|r| r.id == rig.id)
                                {
                                    ui_state.rig_form.rig_id = actual_rig.rig_id.clone();
                                    ui_state.rig_form.company = actual_rig.company.clone();
                                    ui_state.rig_form.shift_length_index = ShiftLength::ALL.iter()
                                        .position(|&l| l == actual_rig.shift_length_hours)
                                        .unwrap_or(0);
                                    ui_state.rig_form.day = actual_rig.shift_plan.day;
                                    ui_state.rig_form.swing = actual_rig.shift_plan.swing;
                                    ui_state.rig_form.night = actual_rig.shift_plan.night;
                                    ui_state.rig_form.crews = actual_rig.crews.iter().map(|c| CrewEntry {
                                        name: c.name.clone(),
                                        slot: c.slot,
                                    }).collect();
                                    ui_state.rig_form.length = actual_rig.length;
                                    ui_state.rig_form.width = actual_rig.width;
                                    ui_state.rig_form.height = actual_rig.height;
                                    ui_state.rig_form.use_custom_color = actual_rig.color.is_some();
                                    ui_state.rig_form.color = actual_rig.color.unwrap_or([0.5, 0.5, 0.5, 1.0]);
                                    ui_state.rig_form.mud_pump_position = actual_rig.mud_pump_position;
                                    if let Some((l, w)) = actual_rig.mud_pit_size {
                                        ui_state.rig_form.mud_pit_length = Some(l);
                                        ui_state.rig_form.mud_pit_width = Some(w);
                                    } else {
                                        ui_state.rig_form.mud_pit_length = None;
                                        ui_state.rig_form.mud_pit_width = None;
                                    }
                                    ui_state.rig_form.mud_pit_distance = actual_rig.mud_pit_distance;
                                    ui_state.rig_form.drill_site_size = actual_rig.drill_site_size;
                                    ui_state.rig_form.edit_id = Some(rig.id);
                                    ui_state.rig_settings_open = true;
                                }
                            }
                            if ui.small_button("Remove").clicked() {
                                remove_rig = Some(rig.id);
                            }
                        });
                        ui.label(format!("Shift length: {}", rig.shift_length_hours.label()));
                        let summary = shift_plan_summary(&rig.shift_plan, rig.shift_length_hours);
                        ui.label(format!("Shifts: {summary}"));
                        if rig.crews.is_empty() {
                            ui.label("Crews: none");
                        } else {
                            ui.collapsing("Crews", |ui| {
                                for crew in &rig.crews {
                                    ui.label(format!(
                                        "{} – {}",
                                        crew.name,
                                        shift_slot_label(crew.slot, rig.shift_length_hours)
                                    ));
                                }
                            });
                        }
                    });
                }
            }

            if let Some(rig_id) = remove_rig {
                let project_mut = &mut workspace.projects[index];
                project_mut.rigs.retain(|rig| rig.id != rig_id);
                for hole in &mut project_mut.drillholes {
                    if hole.rig_id == Some(rig_id) {
                        hole.rig_id = None;
                        hole.crew_ids.clear();
                    }
                }
                workspace.mark_changed();
            }
        });

    if !open {
        ui_state.editor_project = None;
        ui_state.drillhole_form.reset();
        ui_state.awaiting_pick = false;
        preview.data = None;
        return;
    }

    let EditorActions {
        remove_drillhole,
        update_drillhole,
        add_drillhole,
        create_rig,
        mut status,
        reset_drill_form,
        reset_rig_form,
    } = actions;

    let mut reset_drill_form = reset_drill_form;
    let reset_rig_form = reset_rig_form;

    if let Some(id) = remove_drillhole {
        let project = &mut workspace.projects[index];
        if project.remove_drillhole(id).is_some() {
            if status.is_none() {
                status = Some("Drillhole removed.".into());
            }
            if ui_state.drillhole_form.edit_id == Some(id) {
                reset_drill_form = true;
            }
            scene_layers.dirty = true;
            workspace.mark_changed();
        }
    }

    if let Some(update) = update_drillhole {
        let resolved_name = if let Some(name) = update.name.clone() {
            name
        } else {
            let project = &mut workspace.projects[index];
            project.generate_drillhole_name()
        };

        let project = &mut workspace.projects[index];
        if let Some(drillhole) = project.drillholes.iter_mut().find(|d| d.id == update.id) {
            drillhole.name = resolved_name;
            drillhole.collar = update.collar;
            drillhole.azimuth_deg = update.azimuth;
            drillhole.dip_deg = update.dip;
            drillhole.planned_depth = update.planned_depth;
            drillhole.status = update.status;
            drillhole.rig_id = update.rig_id;
            drillhole.crew_ids = update.crew_id.into_iter().collect();
            scene_layers.dirty = true;
            workspace.mark_changed();
        } else if status.is_none() {
            status = Some("Selected drillhole no longer exists.".into());
        }
    }

    if let Some(create) = add_drillhole {
        let new_id = workspace.next_drillhole_id();
        let trimmed_name = create.name.trim();
        let final_name = if trimmed_name.is_empty() {
            let project = &mut workspace.projects[index];
            project.generate_drillhole_name()
        } else {
            trimmed_name.to_owned()
        };

        let drillhole = Drillhole {
            id: new_id,
            name: final_name,
            collar: create.collar,
            azimuth_deg: create.azimuth,
            dip_deg: create.dip,
            survey_points: Vec::new(),
            planned_depth: create.planned_depth,
            status: create.status,
            rig_id: create.rig_id,
            crew_ids: create.crew_id.into_iter().collect(),
            intervals: std::collections::HashMap::new(),
        };

        let project = &mut workspace.projects[index];
        let project_id = project.id;
        project.add_drillhole(drillhole);
        workspace.loaded_projects.insert(project_id);
        if let Some(layer) = scene_layers.nodes.get_mut(&SceneNodeId::Drillholes) {
            layer.visible = true;
        }
        scene_layers.dirty = true;
        workspace.mark_changed();
    }

    if let Some(rig_action) = create_rig {
        let mut crews = Vec::with_capacity(rig_action.crews.len());
        for entry in &rig_action.crews {
            let crew_id = workspace.next_crew_id();
            crews.push(DrillingCrew {
                id: crew_id,
                name: entry.name.clone(),
                slot: entry.slot,
            });
        }

        if let Some(edit_id) = rig_action.edit_id {
            // Update existing rig
            let project = &mut workspace.projects[index];
            if let Some(rig) = project.rigs.iter_mut().find(|r| r.id == edit_id) {
                rig.rig_id = rig_action.rig_id;
                rig.company = rig_action.company;
                rig.shift_length_hours = rig_action.shift_length;
                rig.shift_plan = rig_action.plan;
                rig.crews = crews;
                rig.length = rig_action.length;
                rig.width = rig_action.width;
                rig.height = rig_action.height;
                rig.color = rig_action.color;
                rig.mud_pump_position = rig_action.mud_pump_position;
                rig.mud_pit_size = rig_action.mud_pit_size;
                rig.mud_pit_distance = rig_action.mud_pit_distance;
                rig.drill_site_size = rig_action.drill_site_size;
            }
            workspace.mark_changed();
        } else {
            // Create new rig
            let rig_entry_id = workspace.next_rig_id();
            let project = &mut workspace.projects[index];
            project.rigs.push(Rig {
                id: rig_entry_id,
                rig_id: rig_action.rig_id,
                company: rig_action.company,
                shift_length_hours: rig_action.shift_length,
                shift_plan: rig_action.plan,
                crews,
                active: true,
                length: rig_action.length,
                width: rig_action.width,
                height: rig_action.height,
                color: rig_action.color,
                mud_pump_position: rig_action.mud_pump_position,
                mud_pit_size: rig_action.mud_pit_size,
                mud_pit_distance: rig_action.mud_pit_distance,
                drill_site_size: rig_action.drill_site_size,
            });
            workspace.mark_changed();
        }
    }

    if reset_drill_form {
        ui_state.drillhole_form.reset();
        ui_state.awaiting_pick = false;
        preview.data = None;
    }
    if reset_rig_form {
        ui_state.rig_form.reset();
    }
    if let Some(status) = status {
        session.status = Some(status);
    }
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
) -> Option<CursorDisplay> {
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
    let adjusted_point = Vec3::new(easting, height, northing);

    Some(CursorDisplay {
        label: format!("E {:.2} m  N {:.2} m  Z {:.2} m", easting, northing, height),
        pointer_pos,
        world_point: adjusted_point,
    })
}

fn draw_cursor_label(
    ctx: &egui::Context,
    viewport_rect: egui::Rect,
    display: &CursorDisplay,
) -> bool {
    let pos = egui::pos2(viewport_rect.max.x - 220.0, viewport_rect.min.y + 16.0);
    let mut copied = false;
    egui::Area::new(egui::Id::new("cursor_overlay"))
        .current_pos(pos)
        .show(ctx, |ui| {
            let response = ui.add(
                egui::Label::new(
                    egui::RichText::new(&display.label)
                        .monospace()
                        .color(egui::Color32::from_rgb(230, 230, 230)),
                )
                .sense(egui::Sense::click()),
            );
            response.context_menu(|ui| {
                if ui.button("Copy coordinates").clicked() {
                    ctx.copy_text(display.label.clone());
                    copied = true;
                    ui.close_menu();
                }
            });
            if response.hovered() {
                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
            }
        });
    copied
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

    let max_x = (topography.grid_size[0] - 1) as f32;
    let max_z = (topography.grid_size[1] - 1) as f32;

    if rel_x.is_nan()
        || rel_z.is_nan()
        || rel_x < -1e-3
        || rel_z < -1e-3
        || rel_x > max_x + 1e-3
        || rel_z > max_z + 1e-3
    {
        return None;
    }

    let rel_x = rel_x.clamp(0.0, max_x);
    let rel_z = rel_z.clamp(0.0, max_z);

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

fn update_drillhole_scene(
    mut commands: Commands,
    session: Res<ProjectSession>,
    drilling: Res<DrillingWorkspace>,
    preview: Res<DrillholePreview>,
    ui_state: Res<DrillholeUiState>,
    scene_layers: Res<SceneLayers>,
    mut scene_state: ResMut<WorkspaceSceneState>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    roots: Query<Entity, With<WorkspaceSceneRoot>>,
) {
    let Some(_project) = session.current.as_ref() else {
        clear_drillhole_projects(&mut commands, &mut scene_state);
        scene_state.preview = None;
        return;
    };

    let Some(root_entity) = roots.iter().next() else {
        return;
    };

    let drill_root = ensure_drill_root(&mut commands, &mut scene_state, root_entity);

    let layer_visible = scene_layers.visible(SceneNodeId::Drillholes);
    commands.entity(drill_root).insert(if layer_visible {
        Visibility::Visible
    } else {
        Visibility::Hidden
    });

    let loaded_set = drilling.loaded_projects.clone();
    if scene_state.drilling_version != drilling.version
        || scene_state.loaded_drill_projects != loaded_set
    {
        clear_drillhole_projects(&mut commands, &mut scene_state);
        rebuild_drillhole_projects(
            &mut commands,
            &mut scene_state,
            drill_root,
            &drilling,
            &ui_state,
            &mut meshes,
            &mut materials,
            layer_visible,
        );
        scene_state.drilling_version = drilling.version;
        scene_state.loaded_drill_projects = loaded_set;
    }

    update_drillhole_preview_entities(
        &mut commands,
        &mut scene_state,
        drill_root,
        &drilling,
        &preview,
        &mut meshes,
        &mut materials,
        layer_visible,
    );

    // ensure any hidden markers due to preview are restored when preview vanishes
    if scene_state.preview.is_none() {
        restore_hidden_drillholes(&mut commands, &scene_state);
    }
}

fn ensure_drill_root(
    commands: &mut Commands,
    scene_state: &mut WorkspaceSceneState,
    root_entity: Entity,
) -> Entity {
    if let Some(entity) = scene_state.entities.get(&SceneNodeId::Drillholes) {
        *entity
    } else {
        let entity = commands
            .spawn((Name::new("Drillholes"), SpatialBundle::default()))
            .set_parent(root_entity)
            .id();
        scene_state.entities.insert(SceneNodeId::Drillholes, entity);
        entity
    }
}

fn clear_drillhole_projects(commands: &mut Commands, scene_state: &mut WorkspaceSceneState) {
    if let Some(preview_render) = scene_state.preview.take() {
        if let Some(entity) = commands.get_entity(preview_render.point) {
            entity.despawn_recursive();
        }
        if let Some(entity) = commands.get_entity(preview_render.trace) {
            entity.despawn_recursive();
        }
        if let Some(hidden_id) = preview_render.hidden_drillhole {
            set_drillhole_visibility(
                commands,
                scene_state,
                preview_render.project_id,
                hidden_id,
                true,
            );
        }
    }

    for render in scene_state.drilling_projects.values() {
        if let Some(entity) = commands.get_entity(render.root) {
            entity.despawn_recursive();
        }
    }
    scene_state.drilling_projects.clear();
    scene_state.drillhole_positions.clear();
}

fn rebuild_drillhole_projects(
    commands: &mut Commands,
    scene_state: &mut WorkspaceSceneState,
    drill_root: Entity,
    drilling: &DrillingWorkspace,
    ui_state: &DrillholeUiState,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    visible: bool,
) {
    scene_state.drillhole_positions.clear();

    for project in &drilling.projects {
        if !drilling.loaded_projects.contains(&project.id) {
            continue;
        }

        let style = drilling.project_style(project.id);
        let project_root = commands
            .spawn((
                Name::new(format!("Drilling Project {}", project.name)),
                SpatialBundle {
                    visibility: if visible {
                        Visibility::Visible
                    } else {
                        Visibility::Hidden
                    },
                    ..default()
                },
            ))
            .set_parent(drill_root)
            .id();

        // Check if there's a visible interval group for this project
        let visible_interval_group = ui_state.visible_interval_group
            .filter(|(pid, _)| *pid == project.id)
            .map(|(_, gid)| gid)
            .and_then(|gid| project.interval_groups.iter().find(|g| g.id == gid));

        let mut drillhole_map = HashMap::new();
        for drillhole in &project.drillholes {
            // Get rig info if assigned
            let rig = drillhole.rig_id.and_then(|rig_id| {
                project.rigs.iter().find(|r| r.id == rig_id)
            });
            
            let (mut render_instance, position) = spawn_drillhole_instance(
                commands,
                project_root,
                meshes,
                materials,
                drillhole,
                &style,
                rig,
            );
            
            // Add interval segments if interval group is visible
            if let Some(interval_group) = visible_interval_group {
                if let Some(intervals) = drillhole.intervals.get(&interval_group.id) {
                    let segments = spawn_interval_segments(
                        commands,
                        project_root,
                        meshes,
                        materials,
                        drillhole,
                        intervals,
                        interval_group,
                        &style,
                        rig,
                    );
                    render_instance.interval_segments = segments;
                }
            }
            
            drillhole_map.insert(drillhole.id, render_instance);
            scene_state
                .drillhole_positions
                .insert(drillhole.id, position);
        }

        scene_state.drilling_projects.insert(
            project.id,
            DrillProjectRender {
                root: project_root,
                drillholes: drillhole_map,
            },
        );
    }
}

fn spawn_drillhole_instance(
    commands: &mut Commands,
    parent: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    drillhole: &Drillhole,
    style: &DrillholeVisualStyle,
    rig: Option<&Rig>,
) -> (DrillholeRenderInstance, Vec3) {
    // Calculate drillhole start position
    // If rig is present, start trace from rig front (not center)
    let collar_pos = Vec3::new(
        drillhole.collar.easting,
        drillhole.collar.elevation,
        drillhole.collar.northing,
    );
    let start = if let Some(rig) = rig {
        if let (Some(rig_length), Some(_rig_width), Some(_rig_height)) = (rig.length, rig.width, rig.height) {
            // Start trace from rig front edge (in azimuth direction)
            let azimuth_rad = drillhole.azimuth_deg.to_radians();
            let horizontal_dir = Vec3::new(azimuth_rad.sin(), 0.0, azimuth_rad.cos());
            // Move start point to rig front (half rig length forward in azimuth direction)
            collar_pos + horizontal_dir * (rig_length * 0.5)
        } else {
            collar_pos
        }
    } else {
        collar_pos
    };
    
    let trace_radius = style.trace_radius.clamp(0.02, 2.0);
    let collar_radius = (trace_radius * 1.6).clamp(0.04, 3.0);

    let color_linear = style.color.to_linear();
    let style_srgba = style.color.to_srgba();
    let base_color = Color::srgba(
        style_srgba.red,
        style_srgba.green,
        style_srgba.blue,
        style.opacity,
    );
    let alpha_mode = if style.opacity < 0.999 {
        AlphaMode::Blend
    } else {
        AlphaMode::Opaque
    };
    let material_handle = materials.add(StandardMaterial {
        base_color,
        alpha_mode,
        emissive: color_linear * 0.0,
        perceptual_roughness: 0.6,
        metallic: 0.0,
        reflectance: 0.1,
        ..default()
    });

    let sphere_mesh = meshes.add(Mesh::from(Sphere::new(collar_radius)));
    let point = commands
        .spawn((
            Name::new(format!("{} Collar", drillhole.name)),
            PbrBundle {
                mesh: sphere_mesh,
                material: material_handle.clone(),
                transform: Transform::from_translation(start),
                visibility: if style.opacity < 0.999 {
                    Visibility::Visible
                } else {
                    Visibility::Visible
                },
                ..default()
            },
            HighlightPulse {
                base_color,
                speed: 2.4,
                phase: (drillhole.id as f32) * 0.37,
                material: material_handle.clone(),
            },
        ))
        .set_parent(parent)
        .id();

    // Render trace: use survey data if available, otherwise use planned azimuth/dip
    let trace = if !drillhole.survey_points.is_empty() {
        // Use survey data to create segmented trace
        let mut sorted_surveys = drillhole.survey_points.clone();
        sorted_surveys.sort_by(|a, b| a.depth.partial_cmp(&b.depth).unwrap());
        
        // Ensure we have a point at depth 0
        let mut survey_segments = Vec::new();
        if sorted_surveys.first().map(|s| s.depth).unwrap_or(0.0) > 0.001 {
            survey_segments.push(SurveyPoint {
                depth: 0.0,
                azimuth_deg: drillhole.azimuth_deg,
                dip_deg: drillhole.dip_deg,
            });
        }
        survey_segments.extend(sorted_surveys);
        
        // Ensure we have a point at planned depth
        let max_depth = survey_segments.iter().map(|s| s.depth).fold(0.0, f32::max);
        if max_depth < drillhole.planned_depth - 0.001 {
            survey_segments.push(SurveyPoint {
                depth: drillhole.planned_depth,
                azimuth_deg: survey_segments.last().map(|s| s.azimuth_deg).unwrap_or(drillhole.azimuth_deg),
                dip_deg: survey_segments.last().map(|s| s.dip_deg).unwrap_or(drillhole.dip_deg),
            });
        }
        
        // Create segments between survey points
        // Calculate 3D positions for each survey point
        let mut survey_positions = Vec::new();
        let mut current_pos = start;
        survey_positions.push(current_pos);
        
        for i in 0..survey_segments.len() - 1 {
            let from = &survey_segments[i];
            let to = &survey_segments[i + 1];
            
            // Calculate direction for this segment using the "from" point's survey data
            let segment_dir = drillhole_direction(from.azimuth_deg, from.dip_deg);
            let segment_length = to.depth - from.depth;
            
            if segment_length > 0.001 {
                current_pos = current_pos + segment_dir * segment_length;
                survey_positions.push(current_pos);
            }
        }
        
        // Create visual segments
        let mut trace_entities = Vec::new();
        for i in 0..survey_positions.len() - 1 {
            let from_pos = survey_positions[i];
            let to_pos = survey_positions[i + 1];
            let segment_vec = to_pos - from_pos;
            let segment_length = segment_vec.length();
            
            if segment_length > 0.001 {
                let segment_dir = segment_vec / segment_length;
                let segment_mid = from_pos + segment_vec * 0.5;
                
                let rotation = if segment_dir.length_squared() > f32::EPSILON {
                    Quat::from_rotation_arc(Vec3::Y, segment_dir)
                } else {
                    Quat::IDENTITY
                };
                
                let segment_mesh = if style.use_cylinder {
                    meshes.add(Mesh::from(Cylinder::new(trace_radius, segment_length)))
                } else {
                    meshes.add(Mesh::from(Cuboid::new(
                        trace_radius * 2.0,
                        segment_length,
                        trace_radius * 2.0,
                    )))
                };
                
                let segment_entity = commands
                    .spawn((
                        Name::new(format!("{} Trace Segment {}", drillhole.name, i)),
                        PbrBundle {
                            mesh: segment_mesh,
                            material: material_handle.clone(),
                            transform: Transform {
                                translation: segment_mid,
                                rotation,
                                scale: Vec3::ONE,
                            },
                            visibility: if style.opacity < 0.999 {
                                Visibility::Visible
                            } else {
                                Visibility::Visible
                            },
                            ..default()
                        },
                        HighlightPulse {
                            base_color,
                            speed: 2.4,
                            phase: (drillhole.id as f32) * 0.37 + 1.3 + (i as f32) * 0.1,
                            material: material_handle.clone(),
                        },
                    ))
                    .set_parent(parent)
                    .id();
                
                trace_entities.push(segment_entity);
            }
        }
        
        // Use first segment entity as the main trace entity for compatibility
        trace_entities.first().copied().unwrap_or(parent)
    } else {
        // No survey data - use planned azimuth/dip for straight line
        let direction_raw = drillhole_direction(drillhole.azimuth_deg, drillhole.dip_deg);
        let direction = if direction_raw.length_squared() > f32::EPSILON {
            direction_raw.normalize()
        } else {
            Vec3::NEG_Y
        };
        let length = drillhole.planned_depth.max(0.5);
        let mid = start + direction * (length * 0.5);
        
        let rotation = if direction.length_squared() > f32::EPSILON {
            Quat::from_rotation_arc(Vec3::Y, direction)
        } else {
            Quat::IDENTITY
        };
        let trace_mesh = if style.use_cylinder {
            meshes.add(Mesh::from(Cylinder::new(trace_radius, length)))
        } else {
            meshes.add(Mesh::from(Cuboid::new(
                trace_radius * 2.0,
                length,
                trace_radius * 2.0,
            )))
        };
        commands
            .spawn((
                Name::new(format!("{} Trace", drillhole.name)),
                PbrBundle {
                    mesh: trace_mesh,
                    material: material_handle.clone(),
                    transform: Transform {
                        translation: mid,
                        rotation,
                        scale: Vec3::ONE,
                    },
                    visibility: if style.opacity < 0.999 {
                        Visibility::Visible
                    } else {
                        Visibility::Visible
                    },
                    ..default()
                },
                HighlightPulse {
                    base_color,
                    speed: 2.4,
                    phase: (drillhole.id as f32) * 0.37 + 1.3,
                    material: material_handle.clone(),
                },
            ))
            .set_parent(parent)
            .id()
    };

    // Render rig if dimensions are provided
    let (rig_prism, rig_mast) = if let Some(rig) = rig {
        if let (Some(length), Some(width), Some(height)) = (rig.length, rig.width, rig.height) {
            let rig_color = if let Some(color) = rig.color {
                Color::srgba(color[0], color[1], color[2], color[3])
            } else {
                Color::srgb(0.3, 0.3, 0.35) // Default gray
            };
            
            let rig_material = materials.add(StandardMaterial {
                base_color: rig_color,
                alpha_mode: AlphaMode::Opaque,
                perceptual_roughness: 0.7,
                metallic: 0.1,
                reflectance: 0.05,
                ..default()
            });
            
            // Rig body (cuboid) - positioned at collar, oriented along azimuth
            // Azimuth: 0° = North, 90° = East, clockwise
            // In 3D: X = East, Z = North, so azimuth 0° points to +Z
            let azimuth_rad = drillhole.azimuth_deg.to_radians();
            // Rig length is along azimuth direction, width is perpendicular
            // Rotation: Y-axis rotation by -azimuth (negative because Bevy uses right-handed)
            let rig_rotation = Quat::from_rotation_y(-azimuth_rad);
            // Rig center is at collar position (not at trace start)
            let collar_pos = Vec3::new(
                drillhole.collar.easting,
                drillhole.collar.elevation,
                drillhole.collar.northing,
            );
            let rig_center = collar_pos + Vec3::Y * (height * 0.5);
            
            // Rig body: length is along azimuth (Z-axis in local space), width is perpendicular (X-axis)
            // Cuboid dimensions: (width, height, length) = (X, Y, Z)
            let rig_prism_entity = commands
                .spawn((
                    Name::new(format!("{} Rig Body", drillhole.name)),
                    PbrBundle {
                        mesh: meshes.add(Mesh::from(Cuboid::new(width, height, length))),
                        material: rig_material.clone(),
                        transform: Transform {
                            translation: rig_center,
                            rotation: rig_rotation,
                            scale: Vec3::ONE,
                        },
                        ..default()
                    },
                ))
                .set_parent(parent)
                .id();
            
            // Rig mast removed - only rig body (prism) is shown
            (Some(rig_prism_entity), None)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    // Create boundary line components for animated visualization
    let (site_boundary, mud_pit_boundary) = if let Some(rig) = rig {
        let site_boundary_comp = if let Some(site_size) = rig.drill_site_size {
            let collar_pos = Vec3::new(
                drillhole.collar.easting,
                drillhole.collar.elevation,
                drillhole.collar.northing,
            );
            Some(SiteBoundaryLines {
                center: collar_pos,
                size: site_size,
                azimuth_deg: drillhole.azimuth_deg,
            })
        } else {
            None
        };
        
        let mud_pit_boundary_comp = if let (Some((pit_length, pit_width)), Some(pit_distance)) = (rig.mud_pit_size, rig.mud_pit_distance) {
            let collar_pos = Vec3::new(
                drillhole.collar.easting,
                drillhole.collar.elevation,
                drillhole.collar.northing,
            );
            Some(MudPitBoundaryLines {
                center: collar_pos,
                length: pit_length,
                width: pit_width,
                distance: pit_distance,
                azimuth_deg: drillhole.azimuth_deg,
                pump_position: rig.mud_pump_position,
            })
        } else {
            None
        };
        
        // Spawn entities for boundary lines
        let site_entity = site_boundary_comp.map(|comp| {
            commands.spawn((Name::new(format!("{} Site Boundary", drillhole.name)), comp))
                .set_parent(parent)
                .id()
        });
        
        let mud_entity = mud_pit_boundary_comp.map(|comp| {
            commands.spawn((Name::new(format!("{} Mud Pit Boundary", drillhole.name)), comp))
                .set_parent(parent)
                .id()
        });
        
        (site_entity, mud_entity)
    } else {
        (None, None)
    };

    (
        DrillholeRenderInstance {
            point,
            trace,
            rig_prism,
            rig_mast,
            site_boundary,
            mud_pit_boundary,
            interval_segments: Vec::new(),
        },
        start,
    )
}

// Spawn interval visualization segments
fn spawn_interval_segments(
    commands: &mut Commands,
    parent: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    drillhole: &Drillhole,
    intervals: &[IntervalRecord],
    interval_group: &IntervalGroup,
    style: &DrillholeVisualStyle,
    rig: Option<&Rig>,
) -> Vec<Entity> {
    let mut segment_entities = Vec::new();
    
    if intervals.is_empty() || interval_group.visualization.color_column.is_none() {
        return segment_entities;
    }
    
    // Get color column index
    let color_col_idx = interval_group.visualization.color_column.as_ref()
        .and_then(|col| interval_group.custom_columns.iter().position(|c| c == col));
    
    if color_col_idx.is_none() {
        return segment_entities;
    }
    let color_col_idx = color_col_idx.unwrap();
    
    // Calculate drillhole start position (same as in spawn_drillhole_instance)
    let collar_pos = Vec3::new(
        drillhole.collar.easting,
        drillhole.collar.elevation,
        drillhole.collar.northing,
    );
    let start = if let Some(rig) = rig {
        if let (Some(rig_length), Some(_rig_width), Some(_rig_height)) = (rig.length, rig.width, rig.height) {
            let azimuth_rad = drillhole.azimuth_deg.to_radians();
            let horizontal_dir = Vec3::new(azimuth_rad.sin(), 0.0, azimuth_rad.cos());
            collar_pos + horizontal_dir * (rig_length * 0.5)
        } else {
            collar_pos
        }
    } else {
        collar_pos
    };
    
    // Calculate 3D positions along drillhole trace
    // Use survey data if available, otherwise use planned azimuth/dip
    let mut depth_positions = Vec::new();
    if !drillhole.survey_points.is_empty() {
        // Use survey data
        let mut sorted_surveys = drillhole.survey_points.clone();
        sorted_surveys.sort_by(|a, b| a.depth.partial_cmp(&b.depth).unwrap());
        
        let mut survey_segments = Vec::new();
        if sorted_surveys.first().map(|s| s.depth).unwrap_or(0.0) > 0.001 {
            survey_segments.push(SurveyPoint {
                depth: 0.0,
                azimuth_deg: drillhole.azimuth_deg,
                dip_deg: drillhole.dip_deg,
            });
        }
        survey_segments.extend(sorted_surveys);
        
        let max_depth = survey_segments.iter().map(|s| s.depth).fold(0.0, f32::max);
        if max_depth < drillhole.planned_depth - 0.001 {
            survey_segments.push(SurveyPoint {
                depth: drillhole.planned_depth,
                azimuth_deg: survey_segments.last().map(|s| s.azimuth_deg).unwrap_or(drillhole.azimuth_deg),
                dip_deg: survey_segments.last().map(|s| s.dip_deg).unwrap_or(drillhole.dip_deg),
            });
        }
        
        let mut current_pos = start;
        depth_positions.push((0.0, current_pos));
        
        for i in 0..survey_segments.len() - 1 {
            let from = &survey_segments[i];
            let to = &survey_segments[i + 1];
            let segment_dir = drillhole_direction(from.azimuth_deg, from.dip_deg);
            let segment_length = to.depth - from.depth;
            current_pos = current_pos + segment_dir * segment_length;
            depth_positions.push((to.depth, current_pos));
        }
    } else {
        // Use planned azimuth/dip
        let direction = drillhole_direction(drillhole.azimuth_deg, drillhole.dip_deg);
        depth_positions.push((0.0, start));
        depth_positions.push((drillhole.planned_depth, start + direction * drillhole.planned_depth));
    }
    
    // Determine min/max for numeric columns
    let (min_val, max_val) = if let Some(ref col_name) = interval_group.visualization.color_column {
        // Check if numeric
        let mut numeric_values = Vec::new();
        for interval in intervals {
            if let Some(val_str) = interval.custom_values.get(color_col_idx) {
                if let Ok(val) = val_str.parse::<f32>() {
                    numeric_values.push(val);
                }
            }
        }
        
        if !numeric_values.is_empty() {
            let min = interval_group.visualization.min_value
                .unwrap_or_else(|| numeric_values.iter().fold(f32::INFINITY, |a, &b| a.min(b)));
            let max = interval_group.visualization.max_value
                .unwrap_or_else(|| numeric_values.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)));
            (Some(min), Some(max))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };
    
    // Sort intervals by depth
    let mut sorted_intervals = intervals.to_vec();
    sorted_intervals.sort_by(|a, b| a.from.partial_cmp(&b.from).unwrap());
    
    let trace_radius = style.trace_radius.clamp(0.02, 2.0);
    let segment_radius = trace_radius * interval_group.visualization.thickness;
    
    // Create segments for each interval
    for interval in sorted_intervals {
        // Find positions for from and to depths
        let from_pos = find_position_at_depth(&depth_positions, interval.from);
        let to_pos = find_position_at_depth(&depth_positions, interval.to);
        
        let segment_vec = to_pos - from_pos;
        let segment_length = segment_vec.length();
        
        if segment_length < 0.001 {
            continue;
        }
        
        let segment_dir = segment_vec / segment_length;
        let segment_mid = from_pos + segment_vec * 0.5;
        
        // Determine color
        let color = if let Some(val_str) = interval.custom_values.get(color_col_idx) {
            if let (Some(min), Some(max)) = (min_val, max_val) {
                // Numeric - use turbo gradient
                if let Ok(val) = val_str.parse::<f32>() {
                    let t = if max > min {
                        ((val - min) / (max - min)).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let [r, g, b] = turbo_color(t);
                    Color::srgba(r, g, b, interval_group.visualization.opacity)
                } else {
                    Color::srgba(0.5, 0.5, 0.5, interval_group.visualization.opacity)
                }
            } else {
                // Category - use category color
                interval_group.visualization.category_colors
                    .get(val_str)
                    .map(|&[r, g, b, a]| Color::srgba(r, g, b, a * interval_group.visualization.opacity))
                    .unwrap_or_else(|| Color::srgba(0.5, 0.5, 0.5, interval_group.visualization.opacity))
            }
        } else {
            Color::srgba(0.5, 0.5, 0.5, interval_group.visualization.opacity)
        };
        
        // Store base_color for glow animation
        let base_color = color;
        
        let rotation = if segment_dir.length_squared() > f32::EPSILON {
            Quat::from_rotation_arc(Vec3::Y, segment_dir)
        } else {
            Quat::IDENTITY
        };
        
        let segment_mesh = if style.use_cylinder {
            meshes.add(Mesh::from(Cylinder::new(segment_radius, segment_length)))
        } else {
            meshes.add(Mesh::from(Cuboid::new(
                segment_radius * 2.0,
                segment_length,
                segment_radius * 2.0,
            )))
        };
        
        let material_handle = materials.add(StandardMaterial {
            base_color,
            alpha_mode: if interval_group.visualization.opacity < 0.999 {
                AlphaMode::Blend
            } else {
                AlphaMode::Opaque
            },
            ..default()
        });
        
        let segment_entity = commands
            .spawn((
                Name::new(format!("{} Interval Segment {}-{}", drillhole.name, interval.from, interval.to)),
                PbrBundle {
                    mesh: segment_mesh,
                    material: material_handle.clone(),
                    transform: Transform {
                        translation: segment_mid,
                        rotation,
                        scale: Vec3::ONE,
                    },
                    visibility: Visibility::Visible,
                    ..default()
                },
                HighlightPulse {
                    base_color,
                    speed: 2.4,
                    phase: (drillhole.id as f32) * 0.37 + 1.3 + (interval.from + interval.to) * 0.1,
                    material: material_handle,
                },
            ))
            .set_parent(parent)
            .id();
        
        segment_entities.push(segment_entity);
    }
    
    segment_entities
}

// Helper function to find 3D position at a given depth along drillhole trace
fn find_position_at_depth(depth_positions: &[(f32, Vec3)], depth: f32) -> Vec3 {
    if depth_positions.is_empty() {
        return Vec3::ZERO;
    }
    
    // Find the two depth positions that bracket the target depth
    for i in 0..depth_positions.len() - 1 {
        let (from_depth, from_pos) = depth_positions[i];
        let (to_depth, to_pos) = depth_positions[i + 1];
        
        if depth >= from_depth && depth <= to_depth {
            // Interpolate between from_pos and to_pos
            let t = if to_depth > from_depth {
                (depth - from_depth) / (to_depth - from_depth)
            } else {
                0.0
            };
            return from_pos.lerp(to_pos, t);
        }
    }
    
    // If depth is beyond the last position, extrapolate
    if let Some(&(last_depth, last_pos)) = depth_positions.last() {
        if depth > last_depth && depth_positions.len() >= 2 {
            let (prev_depth, prev_pos) = depth_positions[depth_positions.len() - 2];
            let dir = (last_pos - prev_pos).normalize();
            let extra_depth = depth - last_depth;
            return last_pos + dir * extra_depth;
        }
        return last_pos;
    }
    
    depth_positions[0].1
}

fn update_drillhole_preview_entities(
    commands: &mut Commands,
    scene_state: &mut WorkspaceSceneState,
    drill_root: Entity,
    drilling: &DrillingWorkspace,
    preview: &DrillholePreview,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    visible: bool,
) {
    let Some(preview_data) = preview.data.as_ref() else {
        if let Some(preview_render) = scene_state.preview.take() {
            commands.entity(preview_render.point).despawn_recursive();
            commands.entity(preview_render.trace).despawn_recursive();
            if let Some(hidden_id) = preview_render.hidden_drillhole {
                set_drillhole_visibility(
                    commands,
                    scene_state,
                    preview_render.project_id,
                    hidden_id,
                    true,
                );
            }
        }
        return;
    };

    if !drilling.loaded_projects.contains(&preview_data.project_id) {
        if let Some(preview_render) = scene_state.preview.take() {
            if let Some(entity) = commands.get_entity(preview_render.point) {
                entity.despawn_recursive();
            }
            if let Some(entity) = commands.get_entity(preview_render.trace) {
                entity.despawn_recursive();
            }
            if let Some(hidden_id) = preview_render.hidden_drillhole {
                set_drillhole_visibility(
                    commands,
                    scene_state,
                    preview_render.project_id,
                    hidden_id,
                    true,
                );
            }
        }
        return;
    }

    if let Some(existing_preview) = scene_state.preview.as_ref() {
        if let Some(hidden_id) = existing_preview.hidden_drillhole {
            if existing_preview.project_id != preview_data.project_id
                || Some(hidden_id) != preview_data.editing_id
            {
                set_drillhole_visibility(
                    commands,
                    scene_state,
                    existing_preview.project_id,
                    hidden_id,
                    true,
                );
            }
        }
    }

    if let Some(edit_id) = preview_data.editing_id {
        set_drillhole_visibility(
            commands,
            scene_state,
            preview_data.project_id,
            edit_id,
            false,
        );
    }

    let style = drilling.project_style(preview_data.project_id);
    let draft = &preview_data.drillhole;
    let start = Vec3::new(
        draft.collar.easting,
        draft.collar.elevation,
        draft.collar.northing,
    );
    let direction_raw = drillhole_direction(draft.azimuth, draft.dip);
    let direction = if direction_raw.length_squared() > f32::EPSILON {
        direction_raw.normalize()
    } else {
        Vec3::NEG_Y
    };
    let length = draft.planned_depth.max(0.5);
    let mid = start + direction * (length * 0.5);

    let parent_entity = scene_state
        .drilling_projects
        .get(&preview_data.project_id)
        .map(|p| p.root)
        .unwrap_or(drill_root);

    let trace_radius = style.trace_radius.clamp(0.02, 2.0);
    let collar_radius = (trace_radius * 1.6).clamp(0.04, 3.0);

    let style_srgba = style.color.to_srgba();
    let preview_color = Color::srgba(
        style_srgba.red,
        style_srgba.green,
        style_srgba.blue,
        style.opacity,
    );
    let preview_emissive = preview_color.to_linear() * 0.4;
    let alpha_mode = if style.opacity < 0.999 {
        AlphaMode::Blend
    } else {
        AlphaMode::Opaque
    };
    let material_handle = materials.add(StandardMaterial {
        base_color: preview_color,
        emissive: preview_emissive,
        perceptual_roughness: 0.4,
        metallic: 0.0,
        reflectance: 0.08,
        alpha_mode,
        ..default()
    });

    let collar_mesh_handle = meshes.add(Mesh::from(Sphere::new(collar_radius)));
    let trace_mesh_handle = if style.use_cylinder {
        meshes.add(Mesh::from(Cylinder::new(trace_radius, length)))
    } else {
        meshes.add(Mesh::from(Cuboid::new(
            trace_radius * 2.0,
            length,
            trace_radius * 2.0,
        )))
    };

    let create_entities = scene_state.preview.is_none();
    if create_entities {
        let point = commands
            .spawn((
                Name::new("Drillhole preview point"),
                PbrBundle {
                    mesh: collar_mesh_handle.clone(),
                    material: material_handle.clone(),
                    transform: Transform::from_translation(start),
                    visibility: if visible {
                        Visibility::Visible
                    } else {
                        Visibility::Hidden
                    },
                    ..default()
                },
                DrillholePreviewMarker,
                HighlightPulse {
                    base_color: preview_color,
                    speed: 3.0,
                    phase: 0.0,
                    material: material_handle.clone(),
                },
            ))
            .set_parent(parent_entity)
            .id();

        let rotation = if direction.length_squared() > f32::EPSILON {
            Quat::from_rotation_arc(Vec3::Y, direction)
        } else {
            Quat::IDENTITY
        };
        let trace = commands
            .spawn((
                Name::new("Drillhole preview trace"),
                PbrBundle {
                    mesh: trace_mesh_handle.clone(),
                    material: material_handle.clone(),
                    transform: Transform {
                        translation: mid,
                        rotation,
                        scale: Vec3::ONE,
                    },
                    visibility: if visible {
                        Visibility::Visible
                    } else {
                        Visibility::Hidden
                    },
                    ..default()
                },
                DrillholePreviewMarker,
                HighlightPulse {
                    base_color: preview_color,
                    speed: 3.0,
                    phase: 1.1,
                    material: material_handle.clone(),
                },
            ))
            .set_parent(parent_entity)
            .id();

        scene_state.preview = Some(DrillholePreviewRender {
            point,
            trace,
            hidden_drillhole: preview_data.editing_id,
            project_id: preview_data.project_id,
        });
    } else if let Some(preview_render) = scene_state.preview.as_mut() {
        let rotation = if direction.length_squared() > f32::EPSILON {
            Quat::from_rotation_arc(Vec3::Y, direction)
        } else {
            Quat::IDENTITY
        };
        if let Some(mut entity) = commands.get_entity(preview_render.point) {
            entity.insert(collar_mesh_handle.clone());
            entity.insert(Transform::from_translation(start));
            entity.insert(material_handle.clone());
            entity.insert(HighlightPulse {
                base_color: preview_color,
                speed: 3.0,
                phase: 0.0,
                material: material_handle.clone(),
            });
            entity.insert(if visible {
                Visibility::Visible
            } else {
                Visibility::Hidden
            });
        }
        if let Some(mut entity) = commands.get_entity(preview_render.trace) {
            entity.insert(trace_mesh_handle.clone());
            entity.insert(Transform {
                translation: mid,
                rotation,
                scale: Vec3::ONE,
            });
            entity.insert(material_handle.clone());
            entity.insert(HighlightPulse {
                base_color: preview_color,
                speed: 3.0,
                phase: 1.1,
                material: material_handle.clone(),
            });
            entity.insert(if visible {
                Visibility::Visible
            } else {
                Visibility::Hidden
            });
        }
        preview_render.hidden_drillhole = preview_data.editing_id;
        preview_render.project_id = preview_data.project_id;
    }
}

fn restore_hidden_drillholes(commands: &mut Commands, scene_state: &WorkspaceSceneState) {
    for project in scene_state.drilling_projects.values() {
        for instance in project.drillholes.values() {
            if let Some(mut entity) = commands.get_entity(instance.point) {
                entity.insert(Visibility::Visible);
            }
            if let Some(mut entity) = commands.get_entity(instance.trace) {
                entity.insert(Visibility::Visible);
            }
        }
    }
}

fn draw_rig_boundaries(
    time: Res<Time>,
    mut gizmos: Gizmos,
    site_query: Query<&SiteBoundaryLines>,
    mud_pit_query: Query<&MudPitBoundaryLines>,
) {
    // Animated site boundaries
    for site in site_query.iter() {
        let azimuth_rad = site.azimuth_deg.to_radians();
        let cos_az = azimuth_rad.cos();
        let sin_az = azimuth_rad.sin();
        let half_size = site.size * 0.5;
        
        // Calculate square corners (in world space: X=East, Z=North)
        let a = site.center + Vec3::new(
            half_size * sin_az - half_size * cos_az,
            0.1, // Slightly above ground
            half_size * cos_az + half_size * sin_az,
        );
        let b = site.center + Vec3::new(
            half_size * sin_az + half_size * cos_az,
            0.1,
            half_size * cos_az - half_size * sin_az,
        );
        let c = site.center + Vec3::new(
            -half_size * sin_az + half_size * cos_az,
            0.1,
            -half_size * cos_az - half_size * sin_az,
        );
        let d = site.center + Vec3::new(
            -half_size * sin_az - half_size * cos_az,
            0.1,
            -half_size * cos_az + half_size * sin_az,
        );
        
        // Animated color (pulsing)
        let pulse = (time.elapsed_seconds() * 2.0).sin() * 0.5 + 0.5;
        let alpha = 0.3 + pulse * 0.4;
        let color = Color::srgba(0.2, 0.8, 1.0, alpha);
        
        // Draw square boundary
        gizmos.line(a, b, color);
        gizmos.line(b, c, color);
        gizmos.line(c, d, color);
        gizmos.line(d, a, color);
    }
    
    // Animated mud pit boundaries
    for mud_pit in mud_pit_query.iter() {
        let azimuth_rad = mud_pit.azimuth_deg.to_radians();
        let cos_az = azimuth_rad.cos();
        let sin_az = azimuth_rad.sin();
        
        // Calculate mud pit position based on pump position
        let (offset_e, offset_n) = match mud_pit.pump_position {
            Some(MudPumpPosition::Left) => {
                (-mud_pit.distance * cos_az, mud_pit.distance * sin_az)
            }
            Some(MudPumpPosition::Right) => {
                (mud_pit.distance * cos_az, -mud_pit.distance * sin_az)
            }
            Some(MudPumpPosition::Rear) => {
                (-mud_pit.distance * sin_az, -mud_pit.distance * cos_az)
            }
            None => {
                (mud_pit.distance * cos_az, -mud_pit.distance * sin_az)
            }
        };
        
        let pit_center = mud_pit.center + Vec3::new(offset_e, 0.1, offset_n);
        
        // Calculate rectangle corners
        let pit_a = pit_center + Vec3::new(
            (mud_pit.length * 0.5) * sin_az - (mud_pit.width * 0.5) * cos_az,
            0.1,
            (mud_pit.length * 0.5) * cos_az + (mud_pit.width * 0.5) * sin_az,
        );
        let pit_b = pit_center + Vec3::new(
            (mud_pit.length * 0.5) * sin_az + (mud_pit.width * 0.5) * cos_az,
            0.1,
            (mud_pit.length * 0.5) * cos_az - (mud_pit.width * 0.5) * sin_az,
        );
        let pit_c = pit_center + Vec3::new(
            -(mud_pit.length * 0.5) * sin_az + (mud_pit.width * 0.5) * cos_az,
            0.1,
            -(mud_pit.length * 0.5) * cos_az - (mud_pit.width * 0.5) * sin_az,
        );
        let pit_d = pit_center + Vec3::new(
            -(mud_pit.length * 0.5) * sin_az - (mud_pit.width * 0.5) * cos_az,
            0.1,
            -(mud_pit.length * 0.5) * cos_az + (mud_pit.width * 0.5) * sin_az,
        );
        
        // Animated color (pulsing, different from site)
        let pulse = (time.elapsed_seconds() * 1.5 + 1.0).sin() * 0.5 + 0.5;
        let alpha = 0.3 + pulse * 0.4;
        let color = Color::srgba(1.0, 0.6, 0.2, alpha);
        
        // Draw rectangle boundary
        gizmos.line(pit_a, pit_b, color);
        gizmos.line(pit_b, pit_c, color);
        gizmos.line(pit_c, pit_d, color);
        gizmos.line(pit_d, pit_a, color);
    }
}

fn drillhole_direction(azimuth_deg: f32, dip_deg: f32) -> Vec3 {
    let azimuth = azimuth_deg.to_radians();
    let dip = dip_deg.to_radians();
    let horizontal = Vec3::new(azimuth.sin(), 0.0, azimuth.cos());
    let cos_dip = dip.cos();
    let sin_dip = dip.sin();
    Vec3::new(horizontal.x * cos_dip, sin_dip, horizontal.z * cos_dip)
}

fn set_drillhole_visibility(
    commands: &mut Commands,
    scene_state: &WorkspaceSceneState,
    project_id: u64,
    drillhole_id: u64,
    visible: bool,
) {
    if let Some(project_render) = scene_state.drilling_projects.get(&project_id) {
        if let Some(instance) = project_render.drillholes.get(&drillhole_id) {
            let vis = if visible {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            commands.entity(instance.point).insert(vis);
            commands.entity(instance.trace).insert(vis);
        }
    }
}

fn animate_highlight_pulse(
    time: Res<Time>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    query: Query<&HighlightPulse>,
) {
    let t = time.elapsed_seconds();
    for pulse in query.iter() {
        if let Some(material) = materials.get_mut(&pulse.material) {
            let base = pulse.base_color.to_linear();
            let intensity = 0.5 + 0.5 * (t * pulse.speed + pulse.phase).sin();
            material.emissive = base * (0.15 + 0.85 * intensity);
        }
    }
}
