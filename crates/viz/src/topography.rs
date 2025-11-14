use bevy::prelude::*;
use bevy::render::alpha::AlphaMode;
use bevy::render::render_asset::RenderAssetUsages;
use bevy::render::render_resource::Face;
use freefrog_io::TopographyData;

pub fn spawn_topography(
    commands: &mut Commands,
    parent: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    topography: &TopographyData,
    color: Color,
    visible: bool,
    texture_handle: Option<Handle<Image>>,
    use_color_gradient: bool,
) -> Option<(Entity, Handle<StandardMaterial>)> {
    let mesh = build_mesh(topography, use_color_gradient);
    let mesh_handle = meshes.add(mesh);

    let mut material = StandardMaterial {
        base_color: color,
        base_color_texture: texture_handle,
        alpha_mode: {
            let alpha = color.to_srgba().alpha;
            if alpha < 0.999 {
                AlphaMode::Blend
            } else {
                AlphaMode::Opaque
            }
        },
        perceptual_roughness: 0.9,
        metallic: 0.0,
        reflectance: 0.05,
        ..default()
    };
    material.cull_mode = Some(Face::Back);
    let material_handle = materials.add(material);

    let translation = Vec3::new(
        topography.origin[0] as f32,
        topography.origin[1] as f32,
        topography.origin[2] as f32,
    );

    let mut spawned = None;
    commands.entity(parent).with_children(|parent| {
        let entity = parent
            .spawn((
                Name::new("Topography"),
                PbrBundle {
                    mesh: mesh_handle.clone(),
                    material: material_handle.clone(),
                    transform: Transform::from_translation(translation),
                    visibility: if visible {
                        Visibility::Visible
                    } else {
                        Visibility::Hidden
                    },
                    ..default()
                },
            ))
            .id();
        spawned = Some(entity);
    });

    spawned.map(|entity| (entity, material_handle))
}

fn build_mesh(topography: &TopographyData, use_color_gradient: bool) -> Mesh {
    let width = topography.grid_size[0];
    let height = topography.grid_size[1];
    let resolution = topography.resolution;

    let mut positions = Vec::with_capacity(width * height);
    let mut normals = vec![Vec3::ZERO; width * height];
    let mut uvs = Vec::with_capacity(width * height);
    let mut colors = Vec::with_capacity(width * height);
    let mut indices = Vec::<u32>::new();
    let mut valid = vec![false; width * height];

    let min_height = topography.min_height as f32;
    let max_height = topography.max_height as f32;
    let span = (max_height - min_height).max(f32::EPSILON);

    for y in 0..height {
        for x in 0..width {
            let idx = y * width + x;
            let height_value = topography.heights[idx];
            let x_pos = x as f32 * resolution;
            let z_pos = y as f32 * resolution;
            let y_pos = if height_value.is_finite() {
                valid[idx] = true;
                height_value
            } else {
                0.0
            };
            positions.push([x_pos, y_pos, z_pos]);
            uvs.push([
                x as f32 / (width as f32 - 1.0),
                y as f32 / (height as f32 - 1.0),
            ]);
            let color = if use_color_gradient {
                let absolute_height = if height_value.is_finite() {
                    topography.origin[1] as f32 + height_value
                } else {
                    topography.origin[1] as f32
                };
                let t = ((absolute_height - min_height) / span).clamp(0.0, 1.0);
                gradient_color(t)
            } else {
                // White color when gradient is disabled
                [1.0, 1.0, 1.0, 1.0]
            };
            colors.push(color);
        }
    }

    for y in 0..(height - 1) {
        for x in 0..(width - 1) {
            let idx00 = (y * width + x) as u32;
            let idx10 = (y * width + (x + 1)) as u32;
            let idx01 = ((y + 1) * width + x) as u32;
            let idx11 = ((y + 1) * width + (x + 1)) as u32;

            if valid[idx00 as usize] && valid[idx10 as usize] && valid[idx11 as usize] {
                push_triangle(idx00, idx11, idx10, &mut indices, &mut normals, &positions);
            }
            if valid[idx00 as usize] && valid[idx11 as usize] && valid[idx01 as usize] {
                push_triangle(idx00, idx01, idx11, &mut indices, &mut normals, &positions);
            }
        }
    }

    for normal in normals.iter_mut() {
        if normal.length_squared() > f32::EPSILON {
            *normal = normal.normalize();
        } else {
            *normal = Vec3::Y;
        }
    }

    let mut mesh = Mesh::new(
        bevy::render::mesh::PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        normals
            .into_iter()
            .map(|n| [n.x, n.y, n.z])
            .collect::<Vec<_>>(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(bevy::render::mesh::Indices::U32(indices));
    mesh
}

fn push_triangle(
    a: u32,
    b: u32,
    c: u32,
    indices: &mut Vec<u32>,
    normals: &mut [Vec3],
    positions: &[[f32; 3]],
) {
    indices.extend_from_slice(&[a, b, c]);
    let pa = Vec3::from_array(positions[a as usize]);
    let pb = Vec3::from_array(positions[b as usize]);
    let pc = Vec3::from_array(positions[c as usize]);
    let normal = (pb - pa).cross(pc - pa);
    if normal.length_squared() > f32::EPSILON {
        normals[a as usize] += normal;
        normals[b as usize] += normal;
        normals[c as usize] += normal;
    }
}

fn gradient_color(t: f32) -> [f32; 4] {
    let stops = [
        (0.0, Color::srgb(0.0, 0.2, 0.5)),
        (0.25, Color::srgb(0.0, 0.4, 0.1)),
        (0.5, Color::srgb(0.6, 0.6, 0.0)),
        (0.75, Color::srgb(0.6, 0.3, 0.05)),
        (1.0, Color::srgb(0.95, 0.95, 0.95)),
    ];

    for window in stops.windows(2) {
        let (start_t, start_color) = window[0];
        let (end_t, end_color) = window[1];
        if t <= end_t {
            let span = end_t - start_t;
            let factor = if span.abs() < f32::EPSILON {
                0.0
            } else {
                ((t - start_t) / span).clamp(0.0, 1.0)
            };
            return mix_color(start_color, end_color, factor);
        }
    }

    let last = stops.last().unwrap().1.to_srgba();
    [last.red, last.green, last.blue, last.alpha]
}

fn mix_color(start: Color, end: Color, t: f32) -> [f32; 4] {
    let a = start.to_srgba();
    let b = end.to_srgba();
    let lerp = |s: f32, e: f32| s + (e - s) * t;
    [
        lerp(a.red, b.red),
        lerp(a.green, b.green),
        lerp(a.blue, b.blue),
        lerp(a.alpha, b.alpha),
    ]
}
