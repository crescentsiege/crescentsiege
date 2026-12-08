//! T-MESH-06 (MESH-004, CHR-031, spec#53): one source mesh packed with and without quantisation draws within
//! 0.5 mm of the same place on every draw path MESH-004 lists, a plug on a posed character included.
//!
//! Each test builds the same folder twice with `cs-pack` (quantisation off, then on), loads both packages the way
//! the capture runner does and compares model-space positions, posed plug vertices and rendered images.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cs_engine::assets::{Assets, RuntimeProfile, read_kind};
use cs_engine::capture::model::ClipRef;
use cs_engine::scene::camera::{Aabb, Camera};
use cs_engine::scene::character::{CharacterAction, PoseRequest};
use cs_engine::scene::{DebugViews, Object, Preview, SceneRenderer, View, mesh_node_matrix};
use cs_formats::character::plug;
use cs_formats::gltf::{AccessorData, AccessorSpec, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene};
use cs_formats::mesh::MeshAsset;
use cs_pack_core::{AssetKind, Limits, Resolver, SupportedFormats};
use cs_platform::config::{LoadOptions, Registry};
use cs_platform::window::PixelSize;
use cs_render::settings::{RenderSettings, config_keys};
use cs_render::shading::Camera as RenderCamera;
use cs_render::testing::{Comparison, Tolerance, compare};
use cs_render::{GpuDevice, OffscreenTarget, RgbaImage};
use cs_world::effects::glow::GlowMesh;
use glam::{Mat4, Vec3};

/// MESH-004: quantisation keeps positions within 0.5 mm.
const TOLERANCE: f32 = 0.0005;
const SIZE: PixelSize = PixelSize::new(256, 256);
/// Sub-millimetre position changes and 8-bit normals may move a few edge pixels and shading by a step or two.
const IMAGE_TOLERANCE: Tolerance = Tolerance {
    min_matching_percent: 99,
    max_channel_error: 24,
    max_mean_channel_error: 1,
};

// Same watchdog pattern as the other GPU suites.
fn gpu_test(name: &str, body: impl FnOnce() + Send + 'static) {
    use std::sync::mpsc::{self, RecvTimeoutError};

    let (done, finished) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            body();
            let _ = done.send(());
        })
        .unwrap();
    match finished.recv_timeout(Duration::from_secs(600)) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(RecvTimeoutError::Timeout) => panic!("GPU test {name} did not finish within 600 seconds"),
    }
}

fn supported() -> SupportedFormats {
    let mut supported = SupportedFormats::new();
    for kind in [
        AssetKind::Table,
        AssetKind::Strings,
        AssetKind::Font,
        AssetKind::Texture,
        AssetKind::Skeleton,
        AssetKind::Animation,
        AssetKind::Character,
        AssetKind::Terrain,
        AssetKind::Zone,
        AssetKind::Environment,
        AssetKind::Effect,
        AssetKind::Layout,
        AssetKind::Sound,
        AssetKind::Music,
        AssetKind::Profile,
        AssetKind::Script,
        AssetKind::Raw,
    ] {
        supported.support(kind, 1..=1);
    }
    supported.support(AssetKind::Mesh, 1..=cs_formats::mesh::FORMAT_VERSION);
    supported.support(AssetKind::Part, 1..=cs_formats::character::part::FORMAT_VERSION);
    supported.support(AssetKind::Plug, 2..=plug::FORMAT_VERSION);
    supported
}

/// Builds a development folder with `cs-pack`, mesh rules and quantisation included.
fn build(folder: &Path) -> Arc<Resolver> {
    let resolver = cs_pack::load_folder(folder, None, &Limits::default(), &supported())
        .unwrap_or_else(|error| panic!("cs-pack build of {}: {error}", folder.display()));
    Arc::new(resolver)
}

fn mesh(resolver: &Resolver, id: &str) -> MeshAsset {
    MeshAsset::from_slice(&read_kind(resolver, &id.parse().unwrap(), AssetKind::Mesh).unwrap()).unwrap()
}

/// The accessor positions of every primitive, carried by `node(mesh index)`.
fn positions(mesh: &MeshAsset, node: impl Fn(usize) -> Mat4) -> Vec<Vec3> {
    mesh.meshes()
        .iter()
        .enumerate()
        .flat_map(|(index, data)| {
            let node = node(index);
            data.primitives
                .iter()
                .flat_map(move |primitive| &primitive.positions)
                .map(move |&position| node.transform_point3(position.into()))
        })
        .collect()
}

/// MESH-004 model-space positions.
fn model_positions(mesh: &MeshAsset) -> Vec<Vec3> {
    positions(mesh, |index| mesh_node_matrix(mesh, index).unwrap())
}

fn max_distance(a: &[Vec3], b: &[Vec3]) -> f32 {
    assert_eq!(a.len(), b.len(), "vertex counts differ");
    a.iter().zip(b).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max)
}

/// Checks that the quantised packing really moved the accessor values onto a dequantising node, then that the
/// model-space positions agree. Returns the largest model-space distance.
fn check_mesh(raw: &Resolver, quantised: &Resolver, id: &str) -> f32 {
    let (raw, quantised) = (mesh(raw, id), mesh(quantised, id));
    let accessors = max_distance(
        &positions(&raw, |_| Mat4::IDENTITY),
        &positions(&quantised, |_| Mat4::IDENTITY),
    );
    assert!(
        mesh_node_matrix(&quantised, 0).unwrap() != Mat4::IDENTITY && accessors > 0.01,
        "{id}: the quantised packing must use the offset/scale grid (accessor values moved {accessors} m)"
    );
    let distance = max_distance(&model_positions(&raw), &model_positions(&quantised));
    println!(
        "T-MESH-06 {id}: model space within {:.4} mm (accessor values moved {accessors:.3} m)",
        distance * 1e3
    );
    assert!(
        distance <= TOLERANCE,
        "{id}: model-space positions differ by {distance} m"
    );
    distance
}

fn render_settings() -> RenderSettings {
    let registry = Registry::<cs_platform::config::Player>::new(config_keys()).unwrap();
    let config = registry
        .load_with_env(LoadOptions::default(), &Default::default(), &[])
        .unwrap();
    RenderSettings::from_config(&config).unwrap()
}

fn open(gpu: &GpuDevice, resolver: Arc<Resolver>) -> Assets {
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    Assets::new(gpu.clone(), resolver, profile, &render_settings()).unwrap()
}

fn render(assets: &Assets, object: &mut Object, view: &View) -> RgbaImage {
    let options = render_settings().render_options(assets.profile.render);
    let mut output = OffscreenTarget::with_device(&assets.gpu, SIZE, options).unwrap();
    let mut scene = SceneRenderer::new(&assets.gpu, options).unwrap();
    let prepared = scene
        .prepare(SIZE, assets, std::slice::from_mut(object), view, 20)
        .unwrap();
    output.render(view.clear, |pass| prepared.present(pass)).unwrap();
    output.read_back().unwrap()
}

fn framed_view(bounds: Aabb, full_detail: bool) -> View {
    let mut camera = Camera::default();
    camera.frame_bounds(bounds);
    let mut view = View::preview(&camera, SIZE, Duration::ZERO, DebugViews::default());
    view.fixed = true;
    view.full_detail = full_detail;
    view
}

fn assert_images_match(label: &str, raw: &RgbaImage, quantised: &RgbaImage) -> Comparison {
    let comparison = compare(raw, quantised, IMAGE_TOLERANCE).unwrap();
    println!(
        "T-MESH-06 {label}: {} of {} pixels match, mean channel error {:?}",
        comparison.matching_pixels, comparison.pixels, comparison.mean_channel_errors
    );
    assert!(
        comparison.matches,
        "{label}: quantised packing renders differently: {comparison:?}"
    );
    comparison
}

fn bounds_of(points: impl IntoIterator<Item = Vec3>) -> Aabb {
    let (min, max) = points.into_iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(min, max), point| (min.min(point), max.max(point)),
    );
    Aabb::new(min, max)
}

struct Posed {
    assets: Assets,
    object: Object,
    plugs: Vec<(String, Vec<Vec3>)>,
}

/// Loads and poses a character as a capture frame does (`Preview::load`, then `capture_pose`).
fn pose(gpu: &GpuDevice, resolver: Arc<Resolver>, character: &str, clip: &str, offset: f32) -> Posed {
    let mut assets = open(gpu, resolver);
    let preview = Preview::load(&mut assets, &character.parse().unwrap(), AssetKind::Character).unwrap();
    let mut object: Object = preview.into();
    let Preview::Character(loaded) = &mut object.preview else {
        panic!("{character} is not a character");
    };
    let start = loaded.clips().clips()[loaded.clips().index_of(clip).unwrap()].start;
    let clip = ClipRef::Name(clip.to_owned());
    let request = loaded
        .capture_pose(Some(&clip), Some(start + offset), 0.0, None)
        .unwrap();
    assert!(matches!(request, PoseRequest::Frame { .. }));
    let plugs = loaded
        .plug_positions(object.placement, Some(&clip), Some(start + offset))
        .unwrap();
    assert!(!plugs.is_empty(), "{character} has no mesh plugs");
    object.pose = Some(request);
    Posed {
        assets,
        object,
        plugs,
    }
}

/// CHR-031: every plug vertex of the posed character lands within 0.5 mm in both packings, and the character
/// renders the same at full detail (inspection and captures) and through the plug LOD path.
fn check_posed_plugs(label: &str, raw: &mut Posed, quantised: &mut Posed) {
    assert_eq!(
        raw.plugs.iter().map(|(slot, _)| slot).collect::<Vec<_>>(),
        quantised.plugs.iter().map(|(slot, _)| slot).collect::<Vec<_>>()
    );
    let mut largest: f32 = 0.0;
    for ((slot, raw), (_, quantised)) in raw.plugs.iter().zip(&quantised.plugs) {
        let distance = max_distance(raw, quantised);
        println!(
            "T-MESH-06 {label}: plug {slot}, {} vertices within {:.4} mm",
            raw.len(),
            distance * 1e3
        );
        largest = largest.max(distance);
    }
    assert!(
        largest <= TOLERANCE,
        "{label}: posed plug vertices differ by up to {largest} m"
    );

    let Preview::Character(character) = &raw.object.preview else {
        unreachable!()
    };
    let plug_bounds = bounds_of(raw.plugs.iter().flat_map(|(_, points)| points.iter().copied()));
    let whole = character.bounds();
    let whole = Aabb::new(whole.min.min(plug_bounds.min), whole.max.max(plug_bounds.max));
    for (view, bounds) in [("whole", whole), ("plugs", plug_bounds)] {
        for full_detail in [true, false] {
            let view_label = format!("{label} {view} view, full_detail = {full_detail}");
            let view = framed_view(bounds, full_detail);
            let expected = render(&raw.assets, &mut raw.object, &view);
            let actual = render(&quantised.assets, &mut quantised.object, &view);
            assert_images_match(&view_label, &expected, &actual);
        }
    }

    // The comparison must see the plugs: hiding them changes the close view.
    let view = framed_view(plug_bounds, true);
    let shown = render(&raw.assets, &mut raw.object, &view);
    let Preview::Character(character) = &mut raw.object.preview else {
        unreachable!()
    };
    for (slot, _) in &raw.plugs {
        character
            .apply(
                &mut raw.assets,
                CharacterAction::Plug {
                    slot: slot.clone(),
                    enabled: false,
                },
            )
            .unwrap();
    }
    let hidden = render(&raw.assets, &mut raw.object, &view);
    assert!(
        !compare(&shown, &hidden, IMAGE_TOLERANCE).unwrap().matches,
        "{label}: the plugs are not visible in the compared views"
    );
}

/// An off-centre surface 1.25 m across, so `cs-pack` quantises it onto the offset/scale grid.
fn synthetic_mesh() -> Vec<u8> {
    const COLUMNS: u16 = 6;
    const ROWS: u16 = 5;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            let u = f32::from(column) / f32::from(COLUMNS - 1);
            let v = f32::from(row) / f32::from(ROWS - 1);
            positions.extend([0.15 + 1.25 * u, 0.3 + 0.5 * v, 0.12 + 0.08 * (u * 5.0).sin() * v]);
            let normal = Vec3::new(-0.3 * (u * 5.0).cos() * v, -0.1 * (u * 5.0).sin(), 1.0).normalize();
            normals.extend(normal.to_array());
            uvs.extend([u, v]);
        }
    }
    let mut indices = Vec::new();
    for row in 0..ROWS - 1 {
        for column in 0..COLUMNS - 1 {
            let a = row * COLUMNS + column;
            let (b, c, d) = (a + 1, a + COLUMNS, a + COLUMNS + 1);
            indices.extend([a, b, d, a, d, c]);
        }
    }
    let mut builder = GlbBuilder::new();
    let position = builder
        .add_accessor(
            AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
                .vertex()
                .bounds(),
        )
        .unwrap();
    let normal = builder
        .add_accessor(AccessorSpec::new(AccessorData::F32(normals), ElementType::Vec3).vertex())
        .unwrap();
    let uv = builder
        .add_accessor(AccessorSpec::new(AccessorData::F32(uvs), ElementType::Vec2).vertex())
        .unwrap();
    let indices = builder
        .add_accessor(AccessorSpec::new(AccessorData::U16(indices), ElementType::Scalar).index())
        .unwrap();
    let mut primitive = Primitive::default();
    primitive.attributes.insert("POSITION".into(), position);
    primitive.attributes.insert("NORMAL".into(), normal);
    primitive.attributes.insert("TEXCOORD_0".into(), uv);
    primitive.indices = Some(indices);
    let doc = builder.document_mut();
    let mut mesh = Mesh::default();
    mesh.name = Some("t_mesh_06".into());
    mesh.primitives = vec![primitive];
    doc.meshes.push(mesh);
    let mut node = Node::default();
    node.mesh = Some(0);
    doc.nodes.push(node);
    let mut scene = Scene::default();
    scene.nodes = vec![0];
    doc.scenes.push(scene);
    doc.scene = Some(0);
    let bytes = builder.finish().unwrap();
    cs_formats::mesh::validate(&bytes).unwrap();
    bytes
}

const SYNTHETIC_MESH: &str = "meshes/t_mesh_06.glb";
const SYNTHETIC_QUANTISED: [&str; 4] = [
    SYNTHETIC_MESH,
    "meshes/plug_blade.glb",
    "meshes/plug_blade_glow.glb",
    "meshes/cloak_grid.glb",
];

/// The synthetic package with the hero's sword drawing the new mesh; `quantise` adds rules that quantise it and
/// the blade, glow and cloak grid meshes.
fn synthetic_folder(folder: &Path, quantise: bool) {
    cs_testdata::generate(folder).unwrap();
    fs::write(folder.join(SYNTHETIC_MESH), synthetic_mesh()).unwrap();
    let sword = folder.join("characters/hero/sword.csplug");
    let mut descriptor = plug::parse(&fs::read(&sword).unwrap()).unwrap();
    descriptor.mesh = Some(SYNTHETIC_MESH.into());
    fs::write(&sword, descriptor.to_toml()).unwrap();
    if quantise {
        let path = folder.join("package.toml");
        let toml = fs::read_to_string(&path).unwrap();
        let rules: String = SYNTHETIC_QUANTISED
            .iter()
            .map(|id| format!("{id:?} = {{ quantize = true }}\n"))
            .collect();
        // Later rules win, so they go at the end of the [meshes] table.
        let toml = toml.replacen("\n[roles]", &format!("{rules}\n[roles]"), 1);
        assert!(toml.contains(&rules));
        fs::write(path, toml).unwrap();
    }
}

// T-MESH-06 with synthetic content: world objects, the glow mesh, a progressive mesh's detail and a plug on a
// posed character, each packed with and without quantisation.
#[test]
fn t_mesh_06_synthetic_quantised_meshes_draw_in_place() {
    gpu_test("t_mesh_06_synthetic_quantised_meshes_draw_in_place", || {
        let root = tempfile::tempdir().unwrap();
        let (raw_folder, quantised_folder) = (root.path().join("raw"), root.path().join("quantised"));
        synthetic_folder(&raw_folder, false);
        synthetic_folder(&quantised_folder, true);
        let raw = build(&raw_folder);
        let quantised = build(&quantised_folder);

        // Model space after the node walk (MESH-004).
        for id in SYNTHETIC_QUANTISED {
            check_mesh(&raw, &quantised, id);
        }

        // The weapon glow places its layers and tail region with model-space bounds.
        let glow = |resolver: &Resolver| {
            let mesh = mesh(resolver, "meshes/plug_blade_glow.glb");
            GlowMesh::from_mesh("glow", &mesh.meshes()[0]).with_node(mesh_node_matrix(&mesh, 0).unwrap())
        };
        let (raw_glow, quantised_glow) = (glow(&raw), glow(&quantised));
        for (a, b) in [
            (raw_glow.bounds.min, quantised_glow.bounds.min),
            (raw_glow.bounds.max, quantised_glow.bounds.max),
        ] {
            assert!(
                Vec3::from(a).distance(b.into()) <= TOLERANCE,
                "glow bounds {a:?} and {b:?}"
            );
        }

        let gpu = GpuDevice::headless().unwrap();
        let (mut raw_assets, mut quantised_assets) = (open(&gpu, raw.clone()), open(&gpu, quantised.clone()));

        // A world object, as the viewer and captures show a mesh.
        let geometry = |assets: &mut Assets, id: &str| -> Object {
            Preview::load(assets, &id.parse().unwrap(), AssetKind::Mesh)
                .unwrap()
                .into()
        };
        let (mut raw_object, mut quantised_object) = (
            geometry(&mut raw_assets, SYNTHETIC_MESH),
            geometry(&mut quantised_assets, SYNTHETIC_MESH),
        );
        let view = framed_view(raw_object.preview.bounds(), true);
        assert_images_match(
            "world object",
            &render(&raw_assets, &mut raw_object, &view),
            &render(&quantised_assets, &mut quantised_object, &view),
        );

        // A progressive world object's detail depends on its distance in model space, not on the dequantising
        // scale: at 15.5 m the blade's last LOD entry (15 m) hides its ridge in both packings. Seen edge-on.
        let blade = "meshes/plug_blade.glb";
        let (mut raw_object, mut quantised_object) = (
            geometry(&mut raw_assets, blade),
            geometry(&mut quantised_assets, blade),
        );
        let mut view = framed_view(raw_object.preview.bounds(), false);
        let centre = raw_object.preview.bounds().center();
        let fov = 4.0_f32.to_radians();
        view.fov = fov;
        view.camera =
            RenderCamera::perspective(centre + Vec3::X * 15.5, centre, Vec3::Y, fov, 1.0, 0.5, 100.0)
                .unwrap();
        assert_images_match(
            "progressive world object",
            &render(&raw_assets, &mut raw_object, &view),
            &render(&quantised_assets, &mut quantised_object, &view),
        );
        drop((raw_assets, quantised_assets));

        // CHR-031: the hero's sword on a posed character.
        let hero = "characters/hero/hero.cschr";
        let mut raw_posed = pose(&gpu, raw, hero, "attack", 10.0);
        let mut quantised_posed = pose(&gpu, quantised, hero, "attack", 10.0);
        check_posed_plugs("synthetic hero", &mut raw_posed, &mut quantised_posed);
    });
}

const FIXTURE_CHARACTER: &str = "chr/lunar_elf_f/dapple/equipped/dagger.cschr";
const FIXTURE_CLIP: &str = "stance_idle_dagger";
/// Frame 6 of the clip.
const FIXTURE_FRAME: f32 = 6.0;
const FIXTURE_MESH: &str = "item/melee/dapple/thorn-knife.glb";
const FIXTURE_RULE: &str = r#""item/**/*.glb" = { quantize = false }"#;
/// The files the fixture character needs, copied from the assets package.
const FIXTURE_FILES: [&str; 4] = ["package.toml", "profile", "chr/lunar_elf_f", "item"];

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from, to).unwrap();
    }
}

// T-MESH-06 with the assets repository's dagger stance: the package keeps item meshes unquantised; building it
// again with them quantised must put every plug vertex of the posed character within 0.5 mm.
#[test]
fn t_mesh_06_asset_fixture_dagger_plugs_draw_in_place() {
    let Some(package) = std::env::var_os("CS_ASSETS_DIR") else {
        println!("SKIPPED: CS_ASSETS_DIR is unset (T-MESH-06 asset fixture)");
        return;
    };
    let package = std::path::PathBuf::from(package);
    let knife = fs::read(package.join(FIXTURE_MESH)).unwrap();
    assert!(
        !knife.starts_with(b"version https://git-lfs"),
        "{} is a Git LFS pointer: run `git lfs pull` in the assets repository",
        package.join(FIXTURE_MESH).display()
    );
    gpu_test("t_mesh_06_asset_fixture_dagger_plugs_draw_in_place", move || {
        let root = tempfile::tempdir().unwrap();
        let (raw_folder, quantised_folder) = (root.path().join("raw"), root.path().join("quantised"));
        for folder in [&raw_folder, &quantised_folder] {
            for file in FIXTURE_FILES {
                copy(&package.join(file), &folder.join(file));
            }
        }
        let path = quantised_folder.join("package.toml");
        let toml = fs::read_to_string(&path).unwrap();
        assert!(
            toml.contains(FIXTURE_RULE),
            "package.toml no longer keeps item meshes unquantised"
        );
        fs::write(
            &path,
            toml.replace(FIXTURE_RULE, r#""item/**/*.glb" = { quantize = true }"#),
        )
        .unwrap();
        let raw = build(&raw_folder);
        let quantised = build(&quantised_folder);

        check_mesh(&raw, &quantised, FIXTURE_MESH);
        let gpu = GpuDevice::headless().unwrap();
        let mut raw_posed = pose(&gpu, raw, FIXTURE_CHARACTER, FIXTURE_CLIP, FIXTURE_FRAME);
        let mut quantised_posed = pose(&gpu, quantised, FIXTURE_CHARACTER, FIXTURE_CLIP, FIXTURE_FRAME);
        check_posed_plugs("dagger stance", &mut raw_posed, &mut quantised_posed);
    });
}
