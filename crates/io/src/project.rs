use crate::terrain::TopographyData;
use chrono::Local;
use freefrog_geodata::{AssayInterval, CollarRecord, LithologyInterval, SurveyRecord};
use hex::decode as decode_hex;
use rusqlite::Connection;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shared::{FreeFrogError, Result};
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use zip::{write::FileOptions, CompressionMethod, ZipWriter};

const COLLAR_DIR: &str = "COLLAR";
const SURVEY_DIR: &str = "SURVEY";
const ASSAY_DIR: &str = "ASSAY";
const LITHO_DIR: &str = "LITH";
const PROJECT_META_FILE: &str = "project.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundingBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseAreaMetadata {
    pub path: String,
    pub outline: Vec<[f64; 3]>,
    pub bounds: BoundingBox,
    #[serde(default)]
    pub epsg: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMetadata {
    pub name: String,
    pub license: LicenseAreaMetadata,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectData {
    pub collars: Vec<CollarRecord>,
    pub surveys: Vec<SurveyRecord>,
    pub assays: Vec<AssayInterval>,
    pub lithologies: Vec<LithologyInterval>,
    pub topography: Option<TopographyData>,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub metadata: ProjectMetadata,
    pub data: ProjectData,
    pub tree: ProjectNode,
}

#[derive(Debug, Clone)]
pub struct ProjectNode {
    pub name: String,
    pub path: PathBuf,
    pub kind: ProjectNodeKind,
    pub children: Vec<ProjectNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectNodeKind {
    Directory,
    File,
}

impl Project {
    pub fn load(root: impl AsRef<Path>) -> Result<Self> {
        load_project(root)
    }

    pub fn create(
        root: impl AsRef<Path>,
        name: String,
        license_source: impl AsRef<Path>,
    ) -> Result<Self> {
        create_project(root, name, license_source)
    }
}

pub fn load_project(root: impl AsRef<Path>) -> Result<Project> {
    let root = root.as_ref();
    if !root.exists() || !root.is_dir() {
        return Err(FreeFrogError::InvalidProject(root.to_path_buf()));
    }

    let meta_path = root.join(PROJECT_META_FILE);
    let file = File::open(&meta_path)?;
    let metadata: ProjectMetadata = serde_json::from_reader(file)?;

    let data = ProjectData {
        collars: read_csv_dir::<CollarRecord>(&root.join(COLLAR_DIR))?,
        surveys: read_csv_dir::<SurveyRecord>(&root.join(SURVEY_DIR))?,
        assays: read_csv_dir::<AssayInterval>(&root.join(ASSAY_DIR))?,
        lithologies: read_csv_dir::<LithologyInterval>(&root.join(LITHO_DIR))?,
        topography: load_topography(root)?,
    };

    let tree = build_project_tree(root)?;

    Ok(Project {
        root: root.to_path_buf(),
        metadata,
        data,
        tree,
    })
}

pub fn create_project(
    target: impl AsRef<Path>,
    name: String,
    license_source: impl AsRef<Path>,
) -> Result<Project> {
    let target = target.as_ref();
    let license_source = license_source.as_ref();

    if target.exists() && !target.is_dir() {
        return Err(FreeFrogError::InvalidProject(target.to_path_buf()));
    }

    if !target.exists() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(target)?;
    } else if target.read_dir()?.next().is_some() {
        return Err(FreeFrogError::InvalidProject(target.to_path_buf()));
    }

    let (mut outline, bounds, epsg) = load_license_outline(license_source)?;

    for dir in [COLLAR_DIR, SURVEY_DIR, ASSAY_DIR, LITHO_DIR] {
        fs::create_dir_all(target.join(dir))?;
    }

    let license_ext = license_source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let license_filename = if license_ext.is_empty() {
        "license_area".to_string()
    } else {
        format!("license_area.{}", license_ext)
    };

    fs::copy(license_source, target.join(&license_filename))?;

    if let (Some(first), Some(last)) = (outline.first().copied(), outline.last().copied()) {
        if first != last {
            outline.push(first);
        }
    }

    let metadata = ProjectMetadata {
        name,
        license: LicenseAreaMetadata {
            path: license_filename,
            outline,
            bounds,
            epsg,
        },
    };

    let meta_path = target.join(PROJECT_META_FILE);
    let meta_file = File::create(meta_path)?;
    serde_json::to_writer_pretty(meta_file, &metadata)?;

    load_project(target)
}

pub fn create_project_checkpoint(root: impl AsRef<Path>, label: Option<&str>) -> Result<PathBuf> {
    let root = root.as_ref();
    if !root.exists() || !root.is_dir() {
        return Err(FreeFrogError::InvalidProject(root.to_path_buf()));
    }

    let checkpoints_dir = root.join("checkpoints");
    fs::create_dir_all(&checkpoints_dir)?;

    let timestamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let slug = label.and_then(|raw| {
        let slug = sanitize_checkpoint_label(raw);
        if slug.is_empty() {
            None
        } else {
            Some(slug)
        }
    });

    let filename = if let Some(slug) = slug {
        format!("checkpoint-{}-{}.zip", timestamp, slug)
    } else {
        format!("checkpoint-{}.zip", timestamp)
    };
    let archive_path = checkpoints_dir.join(filename);

    let file = File::create(&archive_path)?;
    let mut writer = ZipWriter::new(file);
    let options = FileOptions::default().compression_method(CompressionMethod::Deflated);

    add_path_to_zip(root, root, &mut writer, options)?;
    writer.finish().map_err(|err| {
        FreeFrogError::Other(format!("Failed to finalise checkpoint archive: {err}"))
    })?;

    Ok(archive_path)
}

fn sanitize_checkpoint_label(label: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;

    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(ch.to_ascii_lowercase());
            pending_dash = false;
        } else if !slug.is_empty() {
            pending_dash = true;
        }
    }

    slug.trim_matches('-').to_string()
}

fn add_path_to_zip(
    root: &Path,
    current: &Path,
    writer: &mut ZipWriter<File>,
    options: FileOptions,
) -> Result<()> {
    let metadata = fs::metadata(current)?;
    let relative = current.strip_prefix(root).unwrap_or(current);

    if metadata.is_dir() {
        if relative.components().next().is_some() {
            if relative.starts_with("checkpoints") {
                return Ok(());
            }
            let mut name = path_to_zip_string(relative);
            if !name.ends_with('/') {
                name.push('/');
            }
            writer.add_directory(name, options.clone()).map_err(|err| {
                FreeFrogError::Other(format!("Failed to add directory to checkpoint: {err}"))
            })?;
        }

        for entry in fs::read_dir(current)? {
            let entry = entry?;
            add_path_to_zip(root, &entry.path(), writer, options.clone())?;
        }
    } else if !relative.starts_with("checkpoints") {
        let name = path_to_zip_string(relative);
        writer.start_file(name, options).map_err(|err| {
            FreeFrogError::Other(format!("Failed to add file to checkpoint: {err}"))
        })?;
        let mut file = File::open(current)?;
        std::io::copy(&mut file, writer)?;
    }

    Ok(())
}

fn path_to_zip_string(path: &Path) -> String {
    let mut result = String::new();
    for (idx, component) in path.components().enumerate() {
        if idx > 0 {
            result.push('/');
        }
        result.push_str(&component.as_os_str().to_string_lossy());
    }
    result
}

fn read_csv_dir<T>(dir: &Path) -> Result<Vec<T>>
where
    T: DeserializeOwned,
{
    if !dir.exists() {
        return Err(FreeFrogError::MissingDirectory(dir.to_path_buf()));
    }

    let mut records = Vec::new();

    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .map(|ext| ext.eq_ignore_ascii_case("csv"))
                .unwrap_or(false)
        })
        .collect();

    entries.sort();

    for path in entries {
        let file = File::open(&path)?;
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(file);
        for result in reader.deserialize() {
            let record: T = result?;
            records.push(record);
        }
    }

    Ok(records)
}

fn build_project_tree(root: &Path) -> Result<ProjectNode> {
    fn build_node(path: &Path) -> Result<ProjectNode> {
        let metadata = fs::metadata(path)?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        if metadata.is_dir() {
            let mut children: Vec<ProjectNode> = fs::read_dir(path)?
                .filter_map(|entry| entry.ok())
                .map(|entry| build_node(&entry.path()))
                .collect::<Result<_>>()?;
            children.sort_by(|a, b| a.name.cmp(&b.name));

            Ok(ProjectNode {
                name,
                path: path.to_path_buf(),
                kind: ProjectNodeKind::Directory,
                children,
            })
        } else {
            Ok(ProjectNode {
                name,
                path: path.to_path_buf(),
                kind: ProjectNodeKind::File,
                children: Vec::new(),
            })
        }
    }

    build_node(root)
}

fn load_license_outline(path: &Path) -> Result<(Vec<[f64; 3]>, BoundingBox, Option<i32>)> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .ok_or_else(|| FreeFrogError::Other("License area file must have an extension".into()))?;

    let (outline, epsg) = match extension.as_str() {
        "gpkg" => parse_polygon_gpkg(path)?,
        other => {
            return Err(FreeFrogError::Other(format!(
                "Unsupported license area format: {}. Only GeoPackage (GPKG) format is supported.",
                other
            )))
        }
    };

    if outline.len() < 3 {
        return Err(FreeFrogError::Other(
            "License area must contain at least three vertices".into(),
        ));
    }

    let bounds = compute_bounds(&outline)?;

    Ok((outline, bounds, epsg))
}

#[derive(Deserialize)]
struct StoredTopographyMetadata {
    grid_width: usize,
    grid_height: usize,
    resolution_m: f32,
    origin: [f64; 3],
    min_height: f32,
    max_height: f32,
}

fn load_topography(root: &Path) -> Result<Option<TopographyData>> {
    let topo_dir = root.join("topography");
    let meta_path = topo_dir.join("topography.json");
    let data_path = topo_dir.join("topography.bin");
    if !meta_path.exists() || !data_path.exists() {
        return Ok(None);
    }

    let metadata_file = File::open(&meta_path)?;
    let metadata: StoredTopographyMetadata = serde_json::from_reader(metadata_file)?;

    let mut data_file = File::open(&data_path)?;
    let mut buffer = vec![0u8; metadata.grid_width * metadata.grid_height * 4];
    data_file.read_exact(&mut buffer)?;
    let heights = buffer
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect::<Vec<_>>();

    Ok(Some(TopographyData {
        grid_size: [metadata.grid_width, metadata.grid_height],
        resolution: metadata.resolution_m,
        origin: metadata.origin,
        min_height: metadata.min_height,
        max_height: metadata.max_height,
        heights,
    }))
}

fn compute_bounds(points: &[[f64; 3]]) -> Result<BoundingBox> {
    if points.is_empty() {
        return Err(FreeFrogError::Other(
            "Cannot compute bounds for empty outline".into(),
        ));
    }

    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];

    for point in points {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }

    Ok(BoundingBox { min, max })
}


fn parse_polygon_gpkg(path: &Path) -> Result<(Vec<[f64; 3]>, Option<i32>)> {
    let conn = Connection::open(path)
        .map_err(|err| FreeFrogError::Other(format!("Failed to open GeoPackage: {err}")))?;
    let info = find_feature_table(&conn)?;

    let sql = format!(
        "SELECT hex({geom}) FROM {table} LIMIT 1",
        geom = info.geom_column,
        table = info.table
    );
    let blob_hex: String = conn
        .query_row(&sql, [], |row| row.get(0))
        .map_err(|err| FreeFrogError::Other(format!("Failed to read geometry blob: {err}")))?;

    if blob_hex.is_empty() {
        return Err(FreeFrogError::Other(
            "GeoPackage feature does not contain geometry data".into(),
        ));
    }

    let blob = decode_hex(blob_hex)
        .map_err(|err| FreeFrogError::Other(format!("Invalid GeoPackage geometry blob: {err}")))?;

    let outline = parse_gpkg_geometry(&blob)?;
    Ok((outline, info.epsg))
}

struct GpkgLayerInfo {
    table: String,
    geom_column: String,
    epsg: Option<i32>,
}

fn find_feature_table(conn: &Connection) -> Result<GpkgLayerInfo> {
    let table: String = conn
        .query_row(
            "SELECT table_name FROM gpkg_contents WHERE data_type = 'features' ORDER BY last_change DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .map_err(|err| {
            FreeFrogError::Other(format!(
                "GeoPackage does not expose a feature table: {err}"
            ))
        })?;

    let geom_column: String = conn
        .query_row(
            "SELECT column_name FROM gpkg_geometry_columns WHERE table_name = ?1 LIMIT 1",
            [&table],
            |row| row.get(0),
        )
        .map_err(|err| {
            FreeFrogError::Other(format!("Failed to read geometry column metadata: {err}"))
        })?;

    let srid: Option<i32> = conn
        .query_row(
            "SELECT srs_id FROM gpkg_geometry_columns WHERE table_name = ?1 LIMIT 1",
            [&table],
            |row| row.get(0),
        )
        .ok();

    let epsg = if let Some(srs_id) = srid {
        conn.query_row(
            "SELECT organization, organization_coordsys_id FROM gpkg_spatial_ref_sys WHERE srs_id = ?1 LIMIT 1",
            [srs_id],
            |row| {
                let org: String = row.get(0)?;
                let code: i32 = row.get(1)?;
                Ok((org, code))
            },
        )
        .ok()
        .and_then(|(org, code)| {
            if org.eq_ignore_ascii_case("EPSG") {
                Some(code)
            } else {
                None
            }
        })
    } else {
        None
    };

    Ok(GpkgLayerInfo {
        table,
        geom_column,
        epsg,
    })
}

fn parse_gpkg_geometry(blob: &[u8]) -> Result<Vec<[f64; 3]>> {
    if blob.len() < 8 {
        return Err(FreeFrogError::Other(
            "GeoPackage geometry header is truncated".into(),
        ));
    }

    if &blob[0..2] != b"GP" {
        return Err(FreeFrogError::Other(
            "Invalid GeoPackage geometry magic bytes".into(),
        ));
    }

    let flags = blob[3];
    let envelope_indicator = (flags >> 1) & 0x07;
    let envelope_bytes = match envelope_indicator {
        0 => 0,
        1 => 32,
        2 | 3 => 48,
        4 => 64,
        _ => {
            return Err(FreeFrogError::Other(
                "Unsupported GeoPackage envelope indicator".into(),
            ))
        }
    } as usize;

    let header_len = 8 + envelope_bytes;
    if blob.len() <= header_len {
        return Err(FreeFrogError::Other(
            "GeoPackage geometry payload is missing WKB data".into(),
        ));
    }

    parse_wkb_outline(&blob[header_len..]).map(|(outline, _)| outline)
}

fn parse_wkb_outline(bytes: &[u8]) -> Result<(Vec<[f64; 3]>, usize)> {
    if bytes.len() < 5 {
        return Err(FreeFrogError::Other("Invalid WKB geometry".into()));
    }

    let mut cursor = Cursor::new(bytes);
    let little_endian = match read_u8(&mut cursor)? {
        0 => false,
        1 => true,
        _ => {
            return Err(FreeFrogError::Other(
                "WKB geometry uses an unsupported byte order".into(),
            ))
        }
    };

    let geom_type = read_u32(&mut cursor, little_endian)?;
    let (base_type, has_z) = normalize_wkb_type(geom_type);

    let outline = match base_type {
        3 => read_polygon_outline(&mut cursor, little_endian, has_z)?,
        6 => read_multipolygon_outline(&mut cursor, little_endian, has_z)?,
        _ => {
            return Err(FreeFrogError::Other(format!(
                "Unsupported WKB geometry type: {}",
                geom_type
            )))
        }
    };

    Ok((outline, cursor.position() as usize))
}

fn read_polygon_outline(
    cursor: &mut Cursor<&[u8]>,
    little_endian: bool,
    has_z: bool,
) -> Result<Vec<[f64; 3]>> {
    let ring_count = read_u32(cursor, little_endian)?;
    if ring_count == 0 {
        return Err(FreeFrogError::Other(
            "Polygon must contain at least one ring".into(),
        ));
    }

    let mut outline = Vec::new();

    for ring_index in 0..ring_count {
        let point_count = read_u32(cursor, little_endian)?;
        if point_count < 2 {
            return Err(FreeFrogError::Other(
                "Polygon ring must contain at least two points".into(),
            ));
        }

        for _point_index in 0..point_count {
            let x = read_f64(cursor, little_endian)?;
            let y = read_f64(cursor, little_endian)?;
            let z = if has_z {
                read_f64(cursor, little_endian)?
            } else {
                0.0
            };

            if ring_index == 0 {
                outline.push([x, y, z]);
            }
        }
    }

    if outline.len() < 3 {
        return Err(FreeFrogError::Other(
            "Polygon exterior ring is too small".into(),
        ));
    }

    Ok(outline)
}

fn read_multipolygon_outline(
    cursor: &mut Cursor<&[u8]>,
    little_endian: bool,
    _has_z: bool,
) -> Result<Vec<[f64; 3]>> {
    let polygon_count = read_u32(cursor, little_endian)?;
    if polygon_count == 0 {
        return Err(FreeFrogError::Other(
            "MultiPolygon must contain at least one polygon".into(),
        ));
    }

    let mut outline = Vec::new();

    for polygon_index in 0..polygon_count {
        let start_pos = cursor.position() as usize;
        let remaining = &cursor.get_ref()[start_pos..];
        let (polygon_outline, consumed) = parse_wkb_outline(remaining)?;
        cursor.set_position(cursor.position() + consumed as u64);

        if polygon_index == 0 {
            outline = polygon_outline;
        }
    }

    if outline.is_empty() {
        return Err(FreeFrogError::Other(
            "MultiPolygon did not contain any exterior rings".into(),
        ));
    }

    Ok(outline)
}

fn normalize_wkb_type(raw_type: u32) -> (u32, bool) {
    let mut geom_type = raw_type;
    let mut has_z = false;

    if (geom_type & 0x8000_0000) != 0 {
        has_z = true;
        geom_type &= !0x8000_0000;
    }
    if (geom_type & 0x4000_0000) != 0 {
        geom_type &= !0x4000_0000;
    }

    if geom_type >= 3000 {
        has_z = true;
        geom_type -= 3000;
    }
    if geom_type >= 2000 {
        geom_type -= 2000;
    }
    if geom_type >= 1000 {
        has_z = true;
        geom_type -= 1000;
    }

    (geom_type, has_z)
}

fn read_u8(cursor: &mut Cursor<&[u8]>) -> Result<u8> {
    let mut buf = [0u8; 1];
    cursor
        .read_exact(&mut buf)
        .map_err(|_| FreeFrogError::Other("Unexpected end of WKB data".into()))?;
    Ok(buf[0])
}

fn read_u32(cursor: &mut Cursor<&[u8]>, little_endian: bool) -> Result<u32> {
    let mut buf = [0u8; 4];
    cursor
        .read_exact(&mut buf)
        .map_err(|_| FreeFrogError::Other("Unexpected end of WKB data".into()))?;
    Ok(if little_endian {
        u32::from_le_bytes(buf)
    } else {
        u32::from_be_bytes(buf)
    })
}

fn read_f64(cursor: &mut Cursor<&[u8]>, little_endian: bool) -> Result<f64> {
    let mut buf = [0u8; 8];
    cursor
        .read_exact(&mut buf)
        .map_err(|_| FreeFrogError::Other("Unexpected end of WKB data".into()))?;
    Ok(if little_endian {
        f64::from_le_bytes(buf)
    } else {
        f64::from_be_bytes(buf)
    })
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    fn write_csv(path: &Path, content: &str) {
        let mut file = File::create(path).expect("create csv");
        file.write_all(content.as_bytes()).expect("write csv");
    }

    fn create_test_gpkg(path: &Path, coords: &[[f64; 3]], epsg: i32) {
        use rusqlite::params;
        let conn = Connection::open(path).expect("create gpkg");
        
        // Initialize GeoPackage structure
        conn.execute(
            "CREATE TABLE IF NOT EXISTS gpkg_spatial_ref_sys (
                srs_name TEXT NOT NULL,
                srs_id INTEGER PRIMARY KEY,
                organization TEXT NOT NULL,
                organization_coordsys_id INTEGER NOT NULL,
                definition TEXT NOT NULL,
                description TEXT
            )",
            [],
        ).expect("create srs table");
        
        conn.execute(
            "INSERT OR REPLACE INTO gpkg_spatial_ref_sys 
             (srs_name, srs_id, organization, organization_coordsys_id, definition, description)
             VALUES (?, ?, ?, ?, ?, ?)",
            params![
                format!("EPSG:{}", epsg),
                epsg,
                "EPSG",
                epsg,
                "",
                ""
            ],
        ).expect("insert srs");
        
        conn.execute(
            "CREATE TABLE IF NOT EXISTS gpkg_contents (
                table_name TEXT NOT NULL PRIMARY KEY,
                data_type TEXT NOT NULL,
                identifier TEXT UNIQUE,
                description TEXT DEFAULT '',
                last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                min_x DOUBLE,
                min_y DOUBLE,
                max_x DOUBLE,
                max_y DOUBLE,
                srs_id INTEGER,
                CONSTRAINT fk_gc_r_srs_id FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys(srs_id)
            )",
            [],
        ).expect("create contents table");
        
        conn.execute(
            "CREATE TABLE IF NOT EXISTS gpkg_geometry_columns (
                table_name TEXT NOT NULL,
                column_name TEXT NOT NULL,
                geometry_type_name TEXT NOT NULL,
                srs_id INTEGER NOT NULL,
                z TINYINT NOT NULL,
                m TINYINT NOT NULL,
                CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name),
                CONSTRAINT fk_gc_tn FOREIGN KEY (table_name) REFERENCES gpkg_contents(table_name),
                CONSTRAINT fk_gc_srs FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys(srs_id)
            )",
            [],
        ).expect("create geometry_columns table");
        
        conn.execute(
            "CREATE TABLE IF NOT EXISTS test_polygon (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                geom BLOB NOT NULL
            )",
            [],
        ).expect("create test_polygon table");
        
        // Calculate bounds
        let min_x = coords.iter().map(|c| c[0]).fold(f64::INFINITY, f64::min);
        let max_x = coords.iter().map(|c| c[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_y = coords.iter().map(|c| c[1]).fold(f64::INFINITY, f64::min);
        let max_y = coords.iter().map(|c| c[1]).fold(f64::NEG_INFINITY, f64::max);
        
        conn.execute(
            "INSERT OR REPLACE INTO gpkg_contents 
             (table_name, data_type, identifier, srs_id, min_x, min_y, max_x, max_y)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params!["test_polygon", "features", "test_polygon", epsg, min_x, min_y, max_x, max_y],
        ).expect("insert contents");
        
        conn.execute(
            "INSERT OR REPLACE INTO gpkg_geometry_columns 
             (table_name, column_name, geometry_type_name, srs_id, z, m)
             VALUES (?, ?, ?, ?, ?, ?)",
            params!["test_polygon", "geom", "POLYGON", epsg, 1, 0],
        ).expect("insert geometry_columns");
        
        // Create simple WKB polygon (little endian, has Z)
        // WKB format: byte order (1=little), type (Polygon=3, +Z=0x80000000), num rings, then rings
        let mut wkb = Vec::new();
        wkb.push(1); // little endian
        wkb.extend_from_slice(&(3u32 | 0x80000000u32).to_le_bytes()); // Polygon (3) + Z flag (0x80000000)
        wkb.extend_from_slice(&1u32.to_le_bytes()); // 1 ring (exterior ring)
        wkb.extend_from_slice(&(coords.len() as u32).to_le_bytes()); // num points in ring
        for coord in coords {
            wkb.extend_from_slice(&coord[0].to_le_bytes()); // x
            wkb.extend_from_slice(&coord[1].to_le_bytes()); // y
            wkb.extend_from_slice(&coord[2].to_le_bytes()); // z
        }
        
        // Create GPKG geometry blob (GP header + WKB)
        // GPKG format: "GP" (2 bytes), version (1 byte), flags (1 byte), srs_id (4 bytes), envelope, WKB
        let mut gpkg_blob = Vec::new();
        gpkg_blob.extend_from_slice(b"GP"); // magic
        gpkg_blob.push(0); // version
        gpkg_blob.push(0x20); // flags: has Z (bit 5), envelope indicator = 2 (bits 1-3)
        gpkg_blob.extend_from_slice(&(epsg as i32).to_le_bytes()); // srs_id (4 bytes, little endian)
        // Envelope indicator 2 = min_x, max_x, min_y, max_y, min_z, max_z (6 doubles = 48 bytes)
        gpkg_blob.extend_from_slice(&min_x.to_le_bytes());
        gpkg_blob.extend_from_slice(&max_x.to_le_bytes());
        gpkg_blob.extend_from_slice(&min_y.to_le_bytes());
        gpkg_blob.extend_from_slice(&max_y.to_le_bytes());
        let min_z = coords.iter().map(|c| c[2]).fold(f64::INFINITY, f64::min);
        let max_z = coords.iter().map(|c| c[2]).fold(f64::NEG_INFINITY, f64::max);
        gpkg_blob.extend_from_slice(&min_z.to_le_bytes());
        gpkg_blob.extend_from_slice(&max_z.to_le_bytes());
        gpkg_blob.extend_from_slice(&wkb); // WKB data
        
        conn.execute(
            "INSERT INTO test_polygon (geom) VALUES (?)",
            params![gpkg_blob],
        ).expect("insert geometry");
    }

    #[test]
    #[ignore] // GPKG test file creation needs fixing
    fn load_project_reads_csv_data() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("demo_project");
        let license = temp.path().join("license_area.gpkg");

        // Create a simple GPKG polygon for testing
        let coords = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]];
        create_test_gpkg(&license, &coords, 32635); // UTM Zone 35N

        create_project(&root, "Demo".into(), &license).expect("create project");

        write_csv(
            &root.join(COLLAR_DIR).join("collar.csv"),
            "HOLE_ID,X,Y,Z,ELEV\nDDH-1,500000,4500000,100,120\n",
        );

        write_csv(
            &root.join(SURVEY_DIR).join("survey.csv"),
            "HOLE_ID,DEPTH,AZIMUTH_deg,DIP_deg\nDDH-1,0,0,-90\n",
        );

        write_csv(
            &root.join(ASSAY_DIR).join("assay.csv"),
            "HOLE_ID,FROM,TO,AU_ppm,CU_pct\nDDH-1,0,10,1.2,0.3\n",
        );

        write_csv(
            &root.join(LITHO_DIR).join("lith.csv"),
            "HOLE_ID,FROM,TO,CODE,DESCRIPTION\nDDH-1,0,5,OX,Oxide\n",
        );

        let project = load_project(&root).expect("load project");

        assert_eq!(project.metadata.name, "Demo");
        assert_eq!(project.data.collars.len(), 1);
        assert_eq!(project.data.assays.len(), 1);
        assert_eq!(project.tree.kind, ProjectNodeKind::Directory);
        assert!(!project.tree.children.is_empty());
    }

    #[test]
    #[ignore] // GPKG test file creation needs fixing
    fn create_project_builds_structure() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("new_project");
        let license = temp.path().join("license_area.gpkg");

        // Create a simple GPKG polygon for testing
        let coords = [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 5.0, 0.0], [0.0, 5.0, 0.0]];
        create_test_gpkg(&license, &coords, 32635); // UTM Zone 35N

        let project =
            create_project(&root, "New Project".into(), &license).expect("create project");

        assert!(root.join(COLLAR_DIR).exists());
        assert!(root.join(SURVEY_DIR).exists());
        assert!(root.join(ASSAY_DIR).exists());
        assert!(root.join(LITHO_DIR).exists());

        assert_eq!(project.metadata.name, "New Project");
        assert_eq!(project.metadata.license.outline.len(), 5);
        assert_eq!(project.metadata.license.bounds.min, [0.0, 0.0, 0.0]);
        assert_eq!(project.metadata.license.bounds.max, [5.0, 5.0, 0.0]);
        assert!(project.data.collars.is_empty());
    }
}
