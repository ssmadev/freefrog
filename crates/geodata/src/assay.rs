use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct AssayInterval {
    #[serde(rename = "HOLE_ID")]
    pub hole_id: String,
    #[serde(rename = "FROM")]
    pub from: f64,
    #[serde(rename = "TO")]
    pub to: f64,
    #[serde(default)]
    #[serde(rename = "AU_ppm")]
    pub au_ppm: Option<f64>,
    #[serde(default)]
    #[serde(rename = "CU_pct")]
    pub cu_pct: Option<f64>,
}
