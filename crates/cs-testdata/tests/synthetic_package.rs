//! Acceptance, determinism, inventory, and packaging tests for `cs-testdata`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_formats::character::cloak::CloakModel;
use cs_formats::character::descriptor::{self, CharacterSet};
use cs_formats::character::part;
use cs_formats::character::plug;
use cs_formats::character::skeleton::{self, Skeleton};
use cs_formats::character::timeline::{ChannelKeys, Timeline};
use cs_formats::character::{self, EventKind, LoopMode, clips};
use cs_formats::gltf::{ComponentType, EXT_MESHOPT_COMPRESSION, KHR_MESH_QUANTIZATION};
use cs_formats::mesh::collision::{self, CollisionAsset, CollisionKind};
use cs_formats::mesh::{
    self, Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Filter, Indices, MeshAsset,
    MipFilter, SortGroup, Texture2Mode, Texture2Uv, TextureSource,
};
use cs_formats::shape::{self, ShapeAsset};
use cs_formats::table::source::{self, SourceFormat, SourceOptions};
use cs_formats::table::{self, NoResolver, Table, Value};
use cs_formats::texture::{
    self, DeviceCaps, Etc1sChannels, Packed16, Payload, PixelFormat, Quality, TextureShape, UastcChannels,
};
use cs_formats::{
    environment, terrain,
    zone::Zone,
    zone_server::{self, WarpTrigger, ZoneServer},
};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, Channel, ClientVersions, FolderRules, Limits, PackageAsset,
    PackageBuilder, PackageManifest, Realm, ReleaseHistory, ReleaseIdentity, ReleaseManifest, ReleasePackage,
    Role, SecretKey, SupportedFormats, sign_release, verify_release,
};
use cs_profile::engine::{engine_tables, items, looks, profile_schema};
use cs_profile::{FolderSource, Profile, ProfileValue};
use semver::Version;
use tempfile::TempDir;

const FOLDER_ASSET_PATHS: usize = 68;
const COMPILED_ASSETS: usize = 75;
use time::OffsetDateTime;

fn walk_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run_cs_pack(args: &[&str]) -> std::process::Output {
    let manifest = workspace_root().join("Cargo.toml");
    Command::new(env!("CARGO"))
        .arg("run")
        .arg("--quiet")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg("cs-pack")
        .arg("--")
        .args(args)
        .output()
        .expect("failed to invoke cs-pack via cargo")
}

#[test] // Acceptance: ARCH-031 determinism (library + CLI)
fn t_arch_031_two_generations_are_byte_identical() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let dir_cli = TempDir::new().unwrap();

    let inv_a = cs_testdata::generate(dir_a.path()).unwrap();
    let inv_b = cs_testdata::generate(dir_b.path()).unwrap();
    assert_eq!(inv_a, inv_b);

    let cli_out = Command::new(env!("CARGO_BIN_EXE_cs-testdata"))
        .args(["generate", "--out"])
        .arg(dir_cli.path())
        .output()
        .expect("failed to run cs-testdata binary");
    assert!(
        cli_out.status.success(),
        "cs-testdata CLI failed: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );

    let files_a = walk_files(dir_a.path());
    let files_b = walk_files(dir_b.path());
    let files_cli = walk_files(dir_cli.path());

    assert!(!files_a.is_empty());
    assert_eq!(files_a, files_b, "two library generations must be byte-identical");
    assert_eq!(
        files_a, files_cli,
        "CLI generation must be byte-identical to library generation"
    );
}

#[test] // Acceptance: inventory per kind + full M1 feature coverage check
fn t_m1_inventory_and_feature_coverage() {
    let dir = TempDir::new().unwrap();
    let inventory = cs_testdata::generate(dir.path()).unwrap();
    let files = walk_files(dir.path());

    assert!(files.contains_key("package.toml"));
    let asset_ids: BTreeSet<&str> = inventory.assets.iter().map(String::as_str).collect();

    // The asset counts include the compiled outputs. The source paths remain usable
    // by callers that only apply the default folder kind rules.
    let expected_counts: BTreeMap<&'static str, usize> = BTreeMap::from([
        ("animation", 2),
        ("character", 1),
        ("environment", 1),
        ("mesh", 17),
        ("part", 4),
        ("plug", 3),
        ("profile", 2),
        ("skeleton", 1),
        ("table", 4),
        ("terrain", 1),
        ("texture", 36),
        ("zone", 3),
    ]);
    assert_eq!(inventory.counts, expected_counts);
    assert_eq!(inventory.total_assets(), COMPILED_ASSETS);
    assert_eq!(inventory.assets.len(), FOLDER_ASSET_PATHS);
    for path in &inventory.assets {
        assert!(FolderRules::default().kind_for(&path.parse().unwrap()).is_some());
    }

    // ---- 1. Textures (TEX-001..021) ----
    let mut payloads_seen = Vec::new();
    let mut has_mipped = false;
    let mut has_unmipped = false;
    let mut has_cube = false;
    let mut has_array = false;
    let mut has_7x5_bc = false;
    let mut seq_modes = Vec::new();

    for (id, bytes) in &files {
        if id.ends_with(".ktx2") {
            texture::validate(bytes).unwrap_or_else(|e| panic!("{id}: {e}"));
            let tex = texture::read(bytes).unwrap();
            let info = tex.info();
            payloads_seen.push(info.payload);
            if tex.levels().len() > 1 {
                has_mipped = true;
            } else {
                has_unmipped = true;
            }
            if info.shape == TextureShape::Cube {
                has_cube = true;
            }
            if matches!(info.shape, TextureShape::D2Array { layers } if layers >= 2) {
                has_array = true;
            }
            if info.width == 7
                && info.height == 5
                && matches!(
                    info.payload,
                    Payload::Native(
                        PixelFormat::Bc1Rgb
                            | PixelFormat::Bc1Rgba
                            | PixelFormat::Bc2
                            | PixelFormat::Bc3
                            | PixelFormat::Bc4Unorm
                            | PixelFormat::Bc4Snorm
                            | PixelFormat::Bc5Unorm
                            | PixelFormat::Bc5Snorm
                            | PixelFormat::Bc7
                    )
                )
            {
                has_7x5_bc = true;
            }
            // Prepare at both High and Low quality to verify upload/transcode path.
            assert!(
                !texture::prepare(&tex, DeviceCaps::default(), Quality::High)
                    .unwrap()
                    .is_empty()
            );
            assert!(
                !texture::prepare(&tex, DeviceCaps::default(), Quality::Low)
                    .unwrap()
                    .is_empty()
            );
        } else if id.ends_with(".cstexseq") {
            let seq = texture::sequence::parse(bytes).unwrap();
            assert_eq!(seq.frames().len(), 3);
            for frame in seq.frames() {
                assert!(asset_ids.contains(frame.as_str()), "{id}: missing frame {frame}");
            }
            seq_modes.push(seq.loop_mode());
        }
    }

    let required_payloads = [
        Payload::Native(PixelFormat::Bc1Rgb),
        Payload::Native(PixelFormat::Bc1Rgba),
        Payload::Native(PixelFormat::Bc2),
        Payload::Native(PixelFormat::Bc3),
        Payload::Native(PixelFormat::Bc4Unorm),
        Payload::Native(PixelFormat::Bc4Snorm),
        Payload::Native(PixelFormat::Bc5Unorm),
        Payload::Native(PixelFormat::Bc5Snorm),
        Payload::Native(PixelFormat::Bc7),
        Payload::Etc1s(Etc1sChannels::Rgb),
        Payload::Etc1s(Etc1sChannels::Rgba),
        Payload::Uastc(UastcChannels::Rgb),
        Payload::Uastc(UastcChannels::Rgba),
        Payload::Native(PixelFormat::Rgba8),
        Payload::Native(PixelFormat::Bgra8),
        Payload::Native(PixelFormat::Packed16(Packed16::R5G6B5)),
        Payload::Native(PixelFormat::Packed16(Packed16::A1R5G5B5)),
        Payload::Native(PixelFormat::Packed16(Packed16::A4R4G4B4)),
        Payload::Native(PixelFormat::R8),
    ];
    for p in required_payloads {
        assert!(payloads_seen.contains(&p), "missing TEX-002 payload {p:?}");
    }
    assert!(has_mipped && has_unmipped);
    assert!(has_cube);
    assert!(has_array);
    assert!(has_7x5_bc);
    assert!(seq_modes.contains(&texture::sequence::LoopMode::Loop));
    assert!(seq_modes.contains(&texture::sequence::LoopMode::Once));
    assert!(seq_modes.contains(&texture::sequence::LoopMode::PingPong));

    // ---- 2. Meshes (MESH-001..030) ----
    let mut has_pos_only_unindexed = false;
    let mut has_normal_scale = false;
    let mut has_uv1_color = false;
    let mut has_joints_weights = false;
    let mut has_u16 = false;
    let mut has_u32 = false;
    let mut has_quantized = false;
    let mut has_meshopt = false;
    let mut has_progressive = false;

    for (id, bytes) in &files {
        if id.starts_with("meshes/") && id.ends_with(".glb") {
            let asset = MeshAsset::from_slice(bytes).unwrap_or_else(|e| panic!("{id}: {e}"));
            let doc = asset.gltf().document();
            if doc.extensions_required.iter().any(|e| e == KHR_MESH_QUANTIZATION) {
                has_quantized = true;
            }
            if doc
                .extensions_required
                .iter()
                .any(|e| e == EXT_MESHOPT_COMPRESSION)
            {
                has_meshopt = true;
            }
            for m in asset.meshes() {
                for p in &m.primitives {
                    if p.normals.is_none() && p.uv0.is_none() && matches!(p.indices, Indices::None) {
                        has_pos_only_unindexed = true;
                    }
                    if p.normal_scales.is_some() {
                        has_normal_scale = true;
                    }
                    if p.uv1.is_some() && p.colors.is_some() {
                        has_uv1_color = true;
                    }
                    if p.joints.is_some() && p.weights.is_some() {
                        has_joints_weights = true;
                    }
                    match p.indices {
                        Indices::U16(_) => has_u16 = true,
                        Indices::U32(_) => has_u32 = true,
                        Indices::None => {}
                    }
                    if let Some(pm) = &p.progressive {
                        has_progressive = true;
                        // T-MESH-02: refine fully then coarsen fully restores stored indices.
                        let mut st = pm.lowest();
                        let initial = st.indices().to_vec();
                        while st.refine(pm) {}
                        assert_eq!(st.vertex_count() as usize, p.positions.len());
                        while st.coarsen(pm) {}
                        assert_eq!(st.indices(), initial.as_slice());
                    }
                }
            }
            // Verify every texture referenced by any material exists in the package.
            for mat in asset.materials() {
                match &mat.texture {
                    TextureSource::None => {}
                    TextureSource::Single(tex) => {
                        assert!(asset_ids.contains(tex.as_str()), "{id}: missing texture {tex}");
                    }
                    TextureSource::Frames { frames, .. } => {
                        for frame in frames.iter().flatten() {
                            assert!(asset_ids.contains(frame.as_str()), "{id}: missing frame {frame}");
                        }
                    }
                }
                if let Some(stage2) = &mat.texture2 {
                    assert!(
                        asset_ids.contains(stage2.texture.as_str()),
                        "{id}: missing texture2 {}",
                        stage2.texture
                    );
                }
            }
        }
    }

    assert!(has_pos_only_unindexed);
    assert!(has_normal_scale);
    assert!(has_uv1_color);
    assert!(has_joints_weights);
    assert!(has_u16 && has_u32);
    assert!(has_quantized && has_meshopt);
    assert!(has_progressive);

    // Verify quantised variant genuinely uses integer attributes.
    let q_asset = MeshAsset::from_slice(&files["meshes/variant_quantized.glb"]).unwrap();
    assert_eq!(
        q_asset.gltf().document().accessors[0].component_type,
        ComponentType::I16
    );

    // Verify progressive mesh has must_continue and non-empty LOD table.
    let prog_asset = MeshAsset::from_slice(&files["meshes/progressive.glb"]).unwrap();
    let pm = prog_asset.meshes()[0].primitives[0].progressive.as_ref().unwrap();
    assert!(pm.steps().iter().any(|s| s.must_continue));
    assert_eq!(pm.lod().len(), 4);

    // Verify material scene covers every CS_material field and enum variant.
    let mat_scene = MeshAsset::from_slice(&files["meshes/material_scene.glb"]).unwrap();
    let mats = mat_scene.materials();
    assert!(mats.iter().any(|m| m.specular_power > 0.0 && m.emissive[0] > 0.0));
    assert!(mats.iter().any(|m| !m.lit));
    assert!(
        mats.iter()
            .any(|m| matches!(&m.texture, TextureSource::Single(s) if s.ends_with(".cstexseq")))
    );
    assert!(mats.iter().any(
        |m| matches!(&m.texture, TextureSource::Frames { frames, .. } if frames.iter().any(Option::is_none))
    ));
    for mode in Texture2Mode::ALL {
        assert!(
            mats.iter()
                .any(|m| m.texture2.as_ref().is_some_and(|t| t.mode == *mode))
        );
    }
    for uv in Texture2Uv::ALL {
        assert!(
            mats.iter()
                .any(|m| m.texture2.as_ref().is_some_and(|t| t.uv == *uv))
        );
    }
    for op in ColourOp::ALL {
        assert!(mats.iter().any(|m| m.colour_op == *op));
    }
    for alpha in AlphaSource::ALL {
        assert!(mats.iter().any(|m| m.alpha_source == *alpha));
    }
    assert!(mats.iter().any(|m| m.blend == Blend::Opaque));
    for factor in BlendFactor::ALL {
        assert!(
            mats.iter()
                .any(|m| matches!(m.blend, Blend::Factors { src, dst } if src == *factor || dst == *factor)),
            "missing blend factor {factor:?}"
        );
    }
    assert!(
        mats.iter()
            .any(|m| matches!(m.alpha_test, Some(AlphaTest::Disabled)))
    );
    assert!(
        mats.iter()
            .any(|m| matches!(m.alpha_test, Some(AlphaTest::Compare(..))))
    );
    assert!(mats.iter().any(|m| m.alpha_test.is_none()));
    assert!(mats.iter().any(|m| !m.depth_test));
    assert!(mats.iter().any(|m| !m.depth_write));
    assert!(mats.iter().any(|m| m.two_sided));
    assert!(mats.iter().any(|m| !m.fog));
    for f in Filter::ALL {
        assert!(mats.iter().any(|m| m.filter == Some(*f)));
    }
    for mf in MipFilter::ALL {
        assert!(mats.iter().any(|m| m.mip_filter == Some(*mf)));
    }
    assert!(mats.iter().any(|m| m.lod_bias.is_some()));
    for addr in Address::ALL {
        assert!(mats.iter().any(|m| m.address == Some(*addr)));
    }
    for sg in SortGroup::ALL {
        assert!(mats.iter().any(|m| m.sort_group == *sg));
    }

    // Standalone collision mesh (both Solid and Climb).
    let col = CollisionAsset::from_slice(&files["meshes/collision_standalone.glb"]).unwrap();
    let col_kinds: Vec<_> = col.meshes().map(|m| m.kind).collect();
    assert!(col_kinds.contains(&CollisionKind::Solid));
    assert!(col_kinds.contains(&CollisionKind::Climb));

    // ---- 3. Shape (MESH-040..045) ----
    let shape = ShapeAsset::from_slice(&files["meshes/shape_banner.glb"]).unwrap();
    assert!(shape.animation().is_some());
    assert!(shape.parts().iter().any(|p| p.behavior.face_camera_y));
    assert!(shape.parts().iter().any(|p| p.behavior.sway.is_some()));
    assert!(shape.collision(CollisionKind::Solid).is_some());
    assert!(shape.collision(CollisionKind::Climb).is_some());

    // ---- 4. Character (CHR-001..052) ----
    let skel = Skeleton::from_slice(&files["characters/hero/hero.skel.glb"]).unwrap();
    assert!(
        skel.joints()
            .iter()
            .any(|j| j.scale_in_parent_space && j.rest.scale != [1.0; 3])
    );

    let timeline = Timeline::from_slice(&files["characters/hero/hero.timeline.glb"]).unwrap();
    timeline.check_skeleton(&skel).unwrap();
    assert!(
        timeline
            .channels()
            .iter()
            .any(|c| c.keys_per_second == Some(30.0))
    );
    assert!(
        timeline
            .channels()
            .iter()
            .any(|c| c.keys_per_second == Some(15.0))
    );
    assert!(timeline.channels().iter().any(|c| c.keys_per_second.is_none()));
    assert!(
        timeline
            .channels()
            .iter()
            .any(|c| matches!(c.keys, ChannelKeys::Translation(_)))
    );
    assert!(
        timeline
            .channels()
            .iter()
            .any(|c| matches!(c.keys, ChannelKeys::Rotation(_)))
    );
    assert!(
        timeline
            .channels()
            .iter()
            .any(|c| matches!(c.keys, ChannelKeys::Scale(_)))
    );

    let clip_table = clips::parse(&files["characters/hero/hero.csclips"]).unwrap();
    assert!(
        clip_table.check_timeline(&timeline).is_empty(),
        "synthetic clips must lie within their timeline"
    );
    assert!(clip_table.clips().len() >= 5);
    assert!(clip_table.clips().iter().any(|c| c.loop_mode == LoopMode::Wrap));
    assert!(
        clip_table
            .clips()
            .iter()
            .any(|c| c.loop_mode == LoopMode::PauseBlend)
    );
    for kind in EventKind::ALL {
        assert!(
            clip_table
                .clips()
                .iter()
                .any(|c| c.events.iter().any(|e| e.kind == kind)),
            "missing clip event kind {kind:?}"
        );
    }
    assert!(clip_table.by_name("upper_wave").is_some());
    assert!(clip_table.by_name("upper_salute").is_some());

    let upper = part::read(&files["characters/hero/upper.part.glb"]).unwrap();
    let lower = part::read(&files["characters/hero/lower.part.glb"]).unwrap();
    let head = part::read(&files["characters/hero/head.part.glb"]).unwrap();
    let col_part = part::read(&files["characters/hero/collision.part.glb"]).unwrap();
    assert!(upper.lods[0].as_ref().unwrap()[0].joints.len() >= 2);
    assert!(lower.static_normals);
    assert!(upper.check_skeleton(&skel).is_empty());
    assert!(lower.check_skeleton(&skel).is_empty());
    assert!(head.check_skeleton(&skel).is_empty());
    assert!(col_part.check_skeleton(&skel).is_empty());

    let sword = plug::parse(&files["characters/hero/sword.csplug"]).unwrap();
    assert_eq!(sword.trail.unwrap().steps, 8);
    assert!(asset_ids.contains(sword.mesh.as_deref().unwrap()));
    assert!(asset_ids.contains(sword.effect_mesh.as_deref().unwrap()));

    let simple_cloak = plug::parse(&files["characters/hero/cloak_simple.csplug"]).unwrap();
    assert!(matches!(
        simple_cloak.cloak.as_ref().unwrap().model,
        CloakModel::Simple
    ));
    assert!(asset_ids.contains(simple_cloak.cloak.as_ref().unwrap().grid.as_str()));

    let cloth_cloak = plug::parse(&files["characters/hero/cloak_cloth.csplug"]).unwrap();
    let CloakModel::Cloth(cloth) = &cloth_cloak.cloak.as_ref().unwrap().model else {
        panic!("expected cloth model");
    };
    assert_eq!(cloth.cloth_lods, [0]);
    assert!(asset_ids.contains(cloth_cloak.cloak.as_ref().unwrap().grid.as_str()));

    let chr = descriptor::parse(&files["characters/hero/hero.cschr"]).unwrap();
    assert!(chr.lod.is_some());
    assert!(chr.layers.lower.is_some() && chr.layers.upper.is_some());
    assert!(chr.parts.len() >= 2);
    assert!(chr.plugs.len() >= 3);
    let report = CharacterSet::new(&chr, &skel)
        .with_part("upper", &upper)
        .with_part("lower", &lower)
        .with_part("head", &head)
        .with_part("collision", &col_part)
        .with_plug("right_hand", &sword)
        .with_plug("back", &simple_cloak)
        .with_plug("mantle", &cloth_cloak)
        .check();
    assert!(
        report.is_ok(),
        "unexpected CharacterSet issues: {:?}",
        report.issues
    );

    // ---- 5. Profile & tables ----
    let profile_source = FolderSource::new(dir.path());
    let profile = Profile::load(
        &profile_source,
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
    )
    .unwrap();
    let slot_names = |key| {
        profile
            .list(key)
            .unwrap()
            .iter()
            .map(|value| match value {
                ProfileValue::Str(name) => name.as_str(),
                other => panic!("unexpected slot name: {other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let part_slots = slot_names(looks::PART_SLOTS);
    let plug_slots = slot_names(looks::PLUG_SLOTS);
    assert_eq!(part_slots, cs_testdata::PART_SLOTS);
    assert_eq!(plug_slots, cs_testdata::PLUG_SLOTS);
    chr.check_part_slots(&part_slots).unwrap();
    chr.check_plug_slots(&plug_slots).unwrap();

    let read_table = |name| {
        let path = format!("tables/{name}.toml");
        let bytes = compile_table(&profile, name, &path, &files[&path]);
        Table::from_bytes(&bytes).unwrap()
    };
    let items = read_table(items::ITEMS);
    let equipment_slots = read_table(items::EQUIPMENT_SLOTS);
    let item_looks = read_table(items::ITEM_LOOKS);
    for (item, model, slot, key, plug) in [
        (1001u32, 1u32, 0u32, "right_hand", "characters/hero/sword.csplug"),
        (2001, 2, 1, "back", "characters/hero/cloak_simple.csplug"),
        (2002, 3, 2, "mantle", "characters/hero/cloak_cloth.csplug"),
    ] {
        let row = items.get(item).unwrap();
        assert_eq!(row.get("model"), Some(Value::UInt(u64::from(model))));
        assert_eq!(
            row.get("slots"),
            Some(Value::List(vec![Value::UInt(u64::from(slot))]))
        );
        assert_eq!(
            equipment_slots.get(slot).unwrap().get("key"),
            Some(Value::Str(key))
        );
        let look = item_looks.get(model).unwrap();
        assert_eq!(look.get("model"), row.get("model"));
        assert_eq!(look.get("plug"), Some(Value::Asset(plug)));
        assert!(asset_ids.contains(plug));
    }
}

fn compile_table(profile: &Profile, name: &str, path: &str, bytes: &[u8]) -> Vec<u8> {
    source::compile_format(
        profile.tables().schema(name).unwrap(),
        path,
        bytes,
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions {
            table_name: Some(name.into()),
            ..SourceOptions::default()
        },
    )
    .unwrap()
    .bytes
}

#[test] // Acceptance: every asset validates and a complete signed release composes via cs-pack-core
fn t_pkg_080_every_asset_validates_and_full_release_composes() {
    let pkg_dir = TempDir::new().unwrap();
    let store_dir = TempDir::new().unwrap();
    cs_testdata::generate(pkg_dir.path()).unwrap();

    let files = walk_files(pkg_dir.path());
    let rules = FolderRules::default();
    let profile_source = FolderSource::new(pkg_dir.path());
    let profile = Profile::load(
        &profile_source,
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
    )
    .unwrap();

    let limits = Limits::default();
    let store = BlobStore::new(store_dir.path(), limits);
    let mut builder = PackageBuilder::new(
        &store,
        cs_testdata::PACKAGE_NAME.parse().unwrap(),
        Version::parse(cs_testdata::PACKAGE_VERSION).unwrap(),
    );
    builder.set_profile_api(profile.manifest().map(|m| m.profile_api.major));

    let mut compiled_assets: Vec<(AssetId, AssetKind, u32, Role, Vec<u8>, bool)> = Vec::new();
    for (rel, bytes) in &files {
        if rel == "package.toml"
            || rel.starts_with("world-inputs/")
            || rel.ends_with(".terrain.toml")
            || rel.ends_with(".zone.toml")
        {
            continue;
        }
        let source_id: AssetId = rel.parse().unwrap();
        let kind = rules.kind_for(&source_id).unwrap();
        let role = match rel.as_str() {
            "tables/item_looks.toml" => Role::Client,
            _ => rules.role_for(&source_id),
        };
        let (final_id, data, already_compressed) = match kind {
            AssetKind::Texture => {
                if rel.ends_with(".cstexseq") {
                    texture::sequence::validate(bytes).unwrap();
                    (source_id, bytes.clone(), false)
                } else {
                    texture::validate(bytes).unwrap();
                    (source_id, bytes.clone(), true)
                }
            }
            AssetKind::Mesh => {
                let gltf = cs_formats::gltf::Gltf::from_slice(bytes).unwrap();
                if shape::is_shape(gltf.document()) {
                    shape::validate(bytes).unwrap();
                } else if rel.contains("collision") {
                    collision::validate(bytes).unwrap();
                } else {
                    mesh::validate(bytes).unwrap();
                }
                (source_id, bytes.clone(), false)
            }
            AssetKind::Skeleton => {
                skeleton::validate(bytes).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Animation => {
                character::validate_animation(bytes).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Part => {
                part::validate(bytes).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Plug => {
                plug::validate(bytes).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Character => {
                descriptor::validate(bytes).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Profile | AssetKind::Zone => (source_id, bytes.clone(), false),
            AssetKind::Environment => {
                environment::validate(rel, bytes, environment::DEFAULT_DAY_LENGTH).unwrap();
                (source_id, bytes.clone(), false)
            }
            AssetKind::Table => {
                let name = rel
                    .strip_prefix("tables/")
                    .unwrap()
                    .strip_suffix(".toml")
                    .unwrap();
                let compiled = compile_table(&profile, name, rel, bytes);
                table::validate(&compiled).unwrap();
                (
                    cs_profile::compiled_table_id(name).parse().unwrap(),
                    compiled,
                    false,
                )
            }
            other => panic!("unexpected kind {other}"),
        };
        let format = match kind {
            AssetKind::Mesh => mesh::FORMAT_VERSION,
            AssetKind::Part => part::FORMAT_VERSION,
            AssetKind::Plug => plug::FORMAT_VERSION,
            _ => 1,
        };
        compiled_assets.push((final_id, kind, format, role, data, already_compressed));
    }

    // The world source files and their derived textures come through the actual compiler.
    let cli_store_dir = TempDir::new().unwrap();
    let (cli_store, cli_manifest) = compile_fixture(pkg_dir.path(), cli_store_dir.path());
    for entry in cli_manifest
        .assets()
        .iter()
        .filter(|entry| {
            matches!(entry.kind, AssetKind::Terrain | AssetKind::Zone)
                || (entry.kind == AssetKind::Texture && entry.id.as_str().starts_with("terrain/"))
        })
        .filter(|entry| !entry.id.as_str().ends_with(zone_server::SUFFIX))
    {
        let data = cli_store.read_asset(entry).unwrap();
        match entry.kind {
            AssetKind::Terrain => terrain::validate(&data).unwrap(),
            AssetKind::Zone => cs_formats::zone::validate(&data).unwrap(),
            AssetKind::Texture => texture::validate(&data).unwrap(),
            other => panic!("unexpected world kind {other}"),
        }
        compiled_assets.push((
            entry.id.clone(),
            entry.kind,
            entry.format,
            entry.role,
            data,
            entry.kind == AssetKind::Texture,
        ));
    }

    for (id, kind, format, role, bytes, already_compressed) in &compiled_assets {
        builder
            .add_asset(PackageAsset {
                id: id.clone(),
                kind: *kind,
                format: *format,
                role: *role,
                bytes,
                already_compressed: *already_compressed,
            })
            .unwrap();
    }
    let (manifest, manifest_hash) = builder.build().unwrap();
    assert_eq!(manifest.assets().len(), COMPILED_ASSETS);

    // Compose, sign, and verify a release containing `test.synthetic@1.0.0`.
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "synthetic-test".parse().unwrap(),
            channel: Channel::default(),
            release: NonZeroU64::new(1).unwrap(),
        },
        OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash,
        }],
        ClientVersions {
            minimum: Version::new(0, 0, 0),
            recommended: Version::new(0, 0, 0),
        },
    )
    .unwrap();
    let release_frame = release.encode_zstd(&limits).unwrap();
    let secret = SecretKey::generate().unwrap();
    let sig_bytes = sign_release(&release_frame, &[&secret]).unwrap();
    let pubkey = secret.public_key();
    let realm_toml = format!(
        concat!(
            "id = \"synthetic-test\"\n",
            "name = \"Synthetic Test\"\n",
            "content_url = \"https://content.example.invalid\"\n",
            "content_keys = [{{ id = \"{}\", key = \"{}\" }}]\n",
            "build_url = \"https://builds.example.invalid\"\n",
            "build_keys = []\n",
            "channel = \"live\"\n",
            "[login]\n",
            "host = \"127.0.0.1\"\n",
            "port = 15100\n",
        ),
        pubkey.id(),
        STANDARD.encode(pubkey.as_bytes()),
    );
    let realm = Realm::parse(realm_toml.as_bytes(), false).unwrap();
    let history = ReleaseHistory::open(store_dir.path().join("history.json")).unwrap();
    let mut supported = SupportedFormats::new();
    for kind in [
        AssetKind::Texture,
        AssetKind::Skeleton,
        AssetKind::Animation,
        AssetKind::Character,
        AssetKind::Profile,
        AssetKind::Table,
        AssetKind::Terrain,
        AssetKind::Zone,
        AssetKind::Environment,
    ] {
        supported.support(kind, 1..=1);
    }
    supported.support(AssetKind::Mesh, 1..=mesh::FORMAT_VERSION);
    supported.support(AssetKind::Part, 1..=part::FORMAT_VERSION);
    supported.support(AssetKind::Plug, 2..=plug::FORMAT_VERSION);

    let verified = verify_release(&release_frame, &sig_bytes, &realm, &history, &store, &supported).unwrap();
    let resolver = verified.resolver();
    assert!(
        !resolver.assets_for(Role::Client).any(|asset| asset
            .entry()
            .id
            .as_str()
            .ends_with(zone_server::SUFFIX))
    );
    assert_eq!(
        resolver
            .assets_for(Role::Server)
            .filter(|asset| asset.entry().id.as_str().ends_with(zone_server::SUFFIX))
            .count(),
        2
    );

    let resolved_count = verified.resolver().assets_for(Role::Both).count();
    assert_eq!(resolved_count, COMPILED_ASSETS);
    for asset in verified.resolver().assets_for(Role::Both) {
        let data = verified.resolver().read(&asset.entry().id).unwrap();
        assert_eq!(data.len() as u64, asset.entry().size);
    }
}

#[test] // Acceptance: real `cs-pack build` + `cs-pack release` on all kinds cs-pack currently validates
fn t_pkg_090_cs_pack_cli_accepts_all_currently_validated_kinds() {
    let full_dir = TempDir::new().unwrap();
    let stage_dir = TempDir::new().unwrap();
    let store_dir = TempDir::new().unwrap();

    cs_testdata::generate(full_dir.path()).unwrap();

    // Stage the profile, gameplay tables, textures and meshes. The full CLI test
    // covers item looks with their plugs and the world tables with their source inputs.
    let rules = FolderRules::default();
    let mut staged_assets = 0usize;
    for (rel, bytes) in walk_files(full_dir.path()) {
        let include = if rel == "package.toml" {
            true
        } else if rel.starts_with("world-inputs/")
            || matches!(rel.as_str(), "tables/zones.toml" | "tables/item_looks.toml")
        {
            false
        } else {
            let id: AssetId = rel.parse().unwrap();
            matches!(
                rules.kind_for(&id),
                Some(AssetKind::Profile | AssetKind::Table | AssetKind::Texture | AssetKind::Mesh)
            )
        };
        if include {
            let dst = stage_dir.path().join(&rel);
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::write(&dst, bytes).unwrap();
            if rel != "package.toml" {
                staged_assets += 1;
            }
        }
    }
    assert_eq!(staged_assets, 52);

    let stage_str = stage_dir.path().to_str().unwrap();
    let store_str = store_dir.path().to_str().unwrap();

    let build = run_cs_pack(&["build", stage_str, "--out", store_str]);
    assert!(
        build.status.success(),
        "cs-pack build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let release = run_cs_pack(&[
        "release",
        "--out",
        store_str,
        "--realm",
        "synthetic-test",
        "--channel",
        "live",
        "--number",
        "1",
        "--created",
        "2026-01-01T00:00:00Z",
        "--package",
        "test.synthetic@1.0.0",
    ]);
    assert!(
        release.status.success(),
        "cs-pack release failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&release.stdout),
        String::from_utf8_lossy(&release.stderr)
    );

    let inspect = run_cs_pack(&["inspect", store_str, "--release", "live"]);
    assert!(inspect.status.success());
    let stdout = String::from_utf8(inspect.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1 + staged_assets);
}

#[test]
fn t_pkg_090_cs_pack_cli_builds_and_releases_full_synthetic_package() {
    let pkg_dir = TempDir::new().unwrap();
    let store_dir = TempDir::new().unwrap();

    let inventory = cs_testdata::generate(pkg_dir.path()).unwrap();
    let (store, manifest) = compile_fixture(pkg_dir.path(), store_dir.path());
    let mut manifest_counts = BTreeMap::new();
    for entry in manifest.assets() {
        *manifest_counts.entry(entry.kind.as_str()).or_insert(0) += 1;
    }
    assert_eq!(manifest_counts, inventory.counts);
    for (name, role) in [
        (items::ITEMS, Role::Both),
        (items::EQUIPMENT_SLOTS, Role::Both),
        (items::ITEM_LOOKS, Role::Client),
    ] {
        let id = cs_profile::compiled_table_id(name);
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == id)
            .unwrap();
        assert_eq!(entry.kind, AssetKind::Table);
        assert_eq!(entry.role, role);
    }
    assert_world(&store, &manifest, terrain::LayerBlend::Over);
    let store_str = store_dir.path().to_str().unwrap();

    let release = run_cs_pack(&[
        "release",
        "--out",
        store_str,
        "--realm",
        "synthetic-test",
        "--channel",
        "live",
        "--number",
        "1",
        "--created",
        "2026-01-01T00:00:00Z",
        "--package",
        "test.synthetic@1.0.0",
    ]);
    assert!(
        release.status.success(),
        "cs-pack release failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&release.stdout),
        String::from_utf8_lossy(&release.stderr)
    );

    let inspect = run_cs_pack(&["inspect", store_str, "--release", "live"]);
    assert!(inspect.status.success());
    let stdout = String::from_utf8(inspect.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1 + COMPILED_ASSETS);

    // Layer blend is a terrain-wide setting. Rebuild the same fixture with the other mode.
    let source = pkg_dir.path().join("terrain/synthetic.terrain.toml");
    let recipe = fs::read_to_string(&source)
        .unwrap()
        .replace("layer_blend = \"over\"", "layer_blend = \"add\"");
    fs::write(&source, recipe).unwrap();
    let (store, manifest) = compile_fixture(pkg_dir.path(), store_dir.path());
    assert_world(&store, &manifest, terrain::LayerBlend::Add);
}

fn compile_fixture(folder: &Path, out: &Path) -> (BlobStore, PackageManifest) {
    let build = run_cs_pack(&["build", folder.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert!(
        build.status.success(),
        "cs-pack build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let store = BlobStore::new(out, Limits::default());
    let hash = fs::read_to_string(out.join("packages/test.synthetic/1.0.0.manifest")).unwrap();
    let manifest = PackageManifest::read(&store, hash.trim().parse().unwrap()).unwrap();
    (store, manifest)
}

fn assert_world(store: &BlobStore, manifest: &PackageManifest, blend: terrain::LayerBlend) {
    assert_eq!(manifest.assets().len(), COMPILED_ASSETS);
    let asset = |id: &str, kind: AssetKind| {
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == id)
            .unwrap();
        assert_eq!(entry.kind, kind);
        assert_eq!(entry.role, Role::Both);
        store.read_asset(entry).unwrap()
    };

    let terrain_id = "terrain/synthetic.csterrain";
    let terrain = terrain::read(&asset(terrain_id, AssetKind::Terrain)).unwrap();
    assert_eq!(terrain.header.samples_per_side, 33);
    assert_eq!(terrain.header.layer_blend, blend);
    assert_eq!(terrain.tiles.unwrap().len(), 2);
    assert!(
        terrain
            .cells
            .iter()
            .any(|cell| cell.tiles == [0, 1] && !cell.colour_map_cell)
    );
    for id in &terrain.colour_map.unwrap().records {
        texture::validate(&asset(id, AssetKind::Texture)).unwrap();
    }
    let light_map = terrain.light_map.unwrap();
    let bytes = asset(&light_map.texture, AssetKind::Texture);
    let baked = texture::read(&bytes).unwrap().info();
    assert_eq!((baked.width, baked.height), (64, 64));
    assert_eq!(
        baked.payload,
        texture::Payload::Native(texture::PixelFormat::Rgba8)
    );
    let water = terrain.water.unwrap();
    assert_eq!(
        water.iter().map(|body| body.kind).collect::<Vec<_>>(),
        [terrain::WaterKind::River, terrain::WaterKind::Pond]
    );

    let zone_id = "zones/synthetic.cszone";
    let zone = Zone::from_slice(&asset(zone_id, AssetKind::Zone)).unwrap();
    assert_eq!(zone.header.terrain, terrain_id);
    assert_eq!(zone.objects.len(), 2);
    assert_eq!(zone.shapes, ["meshes/shape_banner.glb"]);
    assert!(zone.faces.iter().any(|face| face.wall));
    assert!(zone.faces.iter().any(|face| !face.wall));
    assert!(zone.arrival.is_some());
    assert_eq!(zone.areas.len(), 2);
    assert_eq!(zone.lights.len(), 2);
    assert_eq!(zone.flags.len(), 1);
    assert_eq!(zone.birds.len(), 1);

    let env_id = "environment/synthetic.csenv";
    let env = environment::parse(
        env_id,
        &asset(env_id, AssetKind::Environment),
        environment::DEFAULT_DAY_LENGTH,
    )
    .unwrap();
    assert_eq!(env.weather.presets.len(), 3);
    assert_eq!(env.changes.len(), 4);

    let bytes = asset("tables/zones.cstbl", AssetKind::Table);
    let table = Table::from_bytes(&bytes).unwrap();
    assert_eq!(table.rows().len(), 2);
    assert_eq!(
        table.get(1u32).unwrap().get("minimap_label"),
        Some(Value::Text("zone.synthetic.minimap_label"))
    );
    assert_eq!(table.get(2u32).unwrap().get("minimap_label"), Some(Value::Null));
}

// T-ZON-12/T-ZON-13: the fixture has two hosted zones; server data stays out of the client asset set.
#[test]
fn t_zon_12_server_zone_fixture_build_and_rejections() {
    let pkg_dir = TempDir::new().unwrap();
    let store_dir = TempDir::new().unwrap();
    let pkg = pkg_dir.path();
    cs_testdata::generate(pkg).unwrap();
    let (store, manifest) = compile_fixture(pkg, store_dir.path());

    let id = "zones/synthetic.cszsrv";
    let entry = manifest
        .assets()
        .iter()
        .find(|entry| entry.id.as_str() == id)
        .unwrap();
    assert_eq!(entry.kind, AssetKind::Zone);
    assert_eq!(entry.role, Role::Server);
    let format = ZoneServer::from_slice(&store.read_asset(entry).unwrap()).unwrap();
    assert_eq!(
        format.binds.iter().map(|bind| bind.nation).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(format.warps.len(), 2);
    assert!(matches!(format.warps[0].trigger, Some(WarpTrigger::Rects { .. })));
    assert!(matches!(
        format.warps[1].trigger,
        Some(WarpTrigger::Circle { .. })
    ));
    assert!(format.warps.iter().all(|warp| warp.to_zone == 2));

    let build = || {
        run_cs_pack(&[
            "build",
            pkg.to_str().unwrap(),
            "--out",
            store_dir.path().to_str().unwrap(),
        ])
    };
    let assert_failed = |expected: &str| {
        let output = build();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && stderr.contains(expected), "{stderr}");
    };
    let path = pkg.join(id);
    let original = fs::read_to_string(&path).unwrap();
    let minimum = "format = 1\nstart = { position = [4, 0, 4], heading = 0 }\n";
    // Give the spawn a valid template so this fixture can exercise terrain validation.
    fs::write(pkg.join("tables/npc_templates.toml"), "[[row]]\nid = 1\n").unwrap();
    fs::write(pkg.join("tables/npc_combat.csv"), "id\n1\n").unwrap();
    for (source, expected) in [
        ("CSBZ", "zones/synthetic.cszsrv"),
        (
            &original.replacen("to_zone = 2", "to_zone = 3", 1),
            "warp[0].to_zone: missing key 3",
        ),
        (
            &format!("{minimum}walk_grid = 'zones/missing.cswalk'"),
            "walk_grid: missing asset",
        ),
        (
            &format!("{original}\n[[spawn]]\ntemplate = 1\nposition = [-1, 0, 4]\n"),
            "spawn[0].position: point is outside terrain",
        ),
    ] {
        fs::write(&path, source).unwrap();
        assert_failed(expected);
    }
    fs::write(
        &path,
        format!("{original}\n[[spawn]]\ntemplate = 1\nposition = [4, 0, 4]\n"),
    )
    .unwrap();
    assert!(build().status.success());

    let table = pkg.join("tables/zones.toml");
    let rows = fs::read_to_string(&table).unwrap();
    fs::write(
        &table,
        rows.replace(
            "server = \"zones/synthetic.cszsrv\"",
            "server = \"zones/synthetic.cszone\"",
        ),
    )
    .unwrap();
    assert_failed("row 1 column server: expected a .cszsrv asset");
    fs::write(&table, format!("{rows}\npreload = [\"{id}\"]\n")).unwrap();
    assert_failed("column preload[0]: zones/synthetic.cszsrv is a server asset");
    fs::write(&table, rows).unwrap();

    let descriptor = pkg.join("package.toml");
    let package = fs::read_to_string(&descriptor).unwrap();
    fs::write(&descriptor, format!("{package}\nboth = [\"zones/*.cszsrv\"]\n")).unwrap();
    assert_failed(".cszsrv requires role server (found both)");
}
