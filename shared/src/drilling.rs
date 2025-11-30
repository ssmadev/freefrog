use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrillingProject {
    pub id: u64,
    pub name: String,
    pub code_prefix: String,
    pub next_sequence: u32,
    pub drillholes: Vec<Drillhole>,
    pub rigs: Vec<Rig>,
    /// Interval groups (e.g., Lithology, Assay, etc.)
    #[serde(default)]
    pub interval_groups: Vec<IntervalGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntervalGroup {
    pub id: u64,
    pub name: String,
    /// Custom column names (besides Hole_ID, From, To which are fixed)
    pub custom_columns: Vec<String>,
    /// Visualization settings
    #[serde(default)]
    pub visualization: IntervalVisualization,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IntervalVisualization {
    /// Column name to use for coloring (None = no visualization)
    pub color_column: Option<String>,
    /// For numeric columns: optional min value (None = auto-detect)
    pub min_value: Option<f32>,
    /// For numeric columns: optional max value (None = auto-detect)
    pub max_value: Option<f32>,
    /// Segment opacity (0.0 - 1.0)
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Segment thickness multiplier (1.0 = same as trace)
    #[serde(default = "default_thickness")]
    pub thickness: f32,
    /// Color mapping for string/category columns (category_name -> [r, g, b, a])
    #[serde(default)]
    pub category_colors: std::collections::HashMap<String, [f32; 4]>,
}

fn default_opacity() -> f32 {
    0.8
}

fn default_thickness() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntervalRecord {
    pub hole_id: String,
    pub from: f32,
    pub to: f32,
    /// Custom column values (in same order as IntervalGroup.custom_columns)
    pub custom_values: Vec<String>,
}

impl DrillingProject {
    pub fn new(id: u64, name: String, code_prefix: String) -> Self {
        Self {
            id,
            name,
            code_prefix,
            next_sequence: 1,
            drillholes: Vec::new(),
            rigs: Vec::new(),
            interval_groups: Vec::new(),
        }
    }

    pub fn generate_drillhole_name(&mut self) -> String {
        let name = format!("{}-{:03}", self.code_prefix, self.next_sequence);
        self.next_sequence += 1;
        name
    }

    pub fn add_drillhole(&mut self, mut drillhole: Drillhole) -> &Drillhole {
        if drillhole.name.trim().is_empty() {
            drillhole.name = self.generate_drillhole_name();
        }
        self.drillholes.push(drillhole);
        self.drillholes.last().unwrap()
    }

    pub fn remove_drillhole(&mut self, id: u64) -> Option<Drillhole> {
        if let Some(index) = self.drillholes.iter().position(|d| d.id == id) {
            Some(self.drillholes.remove(index))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Drillhole {
    pub id: u64,
    pub name: String,
    pub collar: CollarLocation,
    pub azimuth_deg: f32,
    pub dip_deg: f32,
    pub planned_depth: f32,
    pub status: DrillholeStatus,
    pub rig_id: Option<u64>,
    pub crew_ids: Vec<u64>,
    /// Survey measurements taken at different depths
    /// If empty, uses planned azimuth/dip for straight line
    #[serde(default)]
    pub survey_points: Vec<SurveyPoint>,
    /// Interval data organized by interval group ID
    /// Key: interval_group_id, Value: list of interval records
    #[serde(default)]
    pub intervals: std::collections::HashMap<u64, Vec<IntervalRecord>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurveyPoint {
    pub depth: f32,
    pub azimuth_deg: f32,
    pub dip_deg: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollarLocation {
    pub easting: f32,
    pub northing: f32,
    pub elevation: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DrillholeStatus {
    Planned,
    InProgress,
    Completed,
    Malfunction,
}

impl DrillholeStatus {
    pub const ALL: &'static [DrillholeStatus] = &[
        DrillholeStatus::Planned,
        DrillholeStatus::InProgress,
        DrillholeStatus::Completed,
        DrillholeStatus::Malfunction,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            DrillholeStatus::Planned => "Planned",
            DrillholeStatus::InProgress => "In Progress",
            DrillholeStatus::Completed => "Completed",
            DrillholeStatus::Malfunction => "Malfunction",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rig {
    pub id: u64,
    pub rig_id: String,
    pub company: String,
    pub shift_length_hours: ShiftLength,
    pub shift_plan: ShiftPlan,
    pub crews: Vec<DrillingCrew>,
    #[serde(default = "default_true")]
    pub active: bool,
    // Optional rig dimensions for visualization (in meters)
    #[serde(default)]
    pub length: Option<f32>,
    #[serde(default)]
    pub width: Option<f32>,
    #[serde(default)]
    pub height: Option<f32>,
    // Optional rig color (RGBA)
    #[serde(default)]
    pub color: Option<[f32; 4]>, // [r, g, b, a] in 0.0-1.0 range
    // Mud pump position: Left, Right, or Rear
    #[serde(default)]
    pub mud_pump_position: Option<MudPumpPosition>,
    // Mud pit dimensions (length, width in meters)
    #[serde(default)]
    pub mud_pit_size: Option<(f32, f32)>,
    // Distance from rig center to mud pit center (meters)
    #[serde(default)]
    pub mud_pit_distance: Option<f32>,
    // Drill site size (square side length in meters)
    #[serde(default)]
    pub drill_site_size: Option<f32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum MudPumpPosition {
    Left,
    Right,
    Rear,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrillingCrew {
    pub id: u64,
    pub name: String,
    pub slot: ShiftSlot,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ShiftSlot {
    Day,
    Swing,
    Night,
}

impl ShiftSlot {
    pub const ALL: &'static [ShiftSlot] = &[ShiftSlot::Day, ShiftSlot::Swing, ShiftSlot::Night];

    pub fn label(&self) -> &'static str {
        match self {
            ShiftSlot::Day => "08:00 – 16:00",
            ShiftSlot::Swing => "16:00 – 00:00",
            ShiftSlot::Night => "00:00 – 08:00",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ShiftLength {
    Hours8,
    Hours12,
}

impl ShiftLength {
    pub const ALL: &'static [ShiftLength] = &[ShiftLength::Hours8, ShiftLength::Hours12];

    pub fn label(&self) -> &'static str {
        match self {
            ShiftLength::Hours8 => "8 hour",
            ShiftLength::Hours12 => "12 hour",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShiftPlan {
    pub day: bool,
    pub swing: bool,
    pub night: bool,
}

impl Default for ShiftPlan {
    fn default() -> Self {
        Self {
            day: true,
            swing: false,
            night: false,
        }
    }
}
