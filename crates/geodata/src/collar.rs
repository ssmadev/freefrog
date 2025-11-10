use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct CollarRecord {
    #[serde(rename = "HOLE_ID")]
    pub hole_id: String,
    #[serde(rename = "X")]
    pub x: f64,
    #[serde(rename = "Y")]
    pub y: f64,
    #[serde(rename = "Z")]
    pub z: f64,
    #[serde(rename = "ELEV")]
    pub elevation: Option<f64>,
}
