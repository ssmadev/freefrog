use freefrog_geodata::{AssayInterval, CollarRecord, LithologyInterval, SurveyRecord};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shared::{FreeFrogError, Result};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

const COLLAR_DIR: &str = "COLLAR";
const SURVEY_DIR: &str = "SURVEY";
const ASSAY_DIR: &str = "ASSAY";
const LITHO_DIR: &str = "LITH";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMetadata {
    pub name: String,
    pub epsg: u32,
    pub units: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectData {
    pub collars: Vec<CollarRecord>,
    pub surveys: Vec<SurveyRecord>,
    pub assays: Vec<AssayInterval>,
    pub lithologies: Vec<LithologyInterval>,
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

    pub fn create(root: impl AsRef<Path>, metadata: ProjectMetadata) -> Result<Self> {
        create_project(root, metadata)
    }
}

pub fn load_project(root: impl AsRef<Path>) -> Result<Project> {
    let root = root.as_ref();
    if !root.exists() {
        return Err(FreeFrogError::InvalidProject(root.to_path_buf()));
    }
    if !root.is_dir() {
        return Err(FreeFrogError::InvalidProject(root.to_path_buf()));
    }

    let meta_path = root.join("project.json");
    let file = File::open(&meta_path)?;
    let metadata: ProjectMetadata = serde_json::from_reader(file)?;

    let data = ProjectData {
        collars: read_csv_dir::<CollarRecord>(&root.join(COLLAR_DIR))?,
        surveys: read_csv_dir::<SurveyRecord>(&root.join(SURVEY_DIR))?,
        assays: read_csv_dir::<AssayInterval>(&root.join(ASSAY_DIR))?,
        lithologies: read_csv_dir::<LithologyInterval>(&root.join(LITHO_DIR))?,
    };

    let tree = build_project_tree(root)?;

    Ok(Project {
        root: root.to_path_buf(),
        metadata,
        data,
        tree,
    })
}

pub fn create_project(target: impl AsRef<Path>, metadata: ProjectMetadata) -> Result<Project> {
    let target = target.as_ref();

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

    for dir in [COLLAR_DIR, SURVEY_DIR, ASSAY_DIR, LITHO_DIR] {
        fs::create_dir_all(target.join(dir))?;
    }

    let meta_path = target.join("project.json");
    let meta_file = File::create(meta_path)?;
    serde_json::to_writer_pretty(meta_file, &metadata)?;

    load_project(target)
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
        let file_type = fs::metadata(path)?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        if file_type.is_dir() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    fn write_csv(path: &Path, content: &str) {
        let mut file = File::create(path).expect("create csv");
        file.write_all(content.as_bytes()).expect("write csv");
    }

    #[test]
    fn load_project_reads_csv_data() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("demo_project");
        fs::create_dir_all(root.join(COLLAR_DIR)).unwrap();
        fs::create_dir_all(root.join(SURVEY_DIR)).unwrap();
        fs::create_dir_all(root.join(ASSAY_DIR)).unwrap();
        fs::create_dir_all(root.join(LITHO_DIR)).unwrap();

        let metadata = ProjectMetadata {
            name: "Demo".into(),
            epsg: 32632,
            units: "m".into(),
        };

        let meta_file = File::create(root.join("project.json")).unwrap();
        serde_json::to_writer(meta_file, &metadata).unwrap();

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
    fn create_project_builds_structure() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("new_project");

        let metadata = ProjectMetadata {
            name: "New Project".into(),
            epsg: 32632,
            units: "m".into(),
        };

        let project = create_project(&root, metadata.clone()).expect("create project");

        assert!(root.join(COLLAR_DIR).exists());
        assert!(root.join(SURVEY_DIR).exists());
        assert!(root.join(ASSAY_DIR).exists());
        assert!(root.join(LITHO_DIR).exists());

        assert_eq!(project.metadata.name, metadata.name);
        assert!(project.data.collars.is_empty());
    }
}
