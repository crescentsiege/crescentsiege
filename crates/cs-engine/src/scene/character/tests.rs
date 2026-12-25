//! A UI preview's character read off the frame thread and built from memory (ENG-041, ENG-042).

use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

use cs_pack_core::{AssetId, Limits};
use cs_platform::config::{Player as SettingsPlayer, Registry};
use cs_render::{
    GpuDevice,
    settings::{RenderSettings, config_keys},
};
use cs_world::items::outfit::Outfit;
use cs_world::looks::{Appearance, LookSource, LooksTable};

use super::{AnimationSource, Character, OutfitReader, OutfitReads, Textures};
use crate::assets::{Assets, ReleaseProfile, RuntimeProfile, read_log, supported_formats};

const PLAYER: &str = "looks/1.cschr";

/// Synthetic assets with the looks fixture, on a headless device.
fn assets() -> (tempfile::TempDir, Assets) {
    let (folder, assets, _) = assets_with(|_| {});
    (folder, assets)
}

/// [`assets`] with `add`'s files written over the looks fixture, and the render options its settings give.
fn assets_with(add: impl FnOnce(&std::path::Path)) -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
    let folder = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_looks(folder.path()).unwrap();
    add(folder.path());
    let resolver = Arc::new(
        cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap(),
    );
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let config = Registry::<SettingsPlayer>::new(config_keys())
        .unwrap()
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let settings = RenderSettings::from_config(&config).unwrap();
    let options = settings.render_options(profile.render);
    let assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &settings).unwrap();
    (folder, assets, options)
}

/// What a preview's pool task reads for the synthetic player with face and hair 7: its descriptor, animation and
/// outfit, and every piece the outfit may draw.
struct Read {
    descriptor: cs_formats::character::descriptor::Character,
    animation: Arc<AnimationSource>,
    outfit: Outfit,
    reads: OutfitReads,
}

fn read(reader: &OutfitReader) -> Read {
    let id: AssetId = PLAYER.parse().unwrap();
    let descriptor = reader.descriptor(&id).unwrap();
    let animation = reader.animation(&descriptor).unwrap();
    let profile = reader.profile();
    let source = ReleaseProfile(reader.resolver());
    let looks = LooksTable::open_from(profile.profile.tables(), &source).unwrap();
    let items = profile.client_items(&source).unwrap();
    let player = LookSource::Player {
        race_class_look: Some(1),
        appearance: Appearance {
            face: Some(7),
            hair: Some(7),
        },
        form: None,
    };
    let outfit = looks
        .dress(&items, player, &[], &descriptor, animation.skeleton())
        .unwrap();
    let reads = reader.outfit(&descriptor, &outfit);
    Read {
        descriptor,
        animation: Arc::new(animation),
        outfit,
        reads,
    }
}

fn build(assets: &mut Assets, read: &Read, failed: &BTreeSet<String>) -> crate::assets::Result<Character> {
    Character::build_outfit(
        assets,
        &PLAYER.parse().unwrap(),
        read.descriptor.clone(),
        Arc::clone(&read.animation),
        read.outfit.clone(),
        &read.reads,
        failed,
    )
}

fn part(character: &Character, slot: &str) -> Option<String> {
    character
        .part_slots()
        .find(|(name, _)| *name == slot)
        .and_then(|(_, id)| Some(id?.as_str().to_owned()))
}

/// ENG-041, ENG-042: a preview's character is read on another thread (its descriptor, animation, parts and plugs) and
/// built on the calling thread from memory: the build reads nothing from the release and waits for no texture, which
/// is still loading when it returns. Once the textures are uploaded, every piece is ready and none failed.
#[test]
fn eng_041_a_preview_character_read_on_a_worker_is_built_without_reading_or_waiting() {
    let (_folder, mut assets) = assets();
    let reader = OutfitReader::new(&assets);
    let (read, worker_reads) = std::thread::spawn(move || read_log::record(|| read(&reader)))
        .join()
        .unwrap();
    for id in [
        PLAYER,
        "looks/parts/face07.part.glb",
        "looks/parts/hair07.part.glb",
    ] {
        assert!(
            worker_reads.iter().any(|read| read == id),
            "{id} not read: {worker_reads:?}"
        );
    }

    let (built, frame_reads) = read_log::record(|| build(&mut assets, &read, &BTreeSet::new()));
    assert!(frame_reads.is_empty(), "the build read {frame_reads:?}");
    let character = built.unwrap();
    assert_eq!(
        part(&character, "face").as_deref(),
        Some("looks/parts/face07.part.glb")
    );
    assert_eq!(
        part(&character, "hair").as_deref(),
        Some("looks/parts/hair07.part.glb")
    );
    assert_eq!(
        character.failed_pieces(),
        None,
        "the build waited for its textures"
    );
    let parts_loading = character
        .parts
        .list()
        .filter_map(|(_, part)| part)
        .any(|part| part.textures.iter().any(Textures::loading));
    assert!(parts_loading, "the build waited for its parts' textures");

    let deadline = Instant::now() + Duration::from_secs(30);
    let failed = loop {
        assets.upload_pending().unwrap();
        if let Some(failed) = character.failed_pieces() {
            break failed;
        }
        assert!(Instant::now() < deadline, "the textures did not finish");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(failed, BTreeSet::new());
    character.check().unwrap();
}

/// ENG-041 (ENT-092): built again with a worn piece listed as failed, the preview's character wears its slot's default
/// in its place, as a character loaded in place does when the piece fails; a piece that is its slot's own default
/// fails the build. Neither build reads anything.
#[test]
fn eng_041_a_failed_preview_piece_falls_back_to_its_default_from_memory() {
    let (_folder, mut assets) = assets();
    let reader = OutfitReader::new(&assets);
    let mut read = read(&reader);
    // A worn hair part other than the slot's default, as an equipped piece is.
    let worn = "looks/parts/hair00.part.glb".to_owned();
    read.outfit.parts.insert("hair".into(), worn.clone());
    read.reads = reader.outfit(&read.descriptor, &read.outfit);
    let default = read.outfit.default_parts.get("hair").cloned();
    let (built, reads) = read_log::record(|| build(&mut assets, &read, &BTreeSet::from([worn.clone()])));
    assert!(reads.is_empty(), "the build read {reads:?}");
    let character = built.unwrap();
    assert_ne!(default.as_deref(), Some(worn.as_str()));
    assert_eq!(part(&character, "hair"), default);

    let body = read.outfit.parts["upper"].clone();
    assert_eq!(read.outfit.default_parts.get("upper"), Some(&body));
    let (built, reads) = read_log::record(|| build(&mut assets, &read, &BTreeSet::from([body])));
    assert!(reads.is_empty(), "the build read {reads:?}");
    assert!(built.is_err());
}

/// How many full-detail hand-item meshes and how many character draws `character` prepares for one full-detail
/// shot (IWN-023's area model, which GST-114A's create preview uses).
fn full_detail_draws(assets: &Assets, character: &mut Character) -> crate::assets::Result<(usize, usize)> {
    use crate::scene::{debug_draw::Lines, draw::Placement};

    let view = area_view(Duration::ZERO);
    assert!(view.full_detail);
    let drawer = cs_render::character::CharacterDrawer::new(&assets.gpu).unwrap();
    let mut lines = Lines::new(view.clip(), assets.gpu.device().limits().max_buffer_size);
    let draws = character.prepare(
        assets,
        &drawer,
        &view,
        Placement::default(),
        None,
        super::CharacterDrawContext {
            force_visible: true,
            lines: &mut lines,
            bench: None,
            shadow: None,
        },
    )?;
    let full = draws
        .iter()
        .filter(|draw| matches!(draw, super::CharacterFrameDraw::FullPlug(_)))
        .count();
    let characters = draws
        .iter()
        .filter(|draw| matches!(draw, super::CharacterFrameDraw::Character(_)))
        .count();
    Ok((full, characters))
}

/// The size of [`area_view`]'s target.
const AREA: cs_platform::window::PixelSize = cs_platform::window::PixelSize {
    width: 32,
    height: 32,
};

/// A full-detail shot of a model at the origin into an [`AREA`] target, `elapsed` after the last: IWN-023's area model,
/// which the inventory preview and GST-114A's create preview draw.
fn area_view(elapsed: Duration) -> crate::scene::draw::View {
    use crate::scene::{camera::Camera, draw::View};
    use cs_profile::engine::{items_ui::PreviewFilter, merchant_profile::PreviewLight};

    let camera = Camera {
        distance: 3.0,
        far: 6.0,
        yaw: std::f32::consts::PI,
        orthographic_height: Some(2.5),
        ..Camera::default()
    };
    let light = PreviewLight {
        position: [0.0, 2.0, 10.0],
        colour: 0xFFFF_FFFF,
        attenuation: 0.5,
        range: 100.0,
    };
    View::area_model(&camera, AREA, elapsed, [0.5; 3], light, PreviewFilter::Point)
}

/// GST-114A (Q-2278): a full-detail preview drawn while its hand item's mesh is still loading draws the character
/// without the item, with no error; once the mesh has loaded the item draws too.
#[test]
fn gst_114a_a_preview_drawn_before_its_hand_item_loads_draws_without_it() {
    let (_folder, mut assets) = assets();
    let reader = OutfitReader::new(&assets);
    let mut read = read(&reader);
    read.outfit.plugs.insert(
        "right_hand".into(),
        cs_world::items::outfit::OutfitPlug {
            asset: "characters/hero/sword.csplug".into(),
            joint: None,
            height_factor: None,
            visuals: Default::default(),
            cloak: None,
            attached_effect: None,
            emissive: None,
        },
    );
    read.reads = reader.outfit(&read.descriptor, &read.outfit);
    let mut character = build(&mut assets, &read, &BTreeSet::new()).unwrap();
    let loading = |character: &Character| {
        character.plugs.iter().any(|(_, plug)| {
            plug.as_ref()
                .is_some_and(|plug| matches!(&plug.attachment, super::Attachment::Mesh(mesh) if mesh.handle.asset().is_none()))
        })
    };
    assert!(loading(&character), "the hand item's mesh is still loading");

    let (items, characters) = full_detail_draws(&assets, &mut character).unwrap();
    assert_eq!(items, 0, "the item still loading is left out");
    assert!(characters > 0, "the character draws");

    let deadline = Instant::now() + Duration::from_secs(30);
    while loading(&character) {
        assets.upload_pending().unwrap();
        assert!(Instant::now() < deadline, "the hand item's mesh did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    let (items, _) = full_detail_draws(&assets, &mut character).unwrap();
    assert_eq!(items, 1, "the loaded item draws");
}

/// A hand item of [`gst_114a_iwn_023_weapons_switched_in_the_open_preview_draw_once_their_meshes_load`]: its plug,
/// the outfit slot it is worn in, the joint it is carried on and its mesh (`None` for a skeletal plug, which carries a
/// whole character of its own, CHR-035).
#[derive(Debug, Clone, Copy)]
struct Weapon {
    plug: &'static str,
    slot: &'static str,
    joint: &'static str,
    mesh: Option<&'static str>,
}

const ONE_HANDED: Weapon = Weapon {
    plug: "characters/hero/one_handed.csplug",
    slot: "right",
    joint: "hand_r",
    mesh: Some("meshes/one_handed.glb"),
};
const TWO_HANDED: Weapon = Weapon {
    plug: "characters/hero/two_handed.csplug",
    slot: "right",
    joint: "hand_r",
    mesh: Some("meshes/two_handed.glb"),
};
/// The synthetic skeleton has no left hand: the left-hand items ride on `spine`, as an outfit's shield joint would
/// carry them.
const SHIELD: Weapon = Weapon {
    plug: "characters/hero/shield.csplug",
    slot: "left",
    joint: "spine",
    mesh: Some("meshes/shield.glb"),
};
const BOW: Weapon = Weapon {
    plug: "characters/hero/bow.csplug",
    slot: "left",
    joint: "spine",
    mesh: None,
};

/// Writes the [`Weapon`]s' plugs, each mesh plug with a mesh of its own (the fixture's blade under its own ID, so that
/// each loads by itself), the bow carrying the synthetic hero.
fn write_weapons(root: &std::path::Path) {
    use cs_formats::character::plug::{ClipMapRow, JointRef, Plug, PlugClip};
    use cs_formats::mesh::TextureSource;

    let blade = std::fs::read(root.join("meshes/plug_blade.glb")).unwrap();
    for weapon in [ONE_HANDED, TWO_HANDED, SHIELD, BOW] {
        let joint = JointRef::Name(weapon.joint.into());
        let mut plug = match weapon.mesh {
            Some(mesh) => {
                std::fs::write(root.join(mesh), &blade).unwrap();
                let mut plug = Plug::new(mesh, joint);
                plug.material.texture = TextureSource::Single("textures/bc1_rgb_mips.ktx2".into());
                plug
            }
            None => {
                let idle = ClipMapRow {
                    from: 0,
                    to: 0,
                    slot: PlugClip::Index(0),
                    once: false,
                };
                Plug::skeletal("characters/hero/hero.cschr", joint, vec![idle])
            }
        };
        plug.scale = match weapon.plug {
            plug if plug == TWO_HANDED.plug => [1.0, 1.8, 1.0],
            plug if plug == BOW.plug => [0.3; 3],
            _ => [1.0; 3],
        };
        std::fs::write(root.join(weapon.plug), plug.to_toml()).unwrap();
    }
}

/// `base`'s outfit holding `weapons` in its hands, as an equipment change dresses it (the hand items in the `right`
/// and `left` slots, on their joints), with what a preview's pool task reads of it. The fixture's descriptor carries a
/// sword in `right_hand` of its own, which is left out, so that the hands hold only `weapons`.
fn wearing(reader: &OutfitReader, base: &Read, weapons: &[Weapon]) -> Read {
    use cs_formats::character::plug::JointRef;
    use cs_world::items::outfit::OutfitPlug;

    let mut outfit = base.outfit.clone();
    outfit.plugs.remove("right_hand");
    for weapon in weapons {
        outfit.plugs.insert(
            weapon.slot.into(),
            OutfitPlug {
                asset: weapon.plug.into(),
                joint: Some(JointRef::Name(weapon.joint.into())),
                height_factor: None,
                visuals: Default::default(),
                cloak: None,
                attached_effect: None,
                emissive: None,
            },
        );
    }
    let reads = reader.outfit(&base.descriptor, &outfit);
    Read {
        descriptor: base.descriptor.clone(),
        animation: Arc::clone(&base.animation),
        outfit,
        reads,
    }
}

/// The hand items `character` holds, by plug: whether each one's mesh is still loading (`None` for a plug with no
/// mesh of its own).
fn hands(character: &Character) -> std::collections::BTreeMap<String, Option<bool>> {
    character
        .plugs
        .iter()
        .filter(|(slot, _)| matches!(slot.as_str(), "right" | "left"))
        .filter_map(|(_, plug)| {
            let plug = plug.as_ref()?;
            let loading = match &plug.attachment {
                super::Attachment::Mesh(mesh) => Some(mesh.handle.asset().is_none()),
                _ => None,
            };
            Some((plug.id.clone(), loading))
        })
        .collect()
}

/// How many full-detail hand-item meshes and how many skinned draws with geometry (the body's pieces and a skeletal
/// plug's character) `character` prepares with `drawer` for [`area_view`].
fn hand_draws(
    assets: &Assets,
    drawer: &cs_render::character::CharacterDrawer,
    character: &mut Character,
) -> crate::assets::Result<(usize, usize)> {
    use crate::scene::{debug_draw::Lines, draw::Placement};

    let view = area_view(Duration::ZERO);
    let mut lines = Lines::new(view.clip(), assets.gpu.device().limits().max_buffer_size);
    let draws = character.prepare(
        assets,
        drawer,
        &view,
        Placement::default(),
        None,
        super::CharacterDrawContext {
            force_visible: true,
            lines: &mut lines,
            bench: None,
            shadow: None,
        },
    )?;
    let full = draws
        .iter()
        .filter(|draw| matches!(draw, super::CharacterFrameDraw::FullPlug(_)))
        .count();
    let skinned = draws
        .iter()
        .filter(|draw| matches!(draw, super::CharacterFrameDraw::Character(draw) if draw.has_geometry()))
        .count();
    Ok((full, skinned))
}

/// What a step of [`gst_114a_iwn_023_weapons_switched_in_the_open_preview_draw_once_their_meshes_load`] lets load
/// after its change is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Uploads {
    /// None: the next change comes while the meshes are still loading.
    Held,
    /// One frame's uploads, as far as the meshes have been read by then.
    One,
    /// A frame's uploads at a time, each frame drawn, until every hand item's mesh has loaded.
    All,
}

/// GST-114A (Q-2278), IWN-023: weapons equipped, swapped and taken off while the inventory's full-detail preview is
/// open, each change a new model built from memory with its plug meshes requested and still loading, as the preview
/// builds one for an equipment change (ENG-041): one-handed, one-handed with a shield, two-handed, a bow (a skeletal
/// plug, CHR-035) and none, over three rounds: letting every mesh load before the next change, changing again before
/// any has loaded, and with one frame's uploads between changes. Every frame after a change, and every frame while the
/// meshes load, draws with no error; a hand item's mesh is drawn from the first frame it has loaded and in no frame
/// before; the bow, which has no mesh to wait for, is drawn from its first frame, and the body in every frame.
#[test]
fn gst_114a_iwn_023_weapons_switched_in_the_open_preview_draw_once_their_meshes_load() {
    use crate::scene::draw::{Object, Preview, SceneRenderer};
    use Uploads::{All, Held, One};

    let (_folder, mut assets, options) = assets_with(write_weapons);
    let reader = OutfitReader::new(&assets);
    let base = read(&reader);
    let mut scene = SceneRenderer::new(&assets.gpu, options).unwrap();
    let drawer = cs_render::character::CharacterDrawer::new(&assets.gpu).unwrap();
    let model = |assets: &mut Assets, weapons: &[Weapon]| -> Object {
        let read = wearing(&reader, &base, weapons);
        Preview::Character(Box::new(build(assets, &read, &BTreeSet::new()).unwrap())).into()
    };
    let mut object = model(&mut assets, &[]);
    let Preview::Character(bare) = &mut object.preview else {
        unreachable!("the preview is a character");
    };
    let (none, body) = hand_draws(&assets, &drawer, bare).unwrap();
    assert_eq!(none, 0);
    assert!(body > 0, "the body draws");

    let rounds: [&[(&[Weapon], Uploads)]; 3] = [
        &[
            (&[ONE_HANDED], All),
            (&[ONE_HANDED, SHIELD], All),
            (&[TWO_HANDED], All),
            (&[BOW], All),
            (&[], All),
        ],
        &[
            (&[ONE_HANDED], Held),
            (&[TWO_HANDED], Held),
            (&[ONE_HANDED, SHIELD], Held),
            (&[TWO_HANDED], Held),
            (&[BOW, ONE_HANDED], Held),
            (&[SHIELD], Held),
            (&[], Held),
            (&[TWO_HANDED], All),
        ],
        &[
            (&[TWO_HANDED], One),
            (&[ONE_HANDED, SHIELD], One),
            (&[BOW], One),
            (&[SHIELD, ONE_HANDED], One),
            (&[TWO_HANDED], One),
            (&[], All),
        ],
    ];
    let mut frames = 0;
    let mut drawn_loading = BTreeSet::new();
    let mut drawn_loaded = BTreeSet::new();
    let mut changed_while_loading = 0;
    for (round, steps) in rounds.iter().enumerate() {
        for (step, &(weapons, uploads)) in steps.iter().enumerate() {
            let Preview::Character(shown) = &object.preview else {
                unreachable!("the preview is a character");
            };
            if hands(shown).values().any(|loading| *loading == Some(true)) {
                changed_while_loading += 1;
            }
            // The equipment change: the model of the new outfit replaces the one drawn.
            object = model(&mut assets, weapons);
            let mut uploaded = 0;
            loop {
                let label = format!("round {round}, change {step} ({weapons:?}), after {uploaded} uploads");
                // The preview's frame, as IWN-023 draws it.
                let prepared = scene
                    .prepare_lit(
                        AREA,
                        &assets,
                        std::slice::from_mut(&mut object),
                        &area_view(Duration::from_millis(16)),
                    )
                    .unwrap_or_else(|error| panic!("{label}: the frame failed: {error}"));
                drop(prepared.into_texture());
                frames += 1;
                let Preview::Character(shown) = &mut object.preview else {
                    unreachable!("the preview is a character");
                };
                let held = hands(shown);
                let mut plugs: Vec<_> = held.keys().cloned().collect();
                let mut worn: Vec<_> = weapons.iter().map(|weapon| weapon.plug.to_owned()).collect();
                plugs.sort();
                worn.sort();
                assert_eq!(plugs, worn, "{label}: the hands hold what was equipped");
                let (full, skinned) = hand_draws(&assets, &drawer, shown).unwrap();
                let loaded = held.values().filter(|loading| **loading == Some(false)).count();
                assert_eq!(
                    full, loaded,
                    "{label}: {held:?}: the hand items drawn are those loaded"
                );
                let bow = held.contains_key(BOW.plug);
                assert_eq!(
                    skinned,
                    body + usize::from(bow),
                    "{label}: the body and the bow draw"
                );
                for (plug, loading) in &held {
                    match loading {
                        Some(true) => drawn_loading.insert(plug.clone()),
                        Some(false) => drawn_loaded.insert(plug.clone()),
                        None => false,
                    };
                }
                let loading = held.values().any(|loading| *loading == Some(true));
                if uploads == Held || (uploads == One && uploaded == 1) || !loading {
                    break;
                }
                assert!(
                    uploaded < 15_000,
                    "{label}: the hand items' meshes did not finish"
                );
                std::thread::sleep(Duration::from_millis(2));
                assets.upload_pending().unwrap();
                uploaded += 1;
            }
            if uploads == All {
                let Preview::Character(shown) = &object.preview else {
                    unreachable!("the preview is a character");
                };
                assert!(hands(shown).values().all(|loading| *loading != Some(true)));
            }
        }
    }
    let meshes: BTreeSet<_> = [ONE_HANDED, TWO_HANDED, SHIELD]
        .map(|weapon| weapon.plug.to_owned())
        .into();
    assert_eq!(
        drawn_loading, meshes,
        "each mesh weapon was drawn while still loading"
    );
    assert_eq!(drawn_loaded, meshes, "each mesh weapon was drawn once loaded");
    assert!(
        changed_while_loading >= 5,
        "only {changed_while_loading} changes came while a mesh was loading"
    );
    assert!(frames > 20, "{frames} frames");
}
