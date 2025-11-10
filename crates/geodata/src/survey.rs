use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct SurveyRecord {
    #[serde(rename = "HOLE_ID")]
    pub hole_id: String,
    #[serde(rename = "DEPTH")]
    pub depth: f64,
    #[serde(rename = "AZIMUTH_deg")]
    pub azimuth_deg: f64,
    #[serde(rename = "DIP_deg")]
    pub dip_deg: f64,
}
