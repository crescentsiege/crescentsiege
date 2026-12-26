//! Name plate poses that need no GPU (HUD-072).

use cs_profile::engine::entities::EntitySettings;
use cs_world::{
    animation::SpeedLimits,
    entities::{Outfit as WireOutfit, Player, SocialTag, Spawn, Speeds, Traits, state},
};

use super::*;

fn spawn(id: u32, kind: Kind) -> (Spawn, Traits) {
    let player = kind == Kind::Player;
    (
        Spawn {
            id,
            kind,
            template: 0,
            name: String::new(),
            position: Vec3::ZERO,
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state: 0,
            outfit: WireOutfit::default(),
            player: player.then_some(Player { race: 1, class: 1 }),
            social: player.then(SocialTag::default),
            standing: None,
            companion: None,
            zone_object: None,
            arrival: None,
        },
        Traits {
            speeds: Speeds {
                walk: 2.0,
                run: 5.0,
                back: 2.0,
            },
            template_object: None,
            turns: true,
            look: Some(2),
            model: Some("looks/2.cschr".into()),
            scale: 1.0,
            height: 1.8,
            look_height: None,
            look_radius: None,
            radius: 1.0,
            reach_radius: None,
            death_effect: None,
            remove_on_death: false,
            look_opacity: 1.0,
            hostile: false,
            platform: false,
            sounds: Default::default(),
        },
    )
}

/// A synthetic skeleton's held pose: one character-space joint at each of `heights`.
fn pose(heights: &[f32]) -> Vec<Mat4> {
    heights
        .iter()
        .enumerate()
        .map(|(index, &y)| Mat4::from_translation(Vec3::new(index as f32 * 0.1, y, 0.2)))
        .collect()
}

fn assert_near(actual: Option<f32>, expected: f32) {
    let actual = actual.expect("a held body height");
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

/// HUD-072 (Q-2305): the held pose's highest joint above the position, 0.25 m higher when the joints span less than
/// 0.5 m vertically; none for a model without joints.
#[test]
fn hud_072_held_body_height_is_the_highest_joint_lifted_when_the_pose_lies_flat() {
    let placement = Placement {
        position: Vec3::new(4.0, 10.0, -3.0),
        heading: 1.2,
        scale: Vec3::ONE,
    };
    let world = placement.matrix();
    // Lying flat: joints from 0.05 to 0.3 m (span 0.25 m), so the plate sits 0.25 m above the top one.
    assert_near(
        held_body_height(world, 10.0, &pose(&[0.1, 0.05, 0.3, 0.2])),
        0.3 + 0.25,
    );
    // Slumped against something: joints from 0 to 0.9 m (span 0.9 m), the top joint itself.
    assert_near(held_body_height(world, 10.0, &pose(&[0.0, 0.4, 0.9])), 0.9);
    // Exactly 0.5 m is not less than 0.5 m.
    assert_near(held_body_height(world, 10.0, &pose(&[0.25, 0.75])), 0.75);
    // The placement's scale applies to the joints, as drawn.
    let scaled = Placement {
        scale: Vec3::splat(2.0),
        ..placement
    };
    assert_near(
        held_body_height(scaled.matrix(), 10.0, &pose(&[0.0, 0.4, 0.9])),
        1.8,
    );
    assert_near(
        held_body_height(scaled.matrix(), 10.0, &pose(&[0.1, 0.2])),
        0.4 + 0.25,
    );
    assert_eq!(held_body_height(world, 10.0, &[]), None);
}

/// HUD-072 (Q-2305): a player's plate follows the body only once its death clip has ended and until it stands
/// again; it keeps the standing anchor while the clip still plays, on a placeholder and for any non-player. The own
/// player and other players alike.
#[test]
fn hud_072_a_dead_players_plate_follows_the_body_after_the_death_clip_until_revived() {
    let settings = EntitySettings::default();
    let die_max = f64::from(settings.die_max);
    let mut store = EntityStore::new(settings, SpeedLimits::default());
    let (own, traits) = spawn(1, Kind::Player);
    store.enter(own, traits, 0.0).unwrap();
    let (other, traits) = spawn(2, Kind::Player);
    store.spawn(other, traits, 0.0).unwrap();
    let (npc, traits) = spawn(3, Kind::Npc);
    store.spawn(npc, traits, 0.0).unwrap();
    store.entered();
    let pose_of = |store: &EntityStore, id| plate_pose(store.get(id).unwrap(), false);

    for id in [1, 2, 3] {
        assert_eq!(pose_of(&store, id), PlatePose::Standing, "{id} alive");
    }
    // A sitting character without a sitting clip keeps the standing anchor (ENT-056).
    store.update_state(2, state::SITTING, 100, 0.5).unwrap();
    assert_eq!(pose_of(&store, 2), PlatePose::Standing);

    for id in [1, 2, 3] {
        store.death(id, 1.0);
        assert_eq!(store.get(id).unwrap().life, Life::Dying, "{id}");
        assert_eq!(
            pose_of(&store, id),
            PlatePose::Standing,
            "{id}: the death clip still plays"
        );
    }
    store.finish_presentation(1.0 + die_max);
    for id in [1, 2, 3] {
        assert_eq!(store.get(id).unwrap().life, Life::Corpse, "{id}");
    }
    assert_eq!(pose_of(&store, 1), PlatePose::HeldBody, "own player");
    assert_eq!(pose_of(&store, 2), PlatePose::HeldBody, "other player");
    assert_eq!(
        pose_of(&store, 3),
        PlatePose::Standing,
        "an NPC has no dead plate"
    );
    assert!(plate_follows_body(store.get(2).unwrap()));
    assert_eq!(
        plate_pose(store.get(2).unwrap(), true),
        PlatePose::Standing,
        "a placeholder has no skeleton of its own"
    );

    // Standing again: the standing anchor.
    store.update_state(2, 0, 100, 10.0).unwrap();
    store.respawn(100);
    for id in [1, 2] {
        assert_eq!(store.get(id).unwrap().life, Life::Alive, "{id}");
        assert_eq!(pose_of(&store, id), PlatePose::Standing, "{id} revived");
        assert!(!plate_follows_body(store.get(id).unwrap()));
    }
}
