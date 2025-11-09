use bevy::prelude::*;
use bevy::render::render_asset::RenderAssetUsages;
use freefrog_io::TopographyData;

pub fn spawn_topography(
    commands: &mut Commands,
    parent: Entity,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    topography: &TopographyData,
) -> Option<Entity> {
    let mesh = build_mesh(topography);
    let mesh_handle = meshes.add(mesh);

    let material_handle = materials.add(StandardMaterial {
        base_color: Color::srgb(0.45, 0.38, 0.32),
        perceptual_roughness: 0.9,
        metallic: 0.0,
        reflectance: 0.05,
        ..default()
    });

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
                    ..default()
                },
            ))
            .id();
        spawned = Some(entity);
    });

    spawned
}

fn build_mesh(topography: &TopographyData) -> Mesh {
    let width = topography.grid_size[0];
    let height = topography.grid_size[1];
    let resolution = topography.resolution;

    let mut positions = Vec::with_capacity(width * height);
    let mut normals = vec![Vec3::ZERO; width * height];
    let mut uvs = Vec::with_capacity(width * height);
    let mut indices = Vec::<u32>::new();
    let mut valid = vec![false; width * height];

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
        }
    }

    for y in 0..(height - 1) {
        for x in 0..(width - 1) {
            let idx00 = (y * width + x) as u32;
            let idx10 = (y * width + (x + 1)) as u32;
            let idx01 = ((y + 1) * width + x) as u32;
            let idx11 = ((y + 1) * width + (x + 1)) as u32;

            if valid[idx00 as usize] && valid[idx10 as usize] && valid[idx11 as usize] {
                push_triangle(idx00, idx10, idx11, &mut indices, &mut normals, &positions);
            }
            if valid[idx00 as usize] && valid[idx11 as usize] && valid[idx01 as usize] {
                push_triangle(idx00, idx11, idx01, &mut indices, &mut normals, &positions);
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
