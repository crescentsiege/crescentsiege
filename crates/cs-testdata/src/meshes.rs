//! Synthetic mesh assets covering MESH-005 attribute combinations, u16/u32 indices,
//! quantised and meshopt-compressed variants, progressive meshes with LOD tables,
//! a material scene covering every `CS_material` field, standalone collision meshes,
//! and plug/cloak support meshes.

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_COLLISION, CS_MATERIAL, CS_PROGRESSIVE_MESH, ElementType, GlbBuilder,
    Material as GltfMaterial, Mesh, Node, Primitive, Scene,
};
use cs_formats::mesh::collision::{self, CollisionKind};
use cs_formats::mesh::{
    self, Address, AlphaSource, AlphaTest, Blend, BlendFactor, CS_NORMAL_SCALE, ColourOp, Comparison, Filter,
    LodEntry, Material, MipFilter, SecondStage, SortGroup, Step, Texture2Mode, Texture2Uv, TextureSource,
    lod_to_words, steps_to_words,
};

use crate::error::Error;
use crate::textures::GeneratedFile;

/// Generates all synthetic mesh assets (excluding shapes, handled by `crate::shapes`).
pub(crate) fn generate_all() -> Result<Vec<GeneratedFile>, Error> {
    Ok(vec![
        // 1. MESH-005 attribute combinations + MESH-007 unindexed/u16/u32.
        mesh_pos_only_unindexed("meshes/attrs_pos_only.glb")?,
        mesh_pos_norm_uv0("meshes/attrs_pos_norm_uv0.glb")?,
        mesh_uv1_and_colors("meshes/attrs_uv1_color.glb")?,
        mesh_normal_scale("meshes/attrs_normal_scale.glb")?,
        mesh_all_attributes("meshes/attrs_all.glb")?,
        // 2. Explicit u16 and u32 index variants.
        mesh_indexed_box("meshes/indices_u16.glb", false)?,
        mesh_indexed_box("meshes/indices_u32.glb", true)?,
        // 3. Quantised (KHR_mesh_quantization) and meshopt-compressed (EXT_meshopt_compression) variants.
        mesh_variant("meshes/variant_quantized.glb", true, false)?,
        mesh_variant("meshes/variant_meshopt.glb", false, true)?,
        mesh_variant("meshes/variant_quantized_meshopt.glb", true, true)?,
        // 4. Progressive mesh with LOD table (MESH-010..016).
        mesh_progressive("meshes/progressive.glb")?,
        // 5. Material scene covering every CS_material field and enum variant (MESH-020..023).
        mesh_material_scene("meshes/material_scene.glb")?,
        // 6. Standalone collision mesh with both solid and climb kinds (MESH-030).
        mesh_collision_standalone("meshes/collision_standalone.glb")?,
        // 7. Support meshes referenced by the character's weapon plug and cloaks.
        mesh_plug_blade("meshes/plug_blade.glb")?,
        mesh_plug_glow("meshes/plug_blade_glow.glb")?,
        mesh_cloak_grid("meshes/cloak_grid.glb", 5, 4)?,
    ])
}

pub(crate) fn gltf_material(name: &str, mat: &Material) -> GltfMaterial {
    let mut m = GltfMaterial::default();
    m.name = Some(name.to_owned());
    m.extensions.insert(CS_MATERIAL.to_owned(), mat.to_json());
    m
}

pub(crate) fn gltf_mesh(name: &str, primitives: Vec<Primitive>) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.name = Some(name.to_owned());
    mesh.primitives = primitives;
    mesh
}

pub(crate) fn gltf_scene(name: &str, nodes: Vec<u32>) -> Scene {
    let mut scene = Scene::default();
    scene.name = Some(name.to_owned());
    scene.nodes = nodes;
    scene
}

fn finish_mesh(id: &str, builder: GlbBuilder) -> Result<GeneratedFile, Error> {
    let bytes = builder.finish().map_err(|source| Error::Gltf {
        asset_id: id.to_owned(),
        source,
    })?;
    mesh::validate(&bytes).map_err(|source| Error::Mesh {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

fn add_attr(id: &str, b: &mut GlbBuilder, spec: AccessorSpec) -> Result<u32, Error> {
    b.add_accessor(spec).map_err(|source| Error::Gltf {
        asset_id: id.to_owned(),
        source,
    })
}

fn quad_positions(x0: f32, y0: f32, z: f32, w: f32, h: f32) -> Vec<f32> {
    vec![
        x0,
        y0,
        z, // 0: bottom-left
        x0 + w,
        y0,
        z, // 1: bottom-right
        x0 + w,
        y0 + h,
        z, // 2: top-right
        x0,
        y0 + h,
        z, // 3: top-left
    ]
}

fn quad_normals() -> Vec<f32> {
    vec![
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
    ]
}

fn quad_uvs() -> Vec<f32> {
    vec![
        0.0, 1.0, //
        1.0, 1.0, //
        1.0, 0.0, //
        0.0, 0.0, //
    ]
}

/// POSITION only, unindexed triangle list (MESH-005, MESH-007).
fn mesh_pos_only_unindexed(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.5, 0.0, 0.0, //
                0.5, 0.0, 0.0, //
                0.0, 1.0, 0.0, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;

    let mut mat = Material::default();
    mat.lit = false;
    mat.diffuse = [0.9, 0.7, 0.2, 1.0];
    mat.colour_op = ColourOp::Diffuse;

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("unlit_gold", &mat));
    doc.meshes.push(gltf_mesh("pos_only_tri", vec![prim]));
    let mut node = Node::default();
    node.name = Some("pos_only".into());
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// POSITION + NORMAL + TEXCOORD_0 with u16 indices.
fn mesh_pos_norm_uv0(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(-0.5, 0.0, 0.0, 1.0, 1.0)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_normals()), ElementType::Vec3).vertex(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/rgba8_mips.ktx2".into());

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("NORMAL".into(), norm);
    prim.attributes.insert("TEXCOORD_0".into(), uv0);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("standard_textured", &mat));
    doc.meshes.push(gltf_mesh("quad_pos_norm_uv0", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// POSITION + NORMAL + TEXCOORD_0 + TEXCOORD_1 + COLOR_0 (both VEC4 and VEC3 primitives).
fn mesh_uv1_and_colors(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(-1.1, 0.0, 0.0, 1.0, 1.0)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let pos1 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(0.1, 0.0, 0.0, 1.0, 1.0)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_normals()), ElementType::Vec3).vertex(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let uv1 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![0.0, 2.0, 2.0, 2.0, 2.0, 0.0, 0.0, 0.0]),
            ElementType::Vec2,
        )
        .vertex(),
    )?;
    let color_rgba = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                1.0, 0.2, 0.2, 1.0, //
                0.2, 1.0, 0.2, 0.8, //
                0.2, 0.2, 1.0, 0.6, //
                1.0, 1.0, 0.2, 0.9, //
            ]),
            ElementType::Vec4,
        )
        .vertex(),
    )?;
    let color_rgb = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                1.0, 0.5, 0.2, //
                0.2, 0.8, 1.0, //
                0.8, 0.2, 1.0, //
                0.5, 1.0, 0.5, //
            ]),
            ElementType::Vec3,
        )
        .vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc1_rgb_mips.ktx2".into());
    mat.texture2 = Some(SecondStage {
        texture: "textures/bc3_mips.ktx2".into(),
        mode: Texture2Mode::Modulate2x,
        uv: Texture2Uv::Uv1,
    });
    mat.alpha_source = AlphaSource::VertexTimesTexture;

    let mut p0 = Primitive::default();
    p0.attributes.insert("POSITION".into(), pos0);
    p0.attributes.insert("NORMAL".into(), norm);
    p0.attributes.insert("TEXCOORD_0".into(), uv0);
    p0.attributes.insert("TEXCOORD_1".into(), uv1);
    p0.attributes.insert("COLOR_0".into(), color_rgba);
    p0.indices = Some(idx);
    p0.material = Some(0);

    let mut p1 = Primitive::default();
    p1.attributes.insert("POSITION".into(), pos1);
    p1.attributes.insert("NORMAL".into(), norm);
    p1.attributes.insert("TEXCOORD_0".into(), uv0);
    p1.attributes.insert("TEXCOORD_1".into(), uv1);
    p1.attributes.insert("COLOR_0".into(), color_rgb);
    p1.indices = Some(idx);
    p1.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("two_stage_vertex_color", &mat));
    doc.meshes.push(gltf_mesh("uv1_and_colors", vec![p0, p1]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// POSITION + NORMAL + _CS_NORMAL_SCALE (MESH-006 / T-MESH-03) + TEXCOORD_0.
fn mesh_normal_scale(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(-0.5, 0.0, 0.0, 1.0, 1.0)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_normals()), ElementType::Vec3).vertex(),
    )?;
    let nscale = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(vec![0.5, 0.5, 1.5, 1.5]), ElementType::Scalar).vertex(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.diffuse = [0.85, 0.85, 0.9, 1.0];
    mat.texture = TextureSource::Single("textures/bc7_mips.ktx2".into());

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("NORMAL".into(), norm);
    prim.attributes.insert(CS_NORMAL_SCALE.into(), nscale);
    prim.attributes.insert("TEXCOORD_0".into(), uv0);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("normal_scale_mat", &mat));
    doc.meshes.push(gltf_mesh("normal_scale_quad", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Every MESH-005 attribute together: POSITION, NORMAL, _CS_NORMAL_SCALE, TEXCOORD_0, TEXCOORD_1,
/// COLOR_0, JOINTS_0, WEIGHTS_0.
fn mesh_all_attributes(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(-0.5, 0.0, 0.0, 1.0, 1.0)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_normals()), ElementType::Vec3).vertex(),
    )?;
    let nscale = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(vec![1.0, 0.75, 0.75, 1.0]), ElementType::Scalar).vertex(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let uv1 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let color = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                1.0, 1.0, 1.0, 1.0, //
                0.9, 0.9, 1.0, 1.0, //
                0.8, 0.9, 1.0, 1.0, //
                1.0, 0.9, 0.9, 1.0, //
            ]),
            ElementType::Vec4,
        )
        .vertex(),
    )?;
    let joints = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::U8(vec![
                0, 1, 0, 0, //
                0, 1, 0, 0, //
                1, 0, 0, 0, //
                1, 0, 0, 0, //
            ]),
            ElementType::Vec4,
        )
        .vertex(),
    )?;
    let weights = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                0.7, 0.3, 0.0, 0.0, //
                0.7, 0.3, 0.0, 0.0, //
                0.6, 0.4, 0.0, 0.0, //
                0.6, 0.4, 0.0, 0.0, //
            ]),
            ElementType::Vec4,
        )
        .vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/etc1s_rgb_mips.ktx2".into());

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("NORMAL".into(), norm);
    prim.attributes.insert(CS_NORMAL_SCALE.into(), nscale);
    prim.attributes.insert("TEXCOORD_0".into(), uv0);
    prim.attributes.insert("TEXCOORD_1".into(), uv1);
    prim.attributes.insert("COLOR_0".into(), color);
    prim.attributes.insert("JOINTS_0".into(), joints);
    prim.attributes.insert("WEIGHTS_0".into(), weights);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("all_attrs_mat", &mat));
    doc.meshes.push(gltf_mesh("all_mesh005_attrs", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Unit box geometry (24 vertices, 36 indices) with either u16 or u32 indices.
fn box_geometry(half: f32) -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<u16>) {
    let h = half;
    let faces: [([[f32; 3]; 4], [f32; 3]); 6] = [
        // +Z front
        ([[-h, -h, h], [h, -h, h], [h, h, h], [-h, h, h]], [0.0, 0.0, 1.0]),
        // -Z back
        (
            [[h, -h, -h], [-h, -h, -h], [-h, h, -h], [h, h, -h]],
            [0.0, 0.0, -1.0],
        ),
        // +X right
        ([[h, -h, h], [h, -h, -h], [h, h, -h], [h, h, h]], [1.0, 0.0, 0.0]),
        // -X left
        (
            [[-h, -h, -h], [-h, -h, h], [-h, h, h], [-h, h, -h]],
            [-1.0, 0.0, 0.0],
        ),
        // +Y top
        ([[-h, h, h], [h, h, h], [h, h, -h], [-h, h, -h]], [0.0, 1.0, 0.0]),
        // -Y bottom
        (
            [[-h, -h, -h], [h, -h, -h], [h, -h, h], [-h, -h, h]],
            [0.0, -1.0, 0.0],
        ),
    ];
    let uvs = [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mut pos = Vec::with_capacity(24 * 3);
    let mut norm = Vec::with_capacity(24 * 3);
    let mut uv = Vec::with_capacity(24 * 2);
    let mut idx = Vec::with_capacity(36);
    for (f, (corners, n)) in faces.into_iter().enumerate() {
        let base = (f * 4) as u16;
        for (c, t) in corners.into_iter().zip(uvs) {
            pos.extend_from_slice(&c);
            norm.extend_from_slice(&n);
            uv.extend_from_slice(&t);
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (pos, norm, uv, idx)
}

fn mesh_indexed_box(id: &str, u32_indices: bool) -> Result<GeneratedFile, Error> {
    let (pos_data, norm_data, uv_data, idx_u16) = box_geometry(0.5);
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(pos_data), ElementType::Vec3)
            .vertex()
            .bounds(),
    )?;
    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(norm_data), ElementType::Vec3).vertex(),
    )?;
    let uv = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(uv_data), ElementType::Vec2).vertex(),
    )?;
    let idx = if u32_indices {
        let idx_u32: Vec<u32> = idx_u16.into_iter().map(u32::from).collect();
        add_attr(
            id,
            &mut b,
            AccessorSpec::new(AccessorData::U32(idx_u32), ElementType::Scalar).index(),
        )?
    } else {
        add_attr(
            id,
            &mut b,
            AccessorSpec::new(AccessorData::U16(idx_u16), ElementType::Scalar).index(),
        )?
    };

    let mut mat = Material::default();
    mat.texture = TextureSource::Single(if u32_indices {
        "textures/uastc_rgb_mips.ktx2".into()
    } else {
        "textures/bc1_rgb_mips.ktx2".into()
    });

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("NORMAL".into(), norm);
    prim.attributes.insert("TEXCOORD_0".into(), uv);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("box_mat", &mat));
    doc.meshes.push(gltf_mesh(
        if u32_indices { "box_u32" } else { "box_u16" },
        vec![prim],
    ));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Quantised (`KHR_mesh_quantization`) and/or meshopt-compressed (`EXT_meshopt_compression`) box.
fn mesh_variant(id: &str, quantized: bool, meshopt: bool) -> Result<GeneratedFile, Error> {
    let (pos_f32, norm_f32, uv_f32, idx_u16) = box_geometry(0.5);
    let mut b = GlbBuilder::new();

    let mut pos_spec = if quantized {
        let q: Vec<i16> = pos_f32
            .into_iter()
            .map(|v| (v * f32::from(i16::MAX)).round() as i16)
            .collect();
        AccessorSpec::new(AccessorData::I16(q), ElementType::Vec3)
            .vertex()
            .normalized()
            .bounds()
    } else {
        AccessorSpec::new(AccessorData::F32(pos_f32), ElementType::Vec3)
            .vertex()
            .bounds()
    };
    let mut norm_spec = if quantized {
        let q: Vec<i8> = norm_f32
            .into_iter()
            .map(|v| (v * f32::from(i8::MAX)).round() as i8)
            .collect();
        AccessorSpec::new(AccessorData::I8(q), ElementType::Vec3)
            .vertex()
            .normalized()
    } else {
        AccessorSpec::new(AccessorData::F32(norm_f32), ElementType::Vec3).vertex()
    };
    let mut uv_spec = if quantized {
        let q: Vec<u16> = uv_f32
            .into_iter()
            .map(|v| (v * f32::from(u16::MAX)).round() as u16)
            .collect();
        AccessorSpec::new(AccessorData::U16(q), ElementType::Vec2)
            .vertex()
            .normalized()
    } else {
        AccessorSpec::new(AccessorData::F32(uv_f32), ElementType::Vec2).vertex()
    };
    let mut idx_spec = AccessorSpec::new(AccessorData::U16(idx_u16), ElementType::Scalar).index();

    if meshopt {
        pos_spec = pos_spec.meshopt(MeshoptMode::Attributes, MeshoptFilter::None);
        norm_spec = norm_spec.meshopt(MeshoptMode::Attributes, MeshoptFilter::None);
        uv_spec = uv_spec.meshopt(MeshoptMode::Attributes, MeshoptFilter::None);
        idx_spec = idx_spec.meshopt(MeshoptMode::Triangles, MeshoptFilter::None);
    }

    let pos = add_attr(id, &mut b, pos_spec)?;
    let norm = add_attr(id, &mut b, norm_spec)?;
    let uv = add_attr(id, &mut b, uv_spec)?;
    let idx = add_attr(id, &mut b, idx_spec)?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc7_mips.ktx2".into());

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("NORMAL".into(), norm);
    prim.attributes.insert("TEXCOORD_0".into(), uv);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("variant_mat", &mat));
    doc.meshes.push(gltf_mesh("variant_box", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Progressive mesh with 6 vertices, 4 triangles, 3 refinement steps (including a `must_continue`
/// chain), positions array, and a 4-entry LOD table (MESH-010..016).
pub(crate) fn build_progressive_primitive(
    id: &str,
    b: &mut GlbBuilder,
    material: u32,
) -> Result<Primitive, Error> {
    let positions = vec![
        -1.0, 0.0, 0.0, // v0
        1.0, 0.0, 0.0, // v1
        0.0, 1.0, 0.0, // v2
        0.0, 0.4, 0.2, // v3 (step 0)
        -0.5, 0.6, 0.15, // v4 (step 1, must_continue)
        0.5, 0.6, 0.15, // v5 (step 2)
    ];
    let normals = vec![
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
    ];
    let uvs = vec![
        0.0, 1.0, //
        1.0, 1.0, //
        0.5, 0.0, //
        0.5, 0.6, //
        0.25, 0.4, //
        0.75, 0.4, //
    ];
    // Lowest-detail stored index array (min_vertices = 3, min_indices = 3).
    // Step 0: I 3->6, V 3->4, rewrites pos [2, 3] -> 3 (collapse_target = 2).
    // Step 1: I 6->9, V 4->5, rewrites pos [8] -> 4 (collapse_target = 0, must_continue = true).
    // Step 2: I 9->12, V 5->6, rewrites pos [10] -> 5 (collapse_target = 1).
    let stored_indices: Vec<u16> = vec![
        0, 1, 2, // tri 0 (active at min detail)
        2, 1, 2, // tri 1 (becomes [3, 1, 2] at step 0)
        0, 3, 0, // tri 2 (becomes [0, 3, 4] at step 1)
        3, 1, 2, // tri 3 (becomes [3, 5, 2] at step 2)
    ];
    let steps = [
        Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 0,
            positions_count: 2,
            collapse_target: 2,
            must_continue: false,
        },
        Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 2,
            positions_count: 1,
            collapse_target: 0,
            must_continue: true,
        },
        Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 3,
            positions_count: 1,
            collapse_target: 1,
            must_continue: false,
        },
    ];
    let pos_rewrites: Vec<u32> = vec![2, 3, 8, 10];
    let lod_entries = [
        LodEntry {
            distance_value: 1.0,
            vertex_count: 6,
        },
        LodEntry {
            distance_value: 4.0,
            vertex_count: 5,
        },
        LodEntry {
            distance_value: 10.0,
            vertex_count: 4,
        },
        LodEntry {
            distance_value: 25.0,
            vertex_count: 3,
        },
    ];

    let pos_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
            .vertex()
            .bounds(),
    )?;
    let norm_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::F32(normals), ElementType::Vec3).vertex(),
    )?;
    let uv_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::F32(uvs), ElementType::Vec2).vertex(),
    )?;
    let idx_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::U16(stored_indices), ElementType::Scalar).index(),
    )?;
    let steps_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::U32(steps_to_words(&steps)), ElementType::Scalar),
    )?;
    let pos_rw_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::U32(pos_rewrites), ElementType::Scalar),
    )?;
    let lod_acc = add_attr(
        id,
        b,
        AccessorSpec::new(AccessorData::U32(lod_to_words(&lod_entries)), ElementType::Scalar),
    )?;

    let pm_ext = Value::Object(Object::from([
        ("min_vertices".into(), Value::uint(3)),
        ("min_indices".into(), Value::uint(3)),
        ("steps".into(), Value::uint(u64::from(steps_acc))),
        ("positions".into(), Value::uint(u64::from(pos_rw_acc))),
        ("lod".into(), Value::uint(u64::from(lod_acc))),
    ]));

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos_acc);
    prim.attributes.insert("NORMAL".into(), norm_acc);
    prim.attributes.insert("TEXCOORD_0".into(), uv_acc);
    prim.indices = Some(idx_acc);
    prim.material = Some(material);
    prim.extensions.insert(CS_PROGRESSIVE_MESH.into(), pm_ext);
    Ok(prim)
}

fn mesh_progressive(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let prim = build_progressive_primitive(id, &mut b, 0)?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc3_mips.ktx2".into());
    mat.two_sided = true;

    let doc = b.document_mut();
    doc.materials.push(gltf_material("progressive_mat", &mat));
    doc.meshes.push(gltf_mesh("progressive_shield", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Material scene covering EVERY `CS_material` field and enum variant across a clean grid of quads.
fn mesh_material_scene(id: &str) -> Result<GeneratedFile, Error> {
    let materials = build_material_catalogue();
    let mut b = GlbBuilder::new();

    let norm = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_normals()), ElementType::Vec3).vertex(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let uv1 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![0.0, 1.5, 1.5, 1.5, 1.5, 0.0, 0.0, 0.0]),
            ElementType::Vec2,
        )
        .vertex(),
    )?;
    let color = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                1.0, 0.8, 0.8, 1.0, //
                0.8, 1.0, 0.8, 0.75, //
                0.8, 0.8, 1.0, 0.5, //
                1.0, 1.0, 0.8, 0.9, //
            ]),
            ElementType::Vec4,
        )
        .vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let cols = 4usize;
    let mut scene_nodes = Vec::with_capacity(materials.len());

    for (i, (name, mat)) in materials.into_iter().enumerate() {
        let col = (i % cols) as f32;
        let row = (i / cols) as f32;
        let x0 = col * 1.25;
        let y0 = row * 1.25;
        let pos = add_attr(
            id,
            &mut b,
            AccessorSpec::new(
                AccessorData::F32(quad_positions(x0, y0, 0.0, 1.0, 1.0)),
                ElementType::Vec3,
            )
            .vertex()
            .bounds(),
        )?;

        let mut prim = Primitive::default();
        prim.attributes.insert("POSITION".into(), pos);
        prim.attributes.insert("NORMAL".into(), norm);
        prim.attributes.insert("TEXCOORD_0".into(), uv0);
        prim.attributes.insert("TEXCOORD_1".into(), uv1);
        prim.attributes.insert("COLOR_0".into(), color);
        prim.indices = Some(idx);
        prim.material = Some(i as u32);

        let doc = b.document_mut();
        doc.materials.push(gltf_material(name, &mat));
        doc.meshes.push(gltf_mesh(name, vec![prim]));
        let mut node = Node::default();
        node.name = Some(name.to_owned());
        node.mesh = Some(i as u32);
        doc.nodes.push(node);
        scene_nodes.push(i as u32);
    }

    let doc = b.document_mut();
    doc.scenes.push(gltf_scene("material_scene", scene_nodes));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

fn build_material_catalogue() -> Vec<(&'static str, Material)> {
    // 0: Full lighting colours + specular + profile defaults left unset.
    let mut m0 = Material::default();
    m0.diffuse = [0.85, 0.75, 0.65, 1.0];
    m0.ambient = [0.35, 0.4, 0.45, 1.0];
    m0.specular = [1.0, 0.9, 0.7, 1.0];
    m0.emissive = [0.05, 0.08, 0.12, 1.0];
    m0.specular_power = 24.0;
    m0.texture = TextureSource::Single("textures/rgba8_mips.ktx2".into());

    // 1: Unlit, colour_op = texture, alpha_test = greater 0.5, point filter, mip none, clamp.
    let mut m1 = Material::default();
    m1.lit = false;
    m1.texture = TextureSource::Single("textures/bc1_rgba_nomips.ktx2".into());
    m1.colour_op = ColourOp::Texture;
    m1.alpha_source = AlphaSource::Texture;
    m1.alpha_test = Some(AlphaTest::Compare(Comparison::Greater, 0.5));
    m1.two_sided = true;
    m1.fog = false;
    m1.filter = Some(Filter::Point);
    m1.mip_filter = Some(MipFilter::None);
    m1.lod_bias = Some(-1.0);
    m1.address = Some(Address::Clamp);

    // 2: Texture sequence (.cstexseq), colour_op = diffuse, alpha_source = vertex, alpha_test = none.
    let mut m2 = Material::default();
    m2.texture = TextureSource::Single("textures/anim_loop.cstexseq".into());
    m2.colour_op = ColourOp::Diffuse;
    m2.alpha_source = AlphaSource::Vertex;
    m2.alpha_test = Some(AlphaTest::Disabled);
    m2.filter = Some(Filter::Linear);
    m2.mip_filter = Some(MipFilter::Linear);
    m2.lod_bias = Some(0.5);
    m2.address = Some(Address::Wrap);

    // 3: Inline texture_frames with empty entry + texture_fps, second stage modulate + uv0.
    let mut m3 = Material::default();
    m3.texture = TextureSource::Frames {
        fps: 4.0,
        frames: vec![
            Some("textures/seq_frame_0.ktx2".into()),
            None,
            Some("textures/seq_frame_2.ktx2".into()),
        ],
    };
    m3.texture2 = Some(SecondStage {
        texture: "textures/bc3_mips.ktx2".into(),
        mode: Texture2Mode::Modulate,
        uv: Texture2Uv::Uv0,
    });
    m3.mip_filter = Some(MipFilter::Point);
    m3.address = Some(Address::Mirror);

    // 4: Second stage modulate2x + uv1, alpha blend (src_alpha, inv_src_alpha), sort_group = first.
    let mut m4 = Material::default();
    m4.colour_op = ColourOp::Modulate2x;
    m4.texture = TextureSource::Single("textures/bc2_mips.ktx2".into());
    m4.texture2 = Some(SecondStage {
        texture: "textures/rgba8_nomips.ktx2".into(),
        mode: Texture2Mode::Modulate2x,
        uv: Texture2Uv::Uv1,
    });
    m4.alpha_source = AlphaSource::VertexTimesTexture;
    m4.blend = Blend::Factors {
        src: BlendFactor::SrcAlpha,
        dst: BlendFactor::InvSrcAlpha,
    };
    m4.depth_write = false;
    m4.sort_group = SortGroup::First;

    // 5: Second stage add + reflection, additive blend (one, one), depth_test = false.
    let mut m5 = Material::default();
    m5.colour_op = ColourOp::Add;
    m5.texture = TextureSource::Single("textures/bc7_mips.ktx2".into());
    m5.texture2 = Some(SecondStage {
        texture: "textures/bgra8_mips.ktx2".into(),
        mode: Texture2Mode::Add,
        uv: Texture2Uv::Reflection,
    });
    m5.blend = Blend::Factors {
        src: BlendFactor::One,
        dst: BlendFactor::One,
    };
    m5.depth_test = false;
    m5.depth_write = false;
    m5.sort_group = SortGroup::Normal;

    // 6: Second stage blend_by_alpha + uv0, blend (src_colour, inv_src_colour), alpha_test less_equal.
    let mut m6 = Material::default();
    m6.colour_op = ColourOp::AddSigned;
    m6.texture = TextureSource::Single("textures/npot_7x5_bc3.ktx2".into());
    m6.texture2 = Some(SecondStage {
        texture: "textures/bc3_mips.ktx2".into(),
        mode: Texture2Mode::BlendByAlpha,
        uv: Texture2Uv::Uv0,
    });
    m6.blend = Blend::Factors {
        src: BlendFactor::SrcColour,
        dst: BlendFactor::InvSrcColour,
    };
    m6.alpha_test = Some(AlphaTest::Compare(Comparison::LessEqual, 0.8));

    // 7: Remaining blend factors (dst_colour, inv_dst_colour), (dst_alpha, inv_dst_alpha), (zero, one).
    let mut m7 = Material::default();
    m7.colour_op = ColourOp::ModulateAdd;
    m7.texture = TextureSource::Single("textures/etc1s_rgba_nomips.ktx2".into());
    m7.blend = Blend::Factors {
        src: BlendFactor::DstColour,
        dst: BlendFactor::InvDstColour,
    };

    let mut m8 = Material::default();
    m8.colour_op = ColourOp::TextureSquared;
    m8.texture = TextureSource::Single("textures/uastc_rgba_nomips.ktx2".into());
    m8.blend = Blend::Factors {
        src: BlendFactor::DstAlpha,
        dst: BlendFactor::InvDstAlpha,
    };

    let mut m9 = Material::default();
    m9.texture = TextureSource::Single("textures/r8_mips.ktx2".into());
    m9.blend = Blend::Factors {
        src: BlendFactor::Zero,
        dst: BlendFactor::One,
    };

    vec![
        ("mat_lit_specular", m0),
        ("mat_unlit_alphatest_point", m1),
        ("mat_seq_diffuse_wrap", m2),
        ("mat_frames_tex2_modulate", m3),
        ("mat_blend_alpha_first", m4),
        ("mat_blend_add_reflection", m5),
        ("mat_blend_srccol_by_alpha", m6),
        ("mat_blend_dstcol", m7),
        ("mat_blend_dstalpha", m8),
        ("mat_blend_zero_one", m9),
    ]
}

/// Standalone collision GLB with both `solid` and `climb` collision meshes (MESH-030).
fn mesh_collision_standalone(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let solid_pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -1.0, 0.0, -1.0, //
                1.0, 0.0, -1.0, //
                1.0, 0.0, 1.0, //
                -1.0, 0.0, 1.0, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let climb_pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(vec![
                -0.5, 0.0, 0.5, //
                0.5, 0.0, 0.5, //
                0.5, 2.0, 0.5, //
                -0.5, 2.0, 0.5, //
            ]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut solid_prim = Primitive::default();
    solid_prim.attributes.insert("POSITION".into(), solid_pos);
    solid_prim.indices = Some(idx);
    solid_prim
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Solid.to_json());

    let mut climb_prim = Primitive::default();
    climb_prim.attributes.insert("POSITION".into(), climb_pos);
    climb_prim.indices = Some(idx);
    climb_prim
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Climb.to_json());

    let doc = b.document_mut();
    doc.meshes.push(gltf_mesh("solid_floor", vec![solid_prim]));
    doc.meshes.push(gltf_mesh("climb_wall", vec![climb_prim]));
    let mut n0 = Node::default();
    n0.name = Some("solid".into());
    n0.mesh = Some(0);
    let mut n1 = Node::default();
    n1.name = Some("climb".into());
    n1.mesh = Some(1);
    doc.nodes.push(n0);
    doc.nodes.push(n1);
    doc.scenes.push(gltf_scene("collision", vec![0, 1]));
    doc.scene = Some(0);

    let bytes = collision::finish_glb(b).map_err(|source| Error::Mesh {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

/// Progressive blade mesh used by `characters/hero/sword.csplug`.
fn mesh_plug_blade(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let positions = vec![
        -0.06, 0.0, 0.0, // v0: hilt left
        0.06, 0.0, 0.0, // v1: hilt right
        0.0, 1.1, 0.0, // v2: tip
        0.0, 0.55, 0.04, // v3: mid ridge (step 0)
    ];
    let normals = vec![
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
        0.0, 0.0, 1.0, //
    ];
    let uvs = vec![
        0.0, 1.0, //
        1.0, 1.0, //
        0.5, 0.0, //
        0.5, 0.5, //
    ];
    let stored_indices: Vec<u16> = vec![0, 1, 2, 2, 1, 2];
    let steps = [Step {
        indices_added: 3,
        vertices_added: 1,
        positions_start: 0,
        positions_count: 2,
        collapse_target: 2,
        must_continue: false,
    }];
    let pos_rw: Vec<u32> = vec![2, 3];
    let lods = [
        LodEntry {
            distance_value: 2.0,
            vertex_count: 4,
        },
        LodEntry {
            distance_value: 15.0,
            vertex_count: 3,
        },
    ];

    let pos_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
            .vertex()
            .bounds(),
    )?;
    let norm_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(normals), ElementType::Vec3).vertex(),
    )?;
    let uv_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(uvs), ElementType::Vec2).vertex(),
    )?;
    let idx_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(stored_indices), ElementType::Scalar).index(),
    )?;
    let steps_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U32(steps_to_words(&steps)), ElementType::Scalar),
    )?;
    let rw_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U32(pos_rw), ElementType::Scalar),
    )?;
    let lod_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U32(lod_to_words(&lods)), ElementType::Scalar),
    )?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc1_rgb_mips.ktx2".into());
    mat.specular = [0.9, 0.9, 1.0, 1.0];
    mat.specular_power = 32.0;

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos_acc);
    prim.attributes.insert("NORMAL".into(), norm_acc);
    prim.attributes.insert("TEXCOORD_0".into(), uv_acc);
    prim.indices = Some(idx_acc);
    prim.material = Some(0);
    prim.extensions.insert(
        CS_PROGRESSIVE_MESH.into(),
        Value::Object(Object::from([
            ("min_vertices".into(), Value::uint(3)),
            ("min_indices".into(), Value::uint(3)),
            ("steps".into(), Value::uint(u64::from(steps_acc))),
            ("positions".into(), Value::uint(u64::from(rw_acc))),
            ("lod".into(), Value::uint(u64::from(lod_acc))),
        ])),
    );

    let doc = b.document_mut();
    doc.materials.push(gltf_material("blade_mat", &mat));
    doc.meshes.push(gltf_mesh("plug_blade", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Effect mesh referenced by `sword.csplug`'s `effect_mesh`.
fn mesh_plug_glow(id: &str) -> Result<GeneratedFile, Error> {
    let mut b = GlbBuilder::new();
    let pos = add_attr(
        id,
        &mut b,
        AccessorSpec::new(
            AccessorData::F32(quad_positions(-0.08, 0.15, 0.0, 0.16, 0.95)),
            ElementType::Vec3,
        )
        .vertex()
        .bounds(),
    )?;
    let uv0 = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(quad_uvs()), ElementType::Vec2).vertex(),
    )?;
    let idx = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.lit = false;
    mat.emissive = [1.0, 0.6, 0.2, 1.0];
    mat.blend = Blend::Factors {
        src: BlendFactor::SrcAlpha,
        dst: BlendFactor::One,
    };
    mat.two_sided = true;
    mat.depth_write = false;

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("TEXCOORD_0".into(), uv0);
    prim.indices = Some(idx);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("glow_mat", &mat));
    doc.meshes.push(gltf_mesh("plug_blade_glow", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}

/// Regular `columns × rows` cloak grid mesh, stored bottom row first (CHR-040).
fn mesh_cloak_grid(id: &str, columns: u32, rows: u32) -> Result<GeneratedFile, Error> {
    let mut pos = Vec::with_capacity((columns * rows * 3) as usize);
    let mut norm = Vec::with_capacity((columns * rows * 3) as usize);
    let mut uv = Vec::with_capacity((columns * rows * 2) as usize);
    let mut idx = Vec::with_capacity(((columns - 1) * (rows - 1) * 6) as usize);

    for r in 0..rows {
        let v = 1.0 - (r as f32 / (rows - 1) as f32);
        // Bottom row (r = 0) at y = -1.0, top row (r = rows - 1) at y = 0.0.
        let y = -1.0 + (r as f32 / (rows - 1) as f32);
        for c in 0..columns {
            let u = c as f32 / (columns - 1) as f32;
            let x = (u - 0.5) * 0.8;
            let z = -0.15 - (1.0 - (r as f32 / (rows - 1) as f32)) * 0.1;
            pos.extend_from_slice(&[x, y, z]);
            norm.extend_from_slice(&[0.0, 0.0, -1.0]);
            uv.extend_from_slice(&[u, v]);
        }
    }
    for r in 0..(rows - 1) {
        for c in 0..(columns - 1) {
            let i00 = (r * columns + c) as u16;
            let i10 = i00 + 1;
            let i01 = i00 + columns as u16;
            let i11 = i01 + 1;
            idx.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
        }
    }

    let mut b = GlbBuilder::new();
    let pos_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(pos), ElementType::Vec3)
            .vertex()
            .bounds(),
    )?;
    let norm_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(norm), ElementType::Vec3).vertex(),
    )?;
    let uv_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::F32(uv), ElementType::Vec2).vertex(),
    )?;
    let idx_acc = add_attr(
        id,
        &mut b,
        AccessorSpec::new(AccessorData::U16(idx), ElementType::Scalar).index(),
    )?;

    let mut mat = Material::default();
    mat.texture = TextureSource::Single("textures/bc7_mips.ktx2".into());
    mat.two_sided = true;

    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos_acc);
    prim.attributes.insert("NORMAL".into(), norm_acc);
    prim.attributes.insert("TEXCOORD_0".into(), uv_acc);
    prim.indices = Some(idx_acc);
    prim.material = Some(0);

    let doc = b.document_mut();
    doc.materials.push(gltf_material("cloak_grid_mat", &mat));
    doc.meshes.push(gltf_mesh("cloak_grid", vec![prim]));
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.scenes.push(gltf_scene("default", vec![0]));
    doc.scene = Some(0);
    finish_mesh(id, b)
}
