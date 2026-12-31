use cs_formats::{
    character::{
        Joint, JointTransform,
        descriptor::PlugEntry,
        plug::{JointRef, Plug},
        skeleton::IDENTITY,
    },
    table::{
        NoResolver, SourceFormat,
        source::{SourceOptions, compile_format},
    },
};
use cs_profile::{
    MemorySource, compiled_table_id,
    engine::{
        engine_tables,
        items::{EQUIPMENT_SLOTS, ITEM_LOOKS, ITEM_VARIANTS, ITEMS},
        profile_schema,
    },
};
use glam::Vec3;

use super::*;
use crate::{
    effects::glow::{WeaponVisuals, melee_hit_request},
    items::{
        ItemAudience, ItemCatalog, ItemProfile, ItemValue,
        outfit::{Outfit, OutfitEffectPlug, OutfitSounds},
    },
};

struct Fixture {
    looks: LooksTable,
    items: ItemCatalog,
    descriptor: Character,
    skeleton: Skeleton,
}

impl Fixture {
    fn new() -> Self {
        Self::with_items("")
    }

    /// The fixture with `items` appended to `profile/items.toml`.
    fn with_items(items: &str) -> Self {
        let mut source = MemorySource::new()
            .with(
                "profile/profile.toml",
                r#"
name = 'outfit-test'
version = '1.0.0'
profile_api = '3.0'
[parts]
values = ['items', 'looks', 'audio']
"#,
            )
            .with(
                "profile/looks.toml",
                r#"
plug_reference_height = 2.0
[[wear_overlays]]
at_most = 0.3
texture = 'wear_hard.ktx2'
[[wear_overlays]]
at_most = 0.7
texture = 'wear_soft.ktx2'
"#,
            )
            .with("profile/audio.toml", "blow_sound = 9")
            .with(
                "profile/items.toml",
                format!(
                    r#"
variant_divisor = 10
[[upgrade_glows]]
min_upgrade = 5
glow_effect = 12
trail_colour = [4, 3, 2, 1]
{items}"#
                ),
            );
        let profile =
            ItemProfile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let item_rows = format!("{ITEMS_ROWS}{OUTFIT_ROWS}");
        for (table, format, data) in [
            (LOOKS, SourceFormat::Toml, LOOKS_ROWS),
            (ITEMS, SourceFormat::Toml, item_rows.as_str()),
            (ITEM_VARIANTS, SourceFormat::Toml, VARIANTS),
            (EQUIPMENT_SLOTS, SourceFormat::Toml, SLOTS),
            (ITEM_LOOKS, SourceFormat::Csv, MODELS),
            ("effects", SourceFormat::Csv, EFFECTS),
        ] {
            let bytes = compile_format(
                profile.profile().tables().schema(table).unwrap(),
                table,
                data.as_bytes(),
                format,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap_or_else(|errors| panic!("{table}: {errors:?}"))
            .bytes;
            source.insert(compiled_table_id(table), bytes);
        }
        let looks = LooksTable::open_from(profile.profile().tables(), &source).unwrap();
        let items = ItemCatalog::open(profile, &source, ItemAudience::Client).unwrap();

        let mut descriptor = Character::new("body.glb", "motion.glb", "motion.csclips");
        descriptor.scale = [1.5; 3];
        descriptor.parts = [
            ("upper", "base_upper.glb"),
            ("lower", "base_lower.glb"),
            ("face", "base_face.glb"),
            ("hair", "base_hair.glb"),
            ("accent", "accent.glb"),
            ("badge", "badge.glb"),
        ]
        .into_iter()
        .map(|(slot, asset)| (slot.to_owned(), asset.to_owned()))
        .collect();
        descriptor.plugs = [
            ("right", "default_right.csplug", Some(JointRef::Name("j2".into()))),
            ("left", "default_left.csplug", None),
            ("back", "default_back.csplug", None),
            ("ornament", "ornament.csplug", None),
        ]
        .into_iter()
        .map(|(slot, asset, joint)| {
            (
                slot.to_owned(),
                PlugEntry {
                    plug: asset.into(),
                    joint,
                },
            )
        })
        .collect();
        let skeleton = Skeleton::new(
            (0..6u32)
                .map(|index| {
                    let mut inverse_bind = IDENTITY;
                    inverse_bind[13] = if index == 5 { -4.0 } else { 0.0 };
                    Joint {
                        name: Some(format!("j{index}")),
                        parent: index.checked_sub(1).map(|index| index as usize),
                        rest: JointTransform::default(),
                        inverse_bind,
                        scale_in_parent_space: false,
                    }
                })
                .collect(),
        )
        .unwrap();
        Self {
            looks,
            items,
            descriptor,
            skeleton,
        }
    }

    fn player(&self, id: u32, equipment: &[(u8, u32)]) -> Outfit {
        self.outfit(
            LookSource::Player {
                race_class_look: Some(id),
                appearance: Appearance {
                    face: Some(0),
                    hair: Some(7),
                },
                form: None,
            },
            equipment,
        )
    }

    fn outfit(&self, source: LookSource, worn: &[(u8, u32)]) -> Outfit {
        self.looks
            .dress(&self.items, source, worn, &self.descriptor, &self.skeleton)
            .unwrap()
    }
}

const LOOKS_ROWS: &str = r#"
[[row]]
id = 1
character = 'first.cschr'
body = 1
face_pattern = 'face{nn}.glb'
hair_pattern = 'hair{nn}.glb'
joint_right = 1
joint_right_shield = 3
joint_left = 2
joint_left_shield = -1
joint_back = 5
height = 7
radius = 2
plug_scale = 'by_height'
effect_plug = 'looks.csfxplug'
death_effect = 14
sound_move = 1
sound_attack = 2
sound_struck = 3
sound_breathe = 4
sound_death_a = 5
sound_death_b = 6
[[row]]
id = 2
character = 'second.cschr'
body = 2
face_pattern = 'face{nn}.glb'
joint_right = 1
joint_right_shield = -1
joint_left = 2
joint_left_shield = 4
"#;

// TOML: the `companions` column is a list of records, which has no CSV form (TBL-021).
const SLOTS: &str = r#"
[[row]]
id = 3
key = 'right_hand'
role = 'right_hand'
[[row]]
id = 4
key = 'left_hand'
role = 'left_hand'
[[row]]
id = 7
key = 'torso'
role = 'body'
part_slot = 'upper'
armour_sound = 'upper'
[[row]]
id = 8
key = 'trousers'
role = 'body'
part_slot = 'lower'
armour_sound = 'lower'
[[row]]
id = 9
key = 'head'
role = 'body'
part_slot = 'hair'
[[row]]
id = 10
key = 'cloak'
role = 'back'
[[row]]
id = 12
key = 'costume'
role = 'costume'
part_slot = 'upper'
covers = [7, 3, 9]
[[row]]
id = 13
key = 'ring'
shown = false
[[row]]
id = 14
key = 'left_cover'
role = 'costume'
covers = [4]
[[row]]
id = 15
key = 'outfit'
role = 'costume'
part_slot = 'upper'
covers = [7]
companions = [{ part_slot = 'lower', offset = 1000 }, { part_slot = 'hands', offset = 3000 }, { part_slot = 'feet', offset = 4000 }]
"#;

const MODELS: &str = r#"id,model,body,part,plug,hides
1,1,1,upper_one.glb,,
2,1,2,upper_two.glb,,
3,2,0,lower_generic.glb,,
4,3,0,helmet.glb,,
5,4,0,robe.glb,,lower
6,5,0,,shield.csplug,
7,6,0,,weapon.csplug,
8,7,1,,back_one.csplug,
9,7,2,,back_two.csplug,
10,8,0,costume.glb,,
11,9,0,,variant.csplug,
12,10,0,outfit_upper.glb,,
13,11,0,outfit_lower.glb,,
14,12,0,outfit_hands.glb,,
15,13,0,outfit_feet.glb,,
16,14,0,,outfit.csplug,
"#;

const EFFECTS: &str = r#"id,effect
11,variant.csglow
12,upgrade.csglow
13,hit.cseffect
14,death.cseffect
15,left_hit.cseffect
"#;

const ITEMS_ROWS: &str = r#"
[[row]]
id = 10
name = 'item.upper'
model = 1
struck_sound = 10
durability_max = 200
[[row]]
id = 20
name = 'item.lower'
model = 2
struck_sound = 11
durability_max = 50
[[row]]
id = 30
name = 'item.helmet'
model = 3
[[row]]
id = 40
name = 'item.robe'
model = 4
durability_max = 100
defence = 27
struck_sound = 10
effect_plug = 'robe.csfxplug'
[[row]]
id = 50
name = 'item.shield'
category = 'shield'
kind = 70
model = 5
struck_sound = 12
[[row]]
id = 60
name = 'item.twohand'
category = 'weapon'
kind = 80
model = 6
slots = [3]
blocks = [4]
[[row]]
id = 70
name = 'item.back'
model = 7
[[row]]
id = 80
name = 'item.costume'
model = 8
durability_max = 100
effect_plug = 'costume.csfxplug'
effect_plug_gated = true
[[row]]
id = 90
name = 'item.weapon'
category = 'weapon'
kind = 81
model = 6
variant_set = 1
swing_sound = 13
effect_plug = 'weapon.csfxplug'
[[row]]
id = 100
name = 'item.upgrade'
category = 'weapon'
kind = 82
model = 6
variant_set = 2
hit_effect = 15
swing_sound = 14
[[row]]
id = 110
name = 'item.aura'
effect_plug = 'ring.csfxplug'
[[row]]
id = 120
name = 'item.model_less'
category = 'weapon'
kind = 0
hit_effect = 15
[[row]]
id = 130
name = 'item.paired_plugs'
effect_plug = 'pair_right.csfxplug'
effect_plug_gated = true
effect_plug_left = 'pair_left.csfxplug'
[[row]]
id = 140
name = 'item.one_plug'
effect_plug = 'single.csfxplug'
[[row]]
id = 150
name = 'item.variant_plugs'
variant_set = 3
effect_plug = 'base_right.csfxplug'
effect_plug_left = 'base_left.csfxplug'
"#;

// ITM-090 (Q-2609): an outfit costume and the pieces its slot's companions name at + 1000, + 3000 and + 4000; a
// second costume whose + 1000 and + 4000 items are missing and whose + 3000 item has no part.
const OUTFIT_ROWS: &str = r#"
[[row]]
id = 2000
name = 'item.outfit'
model = 10
variant_set = 4
[[row]]
id = 3000
name = 'item.outfit_lower'
model = 11
[[row]]
id = 5000
name = 'item.outfit_hands'
model = 12
[[row]]
id = 6000
name = 'item.outfit_feet'
model = 13
[[row]]
id = 7000
name = 'item.outfit_alone'
model = 10
[[row]]
id = 10000
name = 'item.outfit_plug_only'
model = 14
"#;

const VARIANTS: &str = r#"
[[row]]
id = 15
upgrade = 5
model = 9
glow_effect = 11
trail_colour = [3, 5, 7, 9]
hit_effect = 13
effect_plug = 'variant.csfxplug'
effect_plug_gated = true
[[row]]
id = 25
upgrade = 5
[[row]]
id = 35
effect_plug = 'variant_right.csfxplug'
effect_plug_left = 'variant_left.csfxplug'
[[row]]
id = 40
[[row]]
id = 45
upgrade = 5
"#;

#[test]
fn t_csc_015_clan_grade_dresses_the_body_plug_with_the_matching_rank_glow() {
    use crate::{entities::SocialClan, items::outfit::ClanGradePlug};
    let fixture = Fixture::new();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = cs_profile::Profile::load(
        &MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='grade-fixture'
version='1.0.0'
profile_api='3.0'
[parts]
values=['social']",
            )
            .with(
                "profile/social.toml",
                r#"
[clans]
grade_plugs = [
    { tiers=[2,3], grades=[2,4], plug_model=7 },
    { tiers=[3,5], grades=[1,5], plug_model=9 },
]
rank_effect = { places=[1,3], effect=14 }
"#,
            ),
        &schema,
        &tables,
    )
    .unwrap();
    let mut clan = SocialClan {
        id: 5,
        name: "Haven".into(),
        duty: 1,
        tier: 3,
        grade: 3,
        alliance: 0,
        symbol: 0,
        cloak: 0,
        cloak_colour: 0,
        place: Some(2),
    };
    let dress = |body, form, clan: &SocialClan| {
        fixture
            .looks
            .dress_with_social(
                &fixture.items,
                LookSource::Player {
                    race_class_look: Some(body),
                    appearance: Appearance::default(),
                    form,
                },
                &[(10, 70)],
                &fixture.descriptor,
                &fixture.skeleton,
                None,
                ClanGradePlug::select(&profile, clan),
            )
            .unwrap()
    };
    let ranked = dress(2, None, &clan);
    let plug = &ranked.plugs["clan_grade"];
    assert_eq!(plug.asset, "back_two.csplug");
    assert_eq!(plug.visuals.glow_effect.map(std::num::NonZeroU32::get), Some(14));
    assert_eq!(plug.attached_effect, None);
    assert!(ranked.plugs.contains_key("back"));
    let model = Plug::new("grade.glb", JointRef::Index(4));
    assert_eq!(plug.resolve(&model, &fixture.skeleton).unwrap().0, 4);
    for place in [None, Some(0), Some(4)] {
        clan.place = place;
        assert_eq!(
            dress(1, None, &clan).plugs["clan_grade"].visuals.glow_effect,
            None
        );
    }
    let form = FormLook {
        look: Some(2),
        scale: 1.0,
        keep_animations: true,
        right_hand: None,
        left_hand: None,
    };
    assert!(!dress(2, Some(form), &clan).plugs.contains_key("clan_grade"));
    clan.grade = 6;
    assert!(!dress(2, None, &clan).plugs.contains_key("clan_grade"));
}

#[test]
fn t_itm_06_dresses_body_variants_shields_and_worn_back() {
    let fixture = Fixture::new();
    for (id, torso, hair, back, right_joint, left_joint) in [
        (1, "upper_one.glb", "hair07.glb", "back_one.csplug", 3, 2),
        (2, "upper_two.glb", "base_hair.glb", "back_two.csplug", 1, 4),
    ] {
        let empty = fixture.player(id, &[]);
        assert_eq!(empty.parts, empty.default_parts);
        assert_eq!(empty.plugs, empty.default_plugs);
        assert_eq!(empty.parts["face"], "face00.glb");
        assert_eq!(empty.parts["hair"], hair);
        assert_eq!(empty.parts["upper"], "base_upper.glb");

        let dressed = fixture.player(id, &[(10, 70), (8, 20), (4, 50), (3, 50), (9, 30), (7, 10)]);
        assert_eq!(dressed.parts["upper"], torso);
        assert_eq!(dressed.parts["lower"], "lower_generic.glb");
        assert_eq!(dressed.parts["hair"], "helmet.glb");
        assert_eq!(dressed.parts["face"], "face00.glb");
        assert_eq!(dressed.default_parts, empty.parts);
        assert_eq!(dressed.default_plugs, empty.plugs);
        assert_eq!(dressed.plugs["back"].asset, back);
        assert_eq!(dressed.plugs["ornament"].asset, "ornament.csplug");
        assert_eq!(dressed.plugs["right"].asset, "shield.csplug");
        assert_eq!(dressed.plugs["left"].asset, "shield.csplug");
        let mut plug = Plug::new("mesh.glb", JointRef::Index(0));
        plug.scale = [0.5, 1.5, 2.0];
        plug.offset = [1.0, 1.0, 1.0];
        for (slot, joint) in [("right", right_joint), ("left", left_joint)] {
            let (resolved_joint, resolved) = dressed.plugs[slot].resolve(&plug, &fixture.skeleton).unwrap();
            assert_eq!(resolved_joint, joint);
            let expected_scale = if id == 1 { [3.0; 3] } else { plug.scale };
            assert_eq!(resolved.scale, expected_scale);
            assert_eq!(&resolved.matrix()[12..15], expected_scale.as_slice());
        }
        let (back_joint, resolved_back) = dressed.plugs["back"].resolve(&plug, &fixture.skeleton).unwrap();
        assert_eq!(back_joint, if id == 1 { 5 } else { 0 });
        assert_eq!(resolved_back.scale, plug.scale);
        assert_eq!(
            empty.plugs["right"].resolve(&plug, &fixture.skeleton).unwrap().0,
            2
        );
        let robe = fixture.player(id, &[(8, 20), (7, 40), (3, 60), (9, 9999), (31, 50)]);
        assert_eq!(robe.parts["upper"], "robe.glb");
        assert!(!robe.parts.contains_key("lower"));
        assert_eq!(robe.parts["hair"], hair);
        assert_eq!(robe.plugs["right"].asset, "weapon.csplug");
        assert_eq!(robe.plugs["left"], empty.plugs["left"]);
        assert_eq!(
            parts_in_draw_order(&robe.parts, fixture.items.profile().profile())
                .into_iter()
                .map(|(slot, _)| slot)
                .collect::<Vec<_>>(),
            ["upper", "face", "hair", "accent", "badge"]
        );
    }
}

#[test]
fn t_itm_06_selects_look_scales_bounds_and_applies_form_equipment() {
    let fixture = Fixture::new();
    let player = fixture.player(1, &[]);
    assert_eq!(player.character, "first.cschr");
    assert_eq!(
        player.dimensions,
        LookDimensions {
            scale: [1.5; 3],
            radius: 3.0,
            height: 10.5
        }
    );

    let form = |look, keep_animations| LookSource::Player {
        race_class_look: Some(1),
        appearance: Appearance {
            face: Some(101),
            hair: Some(101),
        },
        form: Some(FormLook {
            look,
            scale: 2.0,
            keep_animations,
            right_hand: Some(95),
            left_hand: None,
        }),
    };
    let worn = [(3, 60), (4, 50), (7, 10)];
    let transformed = fixture.outfit(form(Some(2), false), &worn);
    assert_eq!(transformed.character, "second.cschr");
    assert_eq!(transformed.dimensions.scale, [3.0; 3]);
    assert!((transformed.dimensions.radius - fixture.skeleton.radius() * 3.0).abs() < 1e-5);
    assert_eq!(transformed.dimensions.height, 12.0);
    assert_eq!(transformed.plugs["right"].asset, "variant.csplug");
    assert_eq!(transformed.plugs["left"], transformed.default_plugs["left"]);
    assert_eq!(transformed.parts["upper"], "base_upper.glb");
    assert_eq!(transformed.parts["hair"], "base_hair.glb");
    assert!(!transformed.parts.contains_key("face"));
    let kept = fixture.outfit(form(Some(2), true), &worn);
    assert_eq!(kept.plugs["right"].asset, "weapon.csplug");
    assert_eq!(kept.plugs["left"].asset, "shield.csplug");
    assert_eq!(kept.parts["upper"], "upper_two.glb");
    let same_model = fixture.outfit(form(None, false), &worn);
    assert_eq!(same_model.character, player.character);
    assert_eq!(same_model.dimensions.scale, [3.0; 3]);
    assert_eq!(same_model.dimensions.height, 21.0);
    assert_eq!(same_model.dimensions.radius, 6.0);

    let missing_look = form(Some(999), false);
    assert!(fixture.looks.select(missing_look).is_none());
    assert!(
        fixture
            .looks
            .dress(
                &fixture.items,
                missing_look,
                &worn,
                &fixture.descriptor,
                &fixture.skeleton
            )
            .is_none()
    );
    assert_eq!(
        LookDimensions::defaults(fixture.items.profile().profile()),
        LookDimensions {
            scale: [1.0; 3],
            radius: 1.0,
            height: 1.8
        }
    );
}

#[test]
fn t_itm_07_binds_combined_visuals_effect_plugs_sounds_and_kinds() {
    let fixture = Fixture::new();
    let equipped = fixture.player(1, &[(12, 80), (8, 20), (4, 50), (7, 10), (3, 95)]);
    assert_eq!(equipped.right.kind, Some(81));
    assert_eq!(equipped.left.kind, Some(70));
    assert_eq!(
        equipped.right.visuals,
        WeaponVisuals::from_item_columns(Some(11), Some([3, 5, 7, 9]), Some(13))
    );
    assert_eq!(equipped.plugs["right"], equipped.default_plugs["right"]);
    assert_eq!(
        equipped.effect_plugs,
        [
            OutfitEffectPlug {
                asset: "looks.csfxplug".into(),
                gated: false
            },
            OutfitEffectPlug {
                asset: "variant.csfxplug".into(),
                gated: true
            },
            OutfitEffectPlug {
                asset: "costume.csfxplug".into(),
                gated: true
            },
        ],
    );
    assert_eq!(equipped.death_effect, Some(14));
    assert_eq!(
        equipped.sounds,
        OutfitSounds {
            movement: 1,
            struck: 3,
            breathe: 4,
            blow: 9,
            attack: 13,
            upper_armour: 10,
            lower_armour: 11,
            shield: 12,
            death: [5, 6],
        }
    );

    let npc = |equipment: &[(u8, u32)]| {
        fixture.outfit(
            LookSource::Npc {
                template_look: Some(1),
                scale: 0.5,
            },
            equipment,
        )
    };
    let armed = npc(&[(3, 95), (4, 105)]);
    assert_eq!(armed.parts["face"], "base_face.glb");
    assert_eq!(armed.dimensions.scale, [0.75; 3]);
    let variant = &armed.plugs["right"];
    assert_eq!(variant.asset, "variant.csplug");
    assert_eq!(variant.visuals, armed.right.visuals);
    let mut plug = Plug::new("mesh.glb", JointRef::Index(0));
    assert_eq!(variant.glow_effect(&plug), None);
    plug.effect_mesh = Some("effect.glb".into());
    assert_eq!(variant.glow_effect(&plug).unwrap().get(), 11);
    assert_eq!(
        armed.plugs["left"].visuals,
        WeaponVisuals::from_item_columns(Some(12), Some([4, 3, 2, 1]), Some(15))
    );
    assert_eq!(armed.left.kind, Some(82));
    assert_eq!(armed.sounds.attack, 13);

    let left = npc(&[(3, 9999), (4, 105)]);
    assert_eq!(left.sounds.attack, 14);
    assert_eq!(left.right.kind, None);
    assert_eq!(left.plugs["right"].visuals, WeaponVisuals::default());
    let events = crate::effects::events::EventTable::default();
    for (outfit, effect) in [(&armed, 13), (&left, 15)] {
        let request = melee_hit_request(
            outfit.right.visuals,
            outfit.left.visuals,
            Vec3::Y,
            &events,
            None,
            &mut crate::effects::random::Pcg32::new(1, 0),
        )
        .unwrap();
        assert_eq!(request.effect_id, effect);
    }

    let model_less = npc(&[(3, 120)]);
    assert_eq!(model_less.right.kind, Some(0));
    assert_eq!(model_less.right.visuals.hit_effect.unwrap().get(), 15);
    let empty = npc(&[]);
    assert_eq!(empty.plugs, empty.default_plugs);
    assert_eq!(empty.left.kind, None);
    assert_eq!(empty.right.kind, None);
    assert_eq!(empty.sounds.attack, 2);
    assert_eq!(empty.sounds.shield, 0);
    assert_eq!(empty.effect_plugs.len(), 1);
}

// ITM-081 (Q-1878): an item worn in the left hand, or in a slot whose `covers` holds the left hand, uses its combined
// `effect_plug_left`; in the right hand, or a costume slot covering the right hand, its `effect_plug`. The gate stays
// `effect_plug_gated`. A null `effect_plug_left` falls back to `effect_plug`, and a variant's left-hand plug is the
// variant's (ITM-020).
#[test]
fn itm_081_a_left_hand_item_uses_its_left_hand_effect_plug() {
    let fixture = Fixture::new();
    let plugs = |worn: &[(u8, u32)]| {
        fixture
            .player(2, worn)
            .effect_plugs
            .into_iter()
            .map(|plug| (plug.asset, plug.gated))
            .collect::<Vec<_>>()
    };
    let plug = |asset: &str, gated| (asset.to_owned(), gated);
    assert_eq!(plugs(&[(3, 130)]), [plug("pair_right.csfxplug", true)]);
    assert_eq!(plugs(&[(4, 130)]), [plug("pair_left.csfxplug", true)]);
    assert_eq!(
        plugs(&[(14, 130)]),
        [plug("pair_left.csfxplug", true)],
        "a slot covering the left hand"
    );
    assert_eq!(
        plugs(&[(12, 130)]),
        [plug("pair_right.csfxplug", true)],
        "a slot covering the right hand"
    );
    assert_eq!(
        plugs(&[(3, 130), (4, 130)]),
        [
            plug("pair_right.csfxplug", true),
            plug("pair_left.csfxplug", true)
        ]
    );
    assert_eq!(plugs(&[(4, 140)]), [plug("single.csfxplug", false)]);
    assert_eq!(plugs(&[(14, 140)]), [plug("single.csfxplug", false)]);
    assert_eq!(plugs(&[(3, 155)]), [plug("variant_right.csfxplug", false)]);
    assert_eq!(plugs(&[(4, 155)]), [plug("variant_left.csfxplug", false)]);
}

#[test]
fn t_itm_08_costume_changes_looks_and_preserves_worn_items() {
    let fixture = Fixture::new();
    let worn = [(13, 110), (12, 80), (9, 30), (8, 20), (7, 40), (3, 95)];
    let dressed = fixture.player(1, &worn);
    assert_eq!(dressed.parts["upper"], "costume.glb");
    assert_eq!(dressed.parts["lower"], "lower_generic.glb");
    assert_eq!(dressed.parts["hair"], "hair07.glb");
    assert_eq!(dressed.plugs["right"], dressed.default_plugs["right"]);
    assert_eq!(dressed.right.kind, Some(81));
    assert_eq!(dressed.sounds.attack, 13);
    assert_eq!(
        dressed
            .effect_plugs
            .iter()
            .map(|plug| plug.asset.as_str())
            .collect::<Vec<_>>(),
        [
            "looks.csfxplug",
            "variant.csfxplug",
            "robe.csfxplug",
            "costume.csfxplug",
            "ring.csfxplug"
        ]
    );
    assert_eq!(
        fixture.items.equipment(worn)["torso"].get("defence"),
        Some(ItemValue::Int(27))
    );

    let mut redressed = worn;
    redressed[1] = (12, 9999);
    let restored = fixture.player(1, &redressed);
    assert_eq!(restored.parts["upper"], "robe.glb");
    assert_eq!(restored.parts["hair"], "helmet.glb");
    assert!(!restored.parts.contains_key("lower"));
    assert_eq!(restored.plugs["right"].asset, "variant.csplug");
    assert_eq!(restored.default_parts, dressed.default_parts);
}

// ITM-090 (Q-2609): an upper costume dresses the upper body and, by its slot's companions, the pieces at its base
// + 1000 (lower), + 3000 (hands) and + 4000 (feet), from those items' own rows without a variant; taking it off
// gives the worn and default parts back.
#[test]
fn itm_090_q2609_costume_companions_dress_their_part_slots() {
    let fixture = Fixture::new();
    let worn = [(7, 10), (8, 20)];
    let plain = fixture.player(1, &worn);
    assert_eq!(plain.parts["upper"], "upper_one.glb");
    assert_eq!(plain.parts["lower"], "lower_generic.glb");
    assert!(!plain.parts.contains_key("hands"));
    assert!(!plain.parts.contains_key("feet"));
    let outfit = |number| {
        let mut worn = worn.to_vec();
        worn.push((15, number));
        fixture.player(1, &worn)
    };
    let dressed = outfit(2000);
    for (slot, part) in [
        ("upper", "outfit_upper.glb"),
        ("lower", "outfit_lower.glb"),
        ("hands", "outfit_hands.glb"),
        ("feet", "outfit_feet.glb"),
    ] {
        assert_eq!(dressed.parts.get(slot).map(String::as_str), Some(part), "{slot}");
    }
    // The pieces are the costume's, not the trousers' (which ITM-077 would overlay).
    assert!(!dressed.worn_parts.contains_key("lower"));
    // A variant of the costume brings the same pieces: its base + offset, not its number + offset.
    let variant = outfit(2005);
    for slot in ["lower", "hands", "feet"] {
        assert_eq!(variant.parts.get(slot), dressed.parts.get(slot), "{slot}");
    }
    // Taken off, the costume gives the parts back.
    assert_eq!(fixture.player(1, &worn).parts, plain.parts);
}

// ITM-090 (Q-2609): a companion whose item (+ 1000, + 4000) or part (+ 3000) doesn't exist leaves its part slot with
// the descriptor's default part, even where a worn body item would dress it.
#[test]
fn itm_090_q2609_a_missing_companion_leaves_the_default_part() {
    let fixture = Fixture::new();
    let alone = fixture.player(1, &[(7, 10), (8, 20), (15, 7000)]);
    assert_eq!(alone.parts["upper"], "outfit_upper.glb");
    assert_eq!(alone.parts["lower"], "base_lower.glb");
    assert_eq!(alone.parts["lower"], alone.default_parts["lower"]);
    assert!(!alone.parts.contains_key("hands"));
    assert!(!alone.parts.contains_key("feet"));
}

#[test]
fn itm_077_wear_chooses_the_first_overlay_at_or_above_the_durability_fraction() {
    use crate::items::outfit::wear_overlay;
    let fixture = Fixture::new();
    let overlays = fixture.items.profile().wear_overlays();
    for (durability, max, expected) in [
        (0, 100, Some(0)),
        (30, 100, Some(0)),
        (3, 10, Some(0)),
        (60, 200, Some(0)),
        (31, 100, Some(1)),
        (70, 100, Some(1)),
        (71, 100, None),
        (100, 100, None),
        (250, 200, None),
        (0, 0, None),
    ] {
        assert_eq!(
            wear_overlay(overlays, durability, max),
            expected,
            "{durability} / {max}"
        );
    }
    assert_eq!(wear_overlay(&[], 0, 100), None);
}

#[test]
fn itm_077_overlays_go_on_worn_body_parts_by_what_the_client_knows() {
    use crate::items::outfit::WornWear;
    let fixture = Fixture::new();
    let overlays = fixture.items.profile().wear_overlays();
    let overlaid = |worn: &[(u8, u32)], wear: WornWear| {
        let mut outfit = fixture.player(1, worn);
        assert!(outfit.overlays.is_empty());
        outfit.apply_wear(overlays, &wear);
        outfit
            .overlays
            .iter()
            .map(|(slot, texture)| (slot.clone(), texture.clone()))
            .collect::<Vec<_>>()
    };
    let pairs = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|&(slot, texture)| (slot.to_owned(), texture.to_owned()))
            .collect::<Vec<_>>()
    };
    // Torso (upper, 200 max), trousers (lower, 50 max), a helmet without durability and a shield.
    let worn = [(7, 10), (8, 20), (9, 30), (4, 50)];
    // Another player's percentages: a slot not listed is full, so the trousers get none.
    assert_eq!(
        overlaid(&worn, WornWear::Percent(vec![(7, 25), (9, 0), (4, 0)])),
        pairs(&[("upper", "wear_hard.ktx2")])
    );
    assert_eq!(
        overlaid(&worn, WornWear::Percent(vec![(7, 31), (8, 70)])),
        pairs(&[("lower", "wear_soft.ktx2"), ("upper", "wear_soft.ktx2")])
    );
    assert_eq!(overlaid(&worn, WornWear::Percent(Vec::new())), pairs(&[]));
    // The own player's choices from its inventory copy; a slot not listed, or an item without
    // durability, gets none.
    assert_eq!(
        overlaid(&worn, WornWear::Chosen(vec![(8, 0), (9, 1), (4, 0)])),
        pairs(&[("lower", "wear_hard.ktx2")])
    );
    assert_eq!(overlaid(&worn, WornWear::Chosen(vec![(7, 4)])), pairs(&[]));
    assert_eq!(overlaid(&worn, WornWear::Unknown), pairs(&[]));
    // A robe hides the trousers' part: only the robe's part is overlaid.
    let robe = [(7, 40), (8, 20)];
    assert_eq!(
        overlaid(&robe, every_slot_at(0)),
        pairs(&[("upper", "wear_hard.ktx2")])
    );
    // A costume covers the torso; its own part is not a body-slot part.
    let costume = [(12, 80), (7, 10), (8, 20)];
    assert_eq!(
        overlaid(&costume, every_slot_at(0)),
        pairs(&[("lower", "wear_hard.ktx2")])
    );
    // Applying again replaces the overlays.
    let mut outfit = fixture.player(1, &worn);
    outfit.apply_wear(overlays, &every_slot_at(0));
    outfit.apply_wear(overlays, &WornWear::Percent(Vec::new()));
    assert!(outfit.overlays.is_empty());
}

#[test]
fn itm_077_wear_bands_choose_by_percentage_for_body_slots_only() {
    use crate::items::outfit::WearBands;
    let fixture = Fixture::new();
    let bands = WearBands::new(fixture.items.profile().wear_overlays(), fixture.items.slots());
    // The body slots 7, 8 and 9 in slot order, each read as received (p ÷ 100); a slot not listed is full.
    assert_eq!(bands.choices(&[(9, 70), (7, 25)]), [Some(0), None, Some(1)]);
    assert_eq!(bands.choices(&[]), [None; 3]);
    // Hands, the back, the costume and other slots take no overlay, so their wear chooses none.
    assert_eq!(
        bands.choices(&[(3, 0), (4, 0), (10, 0), (12, 0), (13, 0)]),
        [None; 3]
    );
    // Within a band the choice holds; across one it changes.
    assert_eq!(bands.choices(&[(8, 50)]), bands.choices(&[(8, 51)]));
    assert_ne!(bands.choices(&[(8, 30)]), bands.choices(&[(8, 31)]));
}

fn every_slot_at(percent: u8) -> crate::items::outfit::WornWear {
    crate::items::outfit::WornWear::Percent((0..32).map(|slot| (slot, percent)).collect())
}

#[test] // ITM-051: a looks joint outside the loaded skeleton behaves as -1, the slot's fallback.
fn itm_051_joints_outside_the_skeleton_resolve_to_minus_one() {
    struct Joints(usize);
    impl cs_formats::character::descriptor::JointNames for Joints {
        fn joint_index(&self, _: &str) -> Option<usize> {
            None
        }
        fn joint_count(&self) -> usize {
            self.0
        }
    }

    let fixture = Fixture::new();
    // Row 1: right 1, left 2, right shield 3, left shield -1, back 5, no flag (-1).
    let full = fixture.looks.resolve_joints(1, &Joints(6)).unwrap();
    assert_eq!(
        full,
        LooksJoints {
            right: 1,
            left: 2,
            right_shield: 3,
            left_shield: -1,
            back: 5,
            flag: -1,
        }
    );
    let small = fixture.looks.resolve_joints(1, &Joints(3)).unwrap();
    assert_eq!(
        small,
        LooksJoints {
            right_shield: -1,
            back: -1,
            ..full
        }
    );
    // The repeated check gives the same answer; an unknown row gives none.
    assert_eq!(fixture.looks.resolve_joints(1, &Joints(3)), Some(small));
    assert!(fixture.looks.resolve_joints(999, &Joints(3)).is_none());
}

// ITM-087 (Q-1582): each body-slot part and hand plug a worn item dresses takes the first `items.emissive` row
// whose condition holds on the combined view; parts and plugs without a row, and a form's model, keep none.
#[test]
fn t_itm_087_first_matching_emissive_row_per_part_and_hand_plug() {
    use cs_profile::engine::items::{Emissive, EmissiveMode};
    let fixture = Fixture::with_items(
        r#"
[[emissive]]
when = 'durability_max >= 200'
mode = 'steady'
brighten = true
[[emissive]]
when = 'category = weapon'
mode = 'pulse'
[[emissive]]
when = 'model = 1 | model = 2 | kind = 80'
mode = 'steady'
"#,
    );
    let first = Some(Emissive {
        mode: EmissiveMode::Steady,
        brighten: true,
    });
    let second = Some(Emissive {
        mode: EmissiveMode::Pulse,
        brighten: false,
    });
    let third = Some(Emissive {
        mode: EmissiveMode::Steady,
        brighten: false,
    });
    // Upper (durability 200, model 1) matches rows 1 and 3; lower (model 2) only row 3; the helmet none.
    // The right-hand weapon (kind 80) matches rows 2 and 3; the left-hand shield none.
    let worn = [(7, 10), (8, 20), (9, 30), (3, 60), (4, 50), (10, 70)];
    let dressed = fixture.player(1, &worn);
    let part = |outfit: &Outfit, slot: &str| outfit.worn_parts[slot].emissive;
    assert_eq!(part(&dressed, "upper"), first, "the first matching row wins");
    assert_eq!(part(&dressed, "lower"), third);
    assert_eq!(part(&dressed, "hair"), None, "no row matches the helmet");
    assert_eq!(
        dressed.plugs["right"].emissive, second,
        "the first matching row wins"
    );
    assert_eq!(dressed.plugs["left"].asset, "shield.csplug");
    assert_eq!(dressed.plugs["left"].emissive, None, "no row matches the shield");
    assert_eq!(dressed.plugs["back"].emissive, None, "only hand plugs");
    assert!(dressed.default_plugs.values().all(|plug| plug.emissive.is_none()));

    // A hand whose item has no plug keeps the descriptor's plug, which no item dressed.
    let plugless = fixture.player(1, &[(3, 120)]);
    assert_eq!(plugless.plugs["right"].asset, "default_right.csplug");
    assert_eq!(plugless.plugs["right"].emissive, None);

    // While a form's model is drawn, or a form holds the hands, nothing glows; a form that keeps the
    // character's own model and animations leaves the worn items' rows.
    let form = |look, keep_animations| LookSource::Player {
        race_class_look: Some(1),
        appearance: Appearance::default(),
        form: Some(FormLook {
            look,
            scale: 1.0,
            keep_animations,
            right_hand: Some(60),
            left_hand: None,
        }),
    };
    for (look, keep) in [(Some(2), true), (Some(2), false), (None, false)] {
        let formed = fixture.outfit(form(look, keep), &worn);
        assert!(
            formed.worn_parts.values().all(|part| part.emissive.is_none())
                && formed.plugs.values().all(|plug| plug.emissive.is_none()),
            "form {look:?} keep {keep}"
        );
    }
    let own = fixture.outfit(form(None, true), &worn);
    assert_eq!(part(&own, "upper"), first);
    assert_eq!(own.plugs["right"].emissive, second);
}

// ITM-087: an `items.emissive` condition outside the combined view fails loading with its key, and
// `items.emissive_timing` fields default one by one.
#[test]
fn t_itm_087_emissive_conditions_use_the_combined_view() {
    use cs_profile::engine::items::EmissiveTiming;
    let source = |when: &str| {
        MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'emissive-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['items']\n",
            )
            .with(
                "profile/items.toml",
                format!("[[emissive]]\nwhen = {when:?}\nmode = 'pulse'\n[emissive_timing]\nrise = 2\ncycle = 8.5\n"),
            )
    };
    let load = |when| {
        ItemProfile::load(
            &source(when),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
    };
    let profile = load("upgrade >= 5 & variant != null").unwrap();
    assert_eq!(profile.emissive().len(), 1);
    assert_eq!(
        profile.emissive_timing(),
        EmissiveTiming {
            rise: 2.0,
            hold: 3.0,
            fall: 5.0,
            cycle: 8.5,
        }
    );
    let error = load("count > 1").unwrap_err().to_string();
    assert!(error.contains("emissive[0].when"), "{error}");
}

/// A stand-in for a profile's scripted `weapon_visuals` (FXR-086), counting its calls.
#[derive(Debug)]
struct CountingRule {
    rule: fn(crate::items::ItemView<'_>) -> Option<WeaponVisuals>,
    calls: std::sync::atomic::AtomicUsize,
}

impl crate::items::outfit::WeaponVisualsRule for CountingRule {
    fn weapon_visuals(&self, item: crate::items::ItemView<'_>) -> Option<WeaponVisuals> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        (self.rule)(item)
    }
}

impl Fixture {
    /// The fixture's catalog running `rule` as its `weapon_visuals`.
    fn with_rule(
        mut self,
        rule: fn(crate::items::ItemView<'_>) -> Option<WeaponVisuals>,
    ) -> (Self, std::sync::Arc<CountingRule>) {
        let rule = std::sync::Arc::new(CountingRule {
            rule,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        self.items.set_weapon_visuals(Some(rule.clone()));
        (self, rule)
    }
}

// ITM-080, FXR-086: a scripted `weapon_visuals` replaces the built-in rule for every worn hand item: the hand's
// visuals, its plug's visuals and the melee hit effect are the rule's result, computed here from the item's `kind`
// and number rather than its `glow_effect`, `trail_colour` and `hit_effect` columns. A result of none (glow 0,
// no colour, hit 0) gives none even where the columns have values; a rule that gives no result leaves the item to
// the built-in rule. It runs once per hand item each time the outfit is built, so a new equipment list gets its own.
#[test]
fn itm_080_a_scripted_weapon_visuals_rule_dresses_both_hands() {
    use std::{num::NonZeroU32, sync::atomic::Ordering};
    // Right hand: item 95 (kind 81, variant 15); left hand: item 105 (kind 82, the upgrade glow).
    let worn = [(3, 95), (4, 105)];
    let columns_right = WeaponVisuals::from_item_columns(Some(11), Some([3, 5, 7, 9]), Some(13));
    let columns_left = WeaponVisuals::from_item_columns(Some(12), Some([4, 3, 2, 1]), Some(15));
    let builtin = Fixture::new().player(1, &worn);
    assert_eq!(builtin.right.visuals, columns_right);
    assert_eq!(builtin.left.visuals, columns_left);

    let by_kind = |item: crate::items::ItemView<'_>| {
        let kind = item.get("kind")?.as_u32()?;
        Some(WeaponVisuals {
            glow_effect: NonZeroU32::new(kind + 1000),
            trail_colour: Some([1, 2, 3, u8::try_from(kind).ok()?]),
            hit_effect: NonZeroU32::new(item.id()),
        })
    };
    let (fixture, rule) = Fixture::new().with_rule(by_kind);
    let scripted = fixture.player(1, &worn);
    let expected_right = WeaponVisuals {
        glow_effect: NonZeroU32::new(1081),
        trail_colour: Some([1, 2, 3, 81]),
        hit_effect: NonZeroU32::new(95),
    };
    let expected_left = WeaponVisuals {
        glow_effect: NonZeroU32::new(1082),
        trail_colour: Some([1, 2, 3, 82]),
        hit_effect: NonZeroU32::new(105),
    };
    assert_eq!(scripted.right.visuals, expected_right);
    assert_eq!(scripted.left.visuals, expected_left);
    assert_eq!(scripted.plugs["right"].asset, "variant.csplug");
    assert_eq!(scripted.plugs["right"].visuals, expected_right);
    assert_eq!(scripted.plugs["left"].visuals, expected_left);
    let mut plug = Plug::new("mesh.glb", JointRef::Index(0));
    plug.effect_mesh = Some("effect.glb".into());
    assert_eq!(scripted.plugs["right"].glow_effect(&plug), NonZeroU32::new(1081));
    let request = melee_hit_request(
        scripted.right.visuals,
        scripted.left.visuals,
        Vec3::Y,
        &crate::effects::events::EventTable::default(),
        None,
        &mut crate::effects::random::Pcg32::new(1, 0),
    )
    .unwrap();
    assert_eq!(request.effect_id, 95);
    assert_eq!(rule.calls.load(Ordering::Relaxed), 2);
    // Equipping another weapon dresses again and runs the rule on it.
    let changed = fixture.player(1, &[(3, 120)]);
    assert_eq!(changed.right.visuals.hit_effect, NonZeroU32::new(120));
    assert_eq!(changed.right.visuals.glow_effect, NonZeroU32::new(1000));
    assert_eq!(changed.left.visuals, WeaponVisuals::default());
    assert_eq!(rule.calls.load(Ordering::Relaxed), 3);

    let (fixture, _) =
        Fixture::new().with_rule(|_| Some(WeaponVisuals::from_item_columns(Some(0), None, Some(0))));
    let none = fixture.player(1, &worn);
    for visuals in [
        none.right.visuals,
        none.left.visuals,
        none.plugs["right"].visuals,
        none.plugs["left"].visuals,
    ] {
        assert_eq!(visuals, WeaponVisuals::default());
    }

    let (fixture, _) = Fixture::new().with_rule(|_| None);
    let unused = fixture.player(1, &worn);
    assert_eq!(unused.right.visuals, columns_right);
    assert_eq!(unused.left.visuals, columns_left);
}
