use crate::project::LicenseAreaMetadata;
use geo::{Contains, LineString, Polygon};
use proj::Coord;
use reqwest::blocking::{Client, Response};
use reqwest::cookie::Jar;
use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use reqwest::StatusCode;
use reqwest::Url;
use serde_json::json;
use shared::{push_progress_log, request_earthdata_login_prompt, FreeFrogError, Result};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use utm::lat_lon_to_zone_number;

const TILE_SAMPLES: usize = 3601;
const TILE_POINTS: usize = TILE_SAMPLES * TILE_SAMPLES;
const HEIGHT_NO_DATA: i16 = -32768;
const TARGET_RESOLUTION_METERS: f64 = 10.0;

#[derive(Debug, Clone)]
pub struct TopographyData {
    pub grid_size: [usize; 2],
    pub resolution: f32,
    pub origin: [f64; 3],
    pub min_height: f32,
    pub max_height: f32,
    pub heights: Vec<f32>,
}

impl TopographyData {
    /// Sample absolute elevation (in metres AMSL) at the given easting/northing.
    pub fn sample_height(&self, easting: f64, northing: f64) -> Option<f32> {
        let resolution = self.resolution as f64;
        let local_x = (easting - self.origin[0]) / resolution;
        let local_z = (northing - self.origin[2]) / resolution;

        if local_x.is_nan() || local_z.is_nan() {
            return None;
        }

        let max_x = (self.grid_size[0] - 1) as f64;
        let max_z = (self.grid_size[1] - 1) as f64;

        if local_x < -1e-3 || local_z < -1e-3 || local_x > max_x + 1e-3 || local_z > max_z + 1e-3 {
            return None;
        }

        let local_x = local_x.clamp(0.0, max_x);
        let local_z = local_z.clamp(0.0, max_z);

        let col0 = local_x.floor() as usize;
        let row0 = local_z.floor() as usize;
        let col1 = (col0 + 1).min(self.grid_size[0] - 1);
        let row1 = (row0 + 1).min(self.grid_size[1] - 1);

        let tx = (local_x - col0 as f64) as f32;
        let tz = (local_z - row0 as f64) as f32;

        let h00 = self.heights[row0 * self.grid_size[0] + col0];
        let h10 = self.heights[row0 * self.grid_size[0] + col1];
        let h01 = self.heights[row1 * self.grid_size[0] + col0];
        let h11 = self.heights[row1 * self.grid_size[0] + col1];

        if !(h00.is_finite() && h10.is_finite() && h01.is_finite() && h11.is_finite()) {
            return None;
        }

        let h0 = h00 * (1.0 - tx) + h10 * tx;
        let h1 = h01 * (1.0 - tx) + h11 * tx;
        let relative = h0 * (1.0 - tz) + h1 * tz;

        Some(self.origin[1] as f32 + relative)
    }
}

pub fn generate_topography(project_root: &Path, license: &LicenseAreaMetadata) -> Result<()> {
    push_progress_log("Preparing SRTM topography generation…");

    let transformer = CoordinateTransformer::detect(&license.outline, license.epsg)?;
    push_progress_log(transformer.description());

    let topo_dir = project_root.join("topography");
    let raw_dir = topo_dir.join("raw");
    fs::create_dir_all(&raw_dir)?;

    let polygon = polygon_from_outline(&license.outline)?;
    let outline_wgs84 = transformer.outline_to_wgs84(&license.outline)?;
    let (tile_bounds, latlon_bounds) = compute_tile_bounds(&outline_wgs84)?;

    push_progress_log(format!(
        "Requesting SRTM tiles covering {:.4}°–{:.4}° N and {:.4}°–{:.4}° E",
        latlon_bounds.min_lat, latlon_bounds.max_lat, latlon_bounds.min_lon, latlon_bounds.max_lon
    ));

    let downloader = Downloader::new()?;
    let tile_store = downloader.fetch_tiles(&tile_bounds, &raw_dir)?;
    push_progress_log(format!(
        "Fetched {} SRTM tile{}",
        tile_store.len(),
        if tile_store.len() == 1 { "" } else { "s" }
    ));

    let mut tiles = HashMap::with_capacity(tile_store.len());
    for (key, path) in tile_store {
        tiles.insert(key, SrtmTile::load(&path)?);
    }

    push_progress_log("Resampling DEM to 10 m resolution and clipping to licence outline…");
    let heightmap = build_heightmap(&polygon, &transformer, license, &tiles)?;

    push_progress_log("Writing topography cache…");
    store_topography(&topo_dir, &heightmap)?;
    push_progress_log(format!(
        "Topography ready ({} × {} grid, {:.1}–{:.1} m AMSL)",
        heightmap.grid_size[0], heightmap.grid_size[1], heightmap.min_height, heightmap.max_height
    ));

    Ok(())
}

pub fn remove_topography(project_root: &Path) -> Result<()> {
    let topo_dir = project_root.join("topography");
    if topo_dir.exists() {
        fs::remove_dir_all(&topo_dir).map_err(|err| {
            FreeFrogError::Other(format!("Failed to remove existing topography cache: {err}"))
        })?;
    }
    Ok(())
}

fn polygon_from_outline(outline: &[[f64; 3]]) -> Result<Polygon<f64>> {
    if outline.len() < 3 {
        return Err(FreeFrogError::Other(
            "Licence outline must contain at least three vertices".into(),
        ));
    }
    let mut ring: Vec<(f64, f64)> = outline.iter().map(|p| (p[0], p[1])).collect();
    if ring.first() != ring.last() {
        ring.push(*ring.first().unwrap());
    }
    Ok(Polygon::new(LineString::from(ring), vec![]))
}

fn build_heightmap(
    polygon: &Polygon<f64>,
    transformer: &CoordinateTransformer,
    license: &LicenseAreaMetadata,
    tiles: &HashMap<(i32, i32), SrtmTile>,
) -> Result<TopographyData> {
    let origin_x = license.bounds.min[0];
    let origin_y = license.bounds.min[1];
    let width = ((license.bounds.max[0] - license.bounds.min[0]) / TARGET_RESOLUTION_METERS).ceil()
        as usize
        + 1;
    let height = ((license.bounds.max[1] - license.bounds.min[1]) / TARGET_RESOLUTION_METERS).ceil()
        as usize
        + 1;

    let mut heights = vec![f32::NAN; width * height];
    let mut min_height = f32::MAX;
    let mut max_height = f32::MIN;
    let mut found_sample = false;

    for iy in 0..height {
        let y = origin_y + iy as f64 * TARGET_RESOLUTION_METERS;
        for ix in 0..width {
            let x = origin_x + ix as f64 * TARGET_RESOLUTION_METERS;
            let idx = iy * width + ix;
            if !polygon.contains(&geo::Point::new(x, y)) {
                continue;
            }

            let (lon, lat) = match transformer.to_wgs84(x, y) {
                Ok(coord) => coord,
                Err(err) => {
                    push_progress_log(format!(
                        "Failed to transform point ({x:.2}, {y:.2}) to WGS84: {err}"
                    ));
                    continue;
                }
            };

            if let Some(height_val) = sample_height(lat, lon, tiles) {
                heights[idx] = height_val;
                if height_val.is_finite() {
                    found_sample = true;
                    min_height = min_height.min(height_val);
                    max_height = max_height.max(height_val);
                }
            }
        }
    }

    if !found_sample {
        push_progress_log(
            "No valid SRTM samples found inside the licence area; creating a flat surface at 0 m.",
        );
        for value in heights.iter_mut() {
            *value = 0.0;
        }
        min_height = 0.0;
        max_height = 0.0;
    }

    let base_height = min_height;
    let peak_height = max_height;

    for value in heights.iter_mut() {
        if value.is_finite() {
            *value -= base_height;
        }
    }

    Ok(TopographyData {
        grid_size: [width, height],
        resolution: TARGET_RESOLUTION_METERS as f32,
        origin: [origin_x, base_height as f64, origin_y],
        min_height: base_height,
        max_height: peak_height,
        heights,
    })
}

fn sample_height(lat: f64, lon: f64, tiles: &HashMap<(i32, i32), SrtmTile>) -> Option<f32> {
    let tile_lat = lat.floor() as i32;
    let tile_lon = lon.floor() as i32;
    let tile = tiles.get(&(tile_lat, tile_lon))?;
    tile.sample(lat, lon)
}

fn store_topography(topo_dir: &Path, data: &TopographyData) -> Result<()> {
    fs::create_dir_all(topo_dir)?;
    let meta_path = topo_dir.join("topography.json");
    let data_path = topo_dir.join("topography.bin");

    let metadata = json!({
        "grid_width": data.grid_size[0],
        "grid_height": data.grid_size[1],
        "resolution_m": data.resolution,
        "origin": data.origin,
        "min_height": data.min_height,
        "max_height": data.max_height,
        "source": "SRTMGL1",
    });

    let mut meta_file = File::create(meta_path)?;
    serde_json::to_writer_pretty(&mut meta_file, &metadata)?;

    let mut data_file = File::create(data_path)?;
    for value in &data.heights {
        data_file.write_all(&value.to_le_bytes())?;
    }
    Ok(())
}

struct Downloader {
    client: Client,
    auth_client: Client,
    _cookie_jar: Arc<Jar>,
    username: Option<String>,
    password: Option<String>,
}

impl Downloader {
    fn new() -> Result<Self> {
        let jar = Arc::new(Jar::default());
        let client = Client::builder()
            .user_agent("Geoseek Greenfield SRTM Downloader")
            .cookie_provider(Arc::clone(&jar))
            .redirect(Policy::limited(10))
            .build()
            .map_err(|err| {
                FreeFrogError::Other(format!("Failed to initialise HTTP client: {err}"))
            })?;
        let auth_client = Client::builder()
            .user_agent("Geoseek Greenfield SRTM Downloader")
            .cookie_provider(Arc::clone(&jar))
            .redirect(Policy::none())
            .build()
            .map_err(|err| {
                FreeFrogError::Other(format!("Failed to initialise Earthdata auth client: {err}"))
            })?;
        let username = std::env::var("EARTHDATA_USERNAME").ok();
        let password = std::env::var("EARTHDATA_PASSWORD").ok();
        Ok(Self {
            client,
            auth_client,
            _cookie_jar: jar,
            username,
            password,
        })
    }

    fn fetch_tiles(
        &self,
        bounds: &TileBounds,
        raw_dir: &Path,
    ) -> Result<Vec<((i32, i32), PathBuf)>> {
        let mut outputs = Vec::new();
        for lat in bounds.min_lat..bounds.max_lat {
            for lon in bounds.min_lon..bounds.max_lon {
                let tile_name = tile_name(lat, lon);
                let target = raw_dir.join(format!("{tile_name}.hgt"));
                if target.exists() {
                    outputs.push(((lat, lon), target));
                    continue;
                }

                push_progress_log(format!("Downloading SRTM tile {tile_name}…"));
                match self.download_tile(lat, lon, &target) {
                    Ok(path) => outputs.push(((lat, lon), path)),
                    Err(err) => {
                        return Err(FreeFrogError::Other(format!(
                            "Failed to download SRTM tile {tile_name}: {err}"
                        )))
                    }
                }
            }
        }
        Ok(outputs)
    }

    fn download_tile(&self, lat: i32, lon: i32, target: &Path) -> Result<PathBuf> {
        let tile_name = tile_name(lat, lon);
        let nasa_url = format!(
            "https://e4ftl01.cr.usgs.gov/MEASURES/SRTMGL1.003/2000.02.11/{tile}.SRTMGL1.hgt.zip",
            tile = tile_name
        );
        match self.request_bytes(&nasa_url, true) {
            Ok(bytes) => match unzip_hgt(&bytes, target) {
                Ok(path) => return Ok(path),
                Err(err) => {
                    push_progress_log(format!(
                        "NASA SRTM tile {tile_name} download succeeded but extraction failed: {err}"
                    ));
                }
            },
            Err(err) => {
                push_progress_log(format!("NASA SRTM tile {tile_name} download failed: {err}"));
            }
        }

        push_progress_log(format!(
            "Falling back to AWS S3 mirror for tile {tile_name}…"
        ));

        let folder = &tile_name[..3];
        let s3_url = format!(
            "https://s3.amazonaws.com/elevation-tiles-prod/skadi/{folder}/{tile}.hgt.gz",
            folder = folder,
            tile = tile_name
        );
        let bytes = self.request_bytes(&s3_url, false).map_err(|err| {
            push_progress_log(format!("AWS mirror download failed for {tile_name}: {err}"));
            FreeFrogError::Other(format!(
                "Failed to download {tile_name} from SRTM mirrors: {err}"
            ))
        })?;
        gunzip_hgt(&bytes, target)
    }

    fn request_bytes(&self, url: &str, allow_auth: bool) -> Result<Vec<u8>> {
        let mut response = self.send_request(url, allow_auth)?;

        if allow_auth
            && (response.status() == StatusCode::UNAUTHORIZED
                || response
                    .url()
                    .domain()
                    .is_some_and(|domain| domain == "urs.earthdata.nasa.gov"))
        {
            self.ensure_session(url)?;
            response = self.send_request(url, allow_auth)?;
        }

        if allow_auth && response.status() == StatusCode::UNAUTHORIZED {
            request_earthdata_login_prompt(
                "Earthdata rejected the credentials. Update them and rerun the toolbox action.",
            );
            return Err(FreeFrogError::Other(format!(
                "Earthdata authentication failed for {url}"
            )));
        }

        if allow_auth
            && response
                .url()
                .domain()
                .is_some_and(|domain| domain == "urs.earthdata.nasa.gov")
        {
            request_earthdata_login_prompt(
                "Earthdata redirected to the login portal. Sign in and retry the download.",
            );
            return Err(FreeFrogError::Other(
                "Earthdata redirected to the login page.".into(),
            ));
        }

        if !response.status().is_success() {
            return Err(FreeFrogError::Other(format!(
                "Server responded with {} for {url}",
                response.status()
            )));
        }

        response
            .bytes()
            .map(|bytes| bytes.to_vec())
            .map_err(|err| FreeFrogError::Other(format!("Failed reading response body: {err}")))
    }

    fn send_request(&self, url: &str, allow_auth: bool) -> Result<Response> {
        let mut request = self.client.get(url);
        if allow_auth {
            match (&self.username, &self.password) {
                (Some(username), Some(password)) => {
                    request = request.basic_auth(username, Some(password));
                }
                _ => {
                    request_earthdata_login_prompt(
                        "Earthdata credentials are missing. Provide them to download SRTM tiles.",
                    );
                    return Err(FreeFrogError::Other(
                        "Earthdata credentials are not configured.".into(),
                    ));
                }
            }
        }
        request
            .send()
            .map_err(|err| FreeFrogError::Other(format!("Request to {url} failed: {err}")))
    }

    fn ensure_session(&self, url: &str) -> Result<()> {
        let username = self.username.as_ref().ok_or_else(|| {
            request_earthdata_login_prompt(
                "Earthdata credentials are required to download SRTM tiles.",
            );
            FreeFrogError::Other("Earthdata credentials are missing.".into())
        })?;
        let password = self.password.as_ref().ok_or_else(|| {
            request_earthdata_login_prompt(
                "Earthdata credentials are required to download SRTM tiles.",
            );
            FreeFrogError::Other("Earthdata credentials are missing.".into())
        })?;

        let asset_url = Url::parse(url)
            .map_err(|err| FreeFrogError::Other(format!("Invalid tile URL: {err}")))?;

        let mut response = self
            .auth_client
            .get(asset_url.clone())
            .send()
            .map_err(|err| FreeFrogError::Other(format!("Earthdata auth request failed: {err}")))?;

        if response.status().is_success() {
            return Ok(()); // already authorised
        }

        let authorize_url = self
            .follow_redirect(&response)
            .ok_or_else(|| FreeFrogError::Other("Earthdata did not redirect to login.".into()))?;

        response = self
            .auth_client
            .get(authorize_url.clone())
            .basic_auth(username, Some(password))
            .send()
            .map_err(|err| {
                FreeFrogError::Other(format!("Earthdata authorization failed: {err}"))
            })?;

        let callback_url = self.follow_redirect(&response).ok_or_else(|| {
            FreeFrogError::Other("Earthdata authorization did not continue.".into())
        })?;

        response = self
            .auth_client
            .get(callback_url.clone())
            .send()
            .map_err(|err| FreeFrogError::Other(format!("Earthdata callback failed: {err}")))?;

        let _final_url = self.follow_redirect(&response).ok_or_else(|| {
            FreeFrogError::Other("Earthdata callback did not return to the dataset.".into())
        })?;

        push_progress_log("Earthdata authentication successful.");
        Ok(())
    }

    fn follow_redirect(&self, response: &Response) -> Option<Url> {
        if let Some(location) = response.headers().get(LOCATION) {
            if let Ok(location_str) = location.to_str() {
                return response.url().join(location_str).ok();
            }
        }
        None
    }
}

fn unzip_hgt(bytes: &[u8], target: &Path) -> Result<PathBuf> {
    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|err| FreeFrogError::Other(format!("Invalid ZIP archive: {err}")))?;
    if archive.len() == 0 {
        return Err(FreeFrogError::Other(
            "SRTM archive does not contain any files".into(),
        ));
    }
    let mut file = archive.by_index(0).map_err(|err| {
        FreeFrogError::Other(format!("Failed to read ZIP entry from SRTM archive: {err}"))
    })?;
    let mut output = File::create(target)?;
    std::io::copy(&mut file, &mut output)?;
    Ok(target.to_path_buf())
}

fn gunzip_hgt(bytes: &[u8], target: &Path) -> Result<PathBuf> {
    use flate2::read::GzDecoder;
    let reader = Cursor::new(bytes);
    let mut decoder = GzDecoder::new(reader);
    let mut output = File::create(target)?;
    std::io::copy(&mut decoder, &mut output)?;
    Ok(target.to_path_buf())
}

struct SrtmTile {
    lat: i32,
    lon: i32,
    heights: Vec<f32>,
}

impl SrtmTile {
    fn load(path: &Path) -> Result<Self> {
        let tile = parse_tile_name(path)?;
        let mut file = File::open(path)?;
        let mut buffer = vec![0u8; TILE_POINTS * 2];
        file.read_exact(&mut buffer)?;
        let mut heights = Vec::with_capacity(TILE_POINTS);
        for chunk in buffer.chunks_exact(2) {
            let raw = i16::from_be_bytes([chunk[0], chunk[1]]);
            if raw == HEIGHT_NO_DATA {
                heights.push(f32::NAN);
            } else {
                heights.push(raw as f32);
            }
        }
        Ok(Self {
            lat: tile.0,
            lon: tile.1,
            heights,
        })
    }

    fn sample(&self, lat: f64, lon: f64) -> Option<f32> {
        let lat0 = self.lat as f64;
        let lon0 = self.lon as f64;
        if !(lat0 <= lat && lat <= lat0 + 1.000_001) {
            return None;
        }
        if !(lon0 <= lon && lon <= lon0 + 1.000_001) {
            return None;
        }
        let row_pos = ((lat0 + 1.0) - lat) * (TILE_SAMPLES as f64 - 1.0);
        let col_pos = (lon - lon0) * (TILE_SAMPLES as f64 - 1.0);
        let row0 = row_pos.floor().clamp(0.0, (TILE_SAMPLES - 1) as f64) as usize;
        let col0 = col_pos.floor().clamp(0.0, (TILE_SAMPLES - 1) as f64) as usize;
        let row1 = (row0 + 1).min(TILE_SAMPLES - 1);
        let col1 = (col0 + 1).min(TILE_SAMPLES - 1);
        let row_frac = row_pos - row0 as f64;
        let col_frac = col_pos - col0 as f64;

        let v00 = self.value(row0, col0)?;
        let v10 = self.value(row1, col0)?;
        let v01 = self.value(row0, col1)?;
        let v11 = self.value(row1, col1)?;

        let v0 = v00 * (1.0 - row_frac as f32) + v10 * row_frac as f32;
        let v1 = v01 * (1.0 - row_frac as f32) + v11 * row_frac as f32;
        let value = v0 * (1.0 - col_frac as f32) + v1 * col_frac as f32;
        Some(value)
    }

    fn value(&self, row: usize, col: usize) -> Option<f32> {
        let value = self.heights[row * TILE_SAMPLES + col];
        if value.is_nan() {
            None
        } else {
            Some(value)
        }
    }
}

fn parse_tile_name(path: &Path) -> Result<(i32, i32)> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| FreeFrogError::Other("Invalid SRTM tile filename".into()))?;
    if stem.len() < 5 {
        return Err(FreeFrogError::Other(format!(
            "Unexpected SRTM tile name: {stem}"
        )));
    }
    let (lat_token, lon_token) = stem.split_at(3);
    let lat = parse_tile_coord(lat_token)?;
    let lon = parse_tile_coord(lon_token)?;
    Ok((lat, lon))
}

fn parse_tile_coord(token: &str) -> Result<i32> {
    if token.len() < 3 {
        return Err(FreeFrogError::Other(format!(
            "Unexpected tile token: {token}"
        )));
    }
    let (sign, digits) = token.split_at(1);
    let value: i32 = digits
        .parse()
        .map_err(|_| FreeFrogError::Other(format!("Invalid tile coordinate: {token}")))?;
    Ok(match sign {
        "N" | "E" => value,
        "S" | "W" => -value,
        _ => {
            return Err(FreeFrogError::Other(format!(
                "Invalid tile coordinate prefix: {token}"
            )))
        }
    })
}

fn tile_name(lat: i32, lon: i32) -> String {
    format!("{}{}", tile_prefix(lat, true), tile_prefix(lon, false))
}

fn tile_prefix(value: i32, latitude: bool) -> String {
    if value >= 0 {
        if latitude {
            format!("N{:02}", value)
        } else {
            format!("E{:03}", value)
        }
    } else if latitude {
        format!("S{:02}", value.abs())
    } else {
        format!("W{:03}", value.abs())
    }
}

struct TileBounds {
    min_lat: i32,
    max_lat: i32,
    min_lon: i32,
    max_lon: i32,
}

struct LatLonBounds {
    min_lat: f64,
    max_lat: f64,
    min_lon: f64,
    max_lon: f64,
}

fn compute_tile_bounds(outline: &[(f64, f64)]) -> Result<(TileBounds, LatLonBounds)> {
    if outline.is_empty() {
        return Err(FreeFrogError::Other("Licence outline is empty".into()));
    }
    let mut min_lat = f64::MAX;
    let mut max_lat = f64::MIN;
    let mut min_lon = f64::MAX;
    let mut max_lon = f64::MIN;
    for &(lon, lat) in outline {
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
    }

    let min_tile_lat = min_lat.floor() as i32;
    let max_tile_lat = max_lat.ceil() as i32;
    let min_tile_lon = min_lon.floor() as i32;
    let max_tile_lon = max_lon.ceil() as i32;

    Ok((
        TileBounds {
            min_lat: min_tile_lat,
            max_lat: max_tile_lat,
            min_lon: min_tile_lon,
            max_lon: max_tile_lon,
        },
        LatLonBounds {
            min_lat,
            max_lat,
            min_lon,
            max_lon,
        },
    ))
}

struct CoordinateTransformer {
    system: CoordinateSystem,
}

enum CoordinateSystem {
    Geographic,
    Projected {
        to_wgs84: proj::Proj,
        description: String,
    },
}

impl CoordinateTransformer {
    fn detect(outline: &[[f64; 3]], epsg: Option<i32>) -> Result<Self> {
        if let Some(code) = epsg {
            let code_str = format!("EPSG:{}", code);
            if let (Ok(to_wgs84), Ok(_)) = (
                proj::Proj::new_known_crs(&code_str, "EPSG:4326", None),
                proj::Proj::new_known_crs("EPSG:4326", &code_str, None),
            ) {
                return Ok(Self {
                    system: CoordinateSystem::Projected {
                        to_wgs84,
                        description: format!("Detected licence CRS as {code_str}"),
                    },
                });
            }
        }

        if outline
            .iter()
            .all(|p| p[0].abs() <= 180.0 && p[1].abs() <= 90.0)
        {
            return Ok(Self {
                system: CoordinateSystem::Geographic,
            });
        }

        let sample = outline
            .first()
            .ok_or_else(|| FreeFrogError::Other("Empty outline cannot be transformed".into()))?;

        for zone in 1..=60 {
            for &(epsg_prefix, label) in &[("326", "north"), ("327", "south")] {
                let code = format!("EPSG:{prefix}{zone:02}", prefix = epsg_prefix, zone = zone);
                if let (Ok(to_wgs84), Ok(from_wgs84)) = (
                    proj::Proj::new_known_crs(&code, "EPSG:4326", None),
                    proj::Proj::new_known_crs("EPSG:4326", &code, None),
                ) {
                    if let Ok(result) = to_wgs84.convert((sample[0], sample[1])) {
                        let lon = result.x();
                        let lat = result.y();
                        let derived_zone = lat_lon_to_zone_number(lat, lon);
                        if derived_zone != zone as u8 {
                            continue;
                        }
                        let derived_label = if lat >= 0.0 { "north" } else { "south" };
                        if derived_label != label {
                            continue;
                        }
                        if let Ok(roundtrip) = from_wgs84.convert((lon, lat)) {
                            if (roundtrip.x() - sample[0]).abs() < 1.0
                                && (roundtrip.y() - sample[1]).abs() < 1.0
                            {
                                let description =
                                    format!("Detected licence CRS as {code} ({label} hemisphere)");
                                return Ok(Self {
                                    system: CoordinateSystem::Projected {
                                        to_wgs84,
                                        description,
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }

        Err(FreeFrogError::Other(
            "Unable to infer licence coordinate system; please provide WGS84 or UTM data".into(),
        ))
    }

    fn outline_to_wgs84(&self, outline: &[[f64; 3]]) -> Result<Vec<(f64, f64)>> {
        outline
            .iter()
            .map(|point| self.to_wgs84(point[0], point[1]))
            .collect()
    }

    fn to_wgs84(&self, x: f64, y: f64) -> Result<(f64, f64)> {
        match &self.system {
            CoordinateSystem::Geographic => Ok((x, y)),
            CoordinateSystem::Projected { to_wgs84, .. } => to_wgs84
                .convert((x, y))
                .map(|coord| (coord.x(), coord.y()))
                .map_err(|err| FreeFrogError::Other(format!("Coordinate transform failed: {err}"))),
        }
    }

    fn description(&self) -> String {
        match &self.system {
            CoordinateSystem::Geographic => {
                "Detected licence coordinates as geographic (WGS84)".into()
            }
            CoordinateSystem::Projected { description, .. } => description.clone(),
        }
    }
}
