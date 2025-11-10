use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct LithologyInterval {
    #[serde(rename = "HOLE_ID")]
    pub hole_id: String,
    #[serde(rename = "FROM")]
    pub from: f64,
    #[serde(rename = "TO")]
    pub to: f64,
    #[serde(rename = "CODE")]
    pub code: String,
    #[serde(rename = "DESCRIPTION")]
    pub description: Option<String>,
}
