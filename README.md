# FreeFrog GEO

FreeFrog GEO is an open-source, code-first 3D drilling planning and geological modeling toolkit built with Rust and Bevy. The project targets geologists, engineers, researchers, and developers who need transparent, scriptable workflows for quickly visualising boreholes, planning new drilling campaigns, and prototyping implicit geological models.

## Goals
- Import exploration datasets from CSV (COLLAR, SURVEY, ASSAY, LITHO) plus project metadata.
- Visualise boreholes in 3D with assay-driven colouring, camera controls, and lighting.
- Build arbitrary cross-sections and fence diagrams to inspect subsurface geometry.
- Plan new drill holes with collision/distance checks against existing infrastructure.
- Generate implicit models via RBF scalar fields, extract iso-surfaces, and render them with PBR materials.
- Export visualisations and models to open formats such as PNG, JSON, and (v0.1+) GLTF/GLB.

## Technology Stack
- **Engine**: [Bevy](https://bevyengine.org/) ECS/game engine (Rust)
- **UI**: [bevy_egui](https://github.com/mvlabat/bevy_egui)
- **Data I/O**: `serde`, `csv`
- **Spatial**: `rstar`/`kiddo`, `parry3d`
- **Implicit Modeling**: RBF, voxel grids, marching cubes

## Licensing
This project is dual-licensed under either:

- MIT License (`LICENSE-MIT`)
- Apache License, Version 2.0 (`LICENSE-APACHE`)

You may choose the license that best fits your needs.

## Workspace Layout
```
FreeFrog GEO/
├── Cargo.toml           # Workspace manifest & shared dependencies
├── README.md            # Project overview
├── LICENSE-APACHE       # Apache-2.0 license text
├── LICENSE-MIT          # MIT license text
├── app/                 # Bevy application crate (binary entrypoint)
├── crates/              # Feature-focused workspace crates
│   ├── geodata/
│   ├── io/
│   ├── modeling/
│   ├── ui/
│   └── viz/
├── shared/              # Shared utilities and core types
├── assets/              # Runtime assets (materials, shaders, icons)
└── data/                # Example projects and sample datasets
```

## Getting Started
1. Install Rust (stable) and system dependencies for Bevy (Vulkan/Metal/DirectX capable GPU).
2. Clone this repository and navigate into the workspace.
3. Run `cargo run -p freefrog_app` to launch the development build (placeholder until implementation).

Detailed setup instructions and module documentation will be added as the implementation progresses.

## SRTM Topography Pipeline
- During project creation FreeFrog GEO downloads the SRTM 1 arc-second tiles covering the licence polygon, clips the DEM to the licence footprint, and generates a 10 m resolution mesh that is added to the 3D workspace.
- Provide NASA Earthdata credentials via the `EARTHDATA_USERNAME` and `EARTHDATA_PASSWORD` environment variables to access the official distribution; if authentication fails, the downloader automatically falls back to the open AWS S3 mirror.
- Progress is streamed into the in-app console while the project is being created, so you can follow download and processing steps before the workspace opens.