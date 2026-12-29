use std::sync::Arc;

use cs_formats::character::{ClipTable, Skeleton, Timeline, clips, descriptor};
use cs_profile::engine::entities::{AnimationBinding, AnimationKind, ClipChoice, ClipReference, WeaponKind};

use super::{
    anim::{Bindings, Model},
    sound::{Action, Event, StrikeReaction},
    strike::{Attack, AttackKind, Outcome},
    *,
};

fn spawn(id: u32, kind: Kind, state: u32) -> Spawn {
    Spawn {
        id,
        kind,
        template: 3,
        name: String::new(),
        position: Vec3::new(id as f32, 1.0, 0.0),
        heading: 0.0,
        nation: 1,
        level: 1,
        hp_pct: 100,
        state,
        outfit: Outfit::default(),
        player: (kind == Kind::Player).then_some(Player { race: 1, class: 1 }),
        social: (kind == Kind::Player).then(SocialTag::default),
        standing: None,
        companion: None,
        zone_object: None,
        arrival: None,
    }
}

fn traits(hostile: bool) -> Traits {
    Traits {
        speeds: Speeds {
            walk: 2.0,
            run: 5.0,
            back: 2.0,
        },
        template_object: None,
        turns: true,
        look: Some(1),
        model: Some("characters/hero/hero.cschr".into()),
        scale: 1.0,
        height: 1.8,
        look_height: None,
        look_radius: None,
        radius: 0.5,
        reach_radius: None,
        death_effect: Some(17),
        remove_on_death: false,
        look_opacity: 0.8,
        hostile,
        platform: false,
        sounds: OutfitSounds {
            movement: 2,
            death: [3, 3],
            ..Default::default()
        },
    }
}

fn store(settings: EntitySettings) -> EntityStore {
    let mut store = EntityStore::new(settings, SpeedLimits::default());
    store
        .enter(spawn(1, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    store.spawn(spawn(2, Kind::Npc, 0), traits(false), 0.0).unwrap();
    store
        .spawn(spawn(3, Kind::Monster, 0), traits(true), 0.0)
        .unwrap();
    store.entered();
    store
}

struct Fixture {
    skeleton: Skeleton,
    timeline: Timeline,
    clips: Arc<ClipTable>,
    layers: descriptor::Layers,
}

impl Fixture {
    fn new() -> Self {
        let files = cs_testdata::build_files().unwrap();
        let bytes = |suffix: &str| {
            files
                .iter()
                .find(|(name, _)| name.ends_with(suffix))
                .unwrap()
                .1
                .as_slice()
        };
        Self {
            skeleton: Skeleton::from_slice(bytes("/hero.skel.glb")).unwrap(),
            timeline: Timeline::from_slice(bytes("/hero.timeline.glb")).unwrap(),
            clips: Arc::new(clips::parse(bytes("/hero.csclips")).unwrap()),
            layers: descriptor::parse(bytes("/hero.cschr")).unwrap().layers,
        }
    }

    fn runtime(&self) -> Animation<'_> {
        Animation::new(
            &self.skeleton,
            &self.timeline,
            &self.clips,
            0,
            &self.layers,
            SpeedLimits::default(),
        )
        .unwrap()
    }

    fn model(&self, look: u32, weapon: &str) -> Model {
        Model {
            asset: Arc::from("synthetic character"),
            clips: Arc::clone(&self.clips),
            look: Some(look),
            weapon: Arc::from(weapon),
            upper: true,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        }
    }
}

fn attack(attacker: u32, target: u32, result: Outcome) -> Attack {
    Attack {
        attacker,
        target,
        kind: AttackKind::Strike,
        result,
        hp: 43,
    }
}

#[test]
fn t_ent_02_unloaded_bounds_contact_and_load_fade() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    let own = store.get(1).unwrap();
    assert_eq!(own.pick(), Some(Pick::Body));
    assert_eq!(own.opacity(0.0), 0.8);
    assert_eq!(store.get(2).unwrap().contact().unwrap().height, 1.8);
    store
        .move_remote(
            2,
            MoveSample {
                tick: 1,
                position: Vec3::new(2.5, 1.0, 0.0),
                heading: 0.0,
                mode: Mode::Walk,
                speed: None,
            },
        )
        .unwrap();
    store.advance(0.1, 0.1, |_| Some(0.0));
    assert_eq!(
        store.get(2).unwrap().motion.displayed.position,
        Vec3::new(2.2, 0.0, 0.0)
    );
    assert!(store.drain_sounds().next().is_none());
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.1);
    assert_eq!(store.get(2).unwrap().opacity(0.1), 0.0);
    assert!((store.get(2).unwrap().opacity(0.2) - 0.4).abs() < 1e-5);
}

#[test]
fn t_ent_06_binding_order_choices_overlay_fit_and_sit() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        attack_speed: cs_profile::engine::entities::AttackSpeed::Fit,
        ..Default::default()
    });
    let row = |looks, action: &str, weapon: &str, clips: &[u16], choice, upper| AnimationBinding {
        kind: vec![AnimationKind::Npc],
        looks,
        action: action.into(),
        weapon: weapon.into(),
        clips: clips.iter().copied().map(ClipReference::Index).collect(),
        choice,
        weights: None,
        upper,
        blend: Some(0.0),
    };
    store.bindings = Bindings::for_test(vec![
        row(Some(vec![1]), "idle", "blade", &[99], ClipChoice::First, false),
        row(Some(vec![1]), "idle", "none", &[4], ClipChoice::First, false),
        row(None, "idle", "blade", &[1], ClipChoice::First, false),
        row(None, "idle", "none", &[0], ClipChoice::First, false),
        row(None, "attack_moving", "blade", &[2, 3], ClipChoice::Cycle, true),
        row(None, "sit_down", "none", &[4], ClipChoice::First, false),
        row(None, "stand_up", "none", &[3], ClipChoice::First, false),
    ]);
    let weapons = [
        WeaponKind {
            name: "two".into(),
            right: Some(vec![4]),
            left: Some(vec![8]),
            min_weight: None,
        },
        WeaponKind {
            name: "blade".into(),
            right: Some(vec![4]),
            left: Some(vec![]),
            min_weight: None,
        },
    ];
    assert_eq!(looks::weapon_kind(&weapons, Some(4), Some(8)), "two");
    assert_eq!(looks::weapon_kind(&weapons, Some(4), None), "blade");
    assert_eq!(looks::weapon_kind(&weapons, None, Some(8)), "none");

    let mut runtime = fixture.runtime();
    store.attach_model(2, fixture.model(1, "blade"), None, false, 0.0);
    store.animate(2, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 4);
    store.attach_model(2, fixture.model(2, "blade"), None, true, 0.0);
    store.animate(2, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 1);
    store.update_state(2, state::SITTING, 100, 0.1).unwrap();
    store.animate(2, &mut runtime, 0.1, 0.05).unwrap();
    assert_eq!(runtime.main().clip, 4);
    assert!(store.get(2).unwrap().posture_transition());
    // HUD-072 keeps the standing anchor when the sitting action falls back to idle.
    assert!(!store.get(2).unwrap().has_sitting_pose());
    store.animate(2, &mut runtime, 0.14, 0.4).unwrap();
    store.animate(2, &mut runtime, 0.15, 0.0).unwrap();
    store.update_state(2, 0, 100, 0.2).unwrap();
    store.animate(2, &mut runtime, 0.2, 0.05).unwrap();
    assert_eq!(runtime.main().clip, 3);
    store
        .move_remote(
            2,
            MoveSample {
                tick: 1,
                position: Vec3::new(3.0, 1.0, 0.0),
                heading: 0.0,
                mode: Mode::Walk,
                speed: None,
            },
        )
        .unwrap();
    store.advance(0.3, 0.05, |_| Some(0.0));
    store.animate(2, &mut runtime, 0.3, 0.05).unwrap();
    assert!(!runtime.main().once_and_hold);
    assert_eq!(runtime.main().clip, 1);
    // ANI-041: `sitting` has no binding or clip here, so it played idle and was reported once for this model.
    let reported: Vec<_> = store
        .bindings
        .fell_back
        .iter()
        .map(|(_, action)| action.as_str())
        .collect();
    assert_eq!(reported, ["sitting"]);
    for (time, expected) in [(0.4, 2), (0.5, 3), (0.6, 2)] {
        store.attack(attack(2, 3, Outcome::Hit), time).unwrap();
        store.animate(2, &mut runtime, time, 0.025).unwrap();
        assert_eq!(runtime.upper().unwrap().clip, expected);
    }
    assert!(runtime.upper().unwrap().frame > 65.0);
}

#[test]
fn t_ent_07_scripted_impacts_wait_for_hit_or_timeout() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    let mut runtime = fixture.runtime();
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
    store.attack(attack(2, 3, Outcome::Critical), 0.0).unwrap();
    assert_eq!(store.get(3).unwrap().hp_pct, 43);
    store.animate(2, &mut runtime, 0.4, 0.4).unwrap();
    assert!(store.drain_impacts().next().is_none());
    store.animate(2, &mut runtime, 0.5, 0.1).unwrap();
    assert_eq!(
        store.drain_impacts().next().unwrap().attack.result,
        Outcome::Critical
    );
    assert_eq!(store.get(3).unwrap().anim.last_strike, Some(0.5));
    store.attack(attack(2, 3, Outcome::Block), 0.6).unwrap();
    store.attack(attack(2, 3, Outcome::Miss), 0.7).unwrap();
    assert_eq!(
        store.drain_impacts().next().unwrap().attack.result,
        Outcome::Block
    );
    store.advance(1.8, 0.1, |_| None);
    assert!(store.pending.is_empty());
    assert!(store.drain_impacts().next().is_none());
    store.attack(attack(999, 3, Outcome::Hit), 2.0).unwrap();
    assert_eq!(store.drain_impacts().next().unwrap().attack.target, 3);
}

#[test]
fn t_ent_08_death_waits_holds_revives_and_fades() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        die_max: 2.0,
        corpse_fade: 0.5,
        ..Default::default()
    });
    let (mut attacker, mut victim) = (fixture.runtime(), fixture.runtime());
    for id in [2, 3] {
        store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
    }
    store.attack(attack(2, 3, Outcome::Hit), 0.0).unwrap();
    store.death(3, 0.1);
    assert_eq!(store.get(3).unwrap().life, Life::Doomed);
    assert!(store.drain_death_effects().next().is_none());
    assert!(store.get(3).unwrap().contact().is_none());
    store.despawn(3, Despawn::Died, 0.2);
    store.animate(2, &mut attacker, 0.5, 0.5).unwrap();
    store.finish_presentation(0.5);
    assert_eq!(store.drain_death_effects().next().unwrap().id, 17);
    store.animate(3, &mut victim, 0.6, 0.1).unwrap();
    assert_eq!(store.get(3).unwrap().life, Life::Dying);
    store.animate(3, &mut victim, 1.6, 1.0).unwrap();
    store.finish_presentation(1.6);
    assert_eq!(store.get(3).unwrap().life, Life::Corpse);
    assert_eq!(victim.main().frame, 30.0);
    assert!((store.get(3).unwrap().opacity(1.85) - 0.4).abs() < 1e-5);
    store.update_state(3, 0, 75, 1.9).unwrap();
    assert_eq!(store.get(3).unwrap().life, Life::Alive);
    assert_eq!(store.get(3).unwrap().opacity(2.0), 0.8);
    store.death(1, 2.0);
    store.advance(4.0, 0.1, |_| None);
    assert_eq!(store.own_entity().unwrap().life, Life::Corpse);
    store.respawn(100);
    assert_eq!(store.own_entity().unwrap().life, Life::Alive);
}

#[test]
fn t_ent_09_hidden_enemy_fades_but_exits_interaction_and_sound_immediately() {
    let mut store = store(EntitySettings {
        hidden_fade: 0.5,
        ..Default::default()
    });
    for id in [2, 3] {
        store.update_state(id, state::HIDDEN, 100, 1.0).unwrap();
    }
    let ally = store.get(2).unwrap();
    let enemy = store.get(3).unwrap();
    assert_eq!(ally.opacity(1.5), 0.4);
    assert_eq!(enemy.opacity(1.25), 0.4);
    assert_eq!(enemy.opacity(1.5), 0.0);
    assert!(ally.pick().is_some() && ally.can_sound());
    assert!(enemy.pick().is_none() && enemy.contact().is_none() && !enemy.can_sound());
}

#[test]
fn t_ent_10_looks_revision_preserves_clock_and_reselects_changed_weapon() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    let mut runtime = fixture.runtime();
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
    store.animate(2, &mut runtime, 0.4, 0.4).unwrap();
    let previous = runtime.main().frame;
    let changed = Outfit {
        equipment: vec![(0, 42)],
        ..Default::default()
    };
    store.replace_outfit(2, changed.clone(), None, 0.4).unwrap();
    store.replace_outfit(2, changed, None, 0.5).unwrap();
    assert_eq!(store.get(2).unwrap().looks_revision, 1);
    assert_eq!(store.get(2).unwrap().looks_changed, 0.4);
    store.attach_model(2, fixture.model(1, "none"), None, true, 0.5);
    store.animate(2, &mut runtime, 0.5, 0.0).unwrap();
    assert_eq!(runtime.main().frame, previous);
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.6);
    store.animate(2, &mut runtime, 0.6, 0.0).unwrap();
    assert_eq!(runtime.main().frame, 0.0);
}

fn wear_bands() -> crate::items::outfit::WearBands {
    use cs_profile::engine::items::WearOverlay;
    let overlay = |at_most, texture: &str| WearOverlay {
        at_most,
        texture: texture.to_owned(),
    };
    // Body slots 7 and 8; overlays at 30% and 70%.
    crate::items::outfit::WearBands::with_body_slots(
        &[overlay(0.3, "hard.ktx2"), overlay(0.7, "soft.ktx2")],
        [7, 8],
    )
}

#[test]
fn itm_077_a_wear_change_redresses_only_when_a_chosen_overlay_changes() {
    let mut store = store(EntitySettings::default());
    store.set_wear_bands(wear_bands());
    store
        .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    let looks = |appearance: u16, wear: &[(u8, u8)]| Outfit {
        appearance: vec![appearance],
        equipment: vec![(3, 12), (7, 10), (8, 11)],
        wear: Some(wear.to_vec()),
        ..Default::default()
    };
    // Another player, and the own player before its inventory copy (Q-1571), read `wear` the same way.
    for id in [4, 1] {
        let dressed = |store: &EntityStore| {
            let entity = store.get(id).unwrap();
            (entity.looks_revision, entity.looks_changed)
        };
        store.replace_outfit(id, looks(1, &[(7, 50)]), None, 0.1).unwrap();
        assert_eq!(dressed(&store), (1, 0.1), "{id}");
        // 1% within the same band: the percentages are stored without dressing again.
        store.replace_outfit(id, looks(1, &[(7, 49)]), None, 0.2).unwrap();
        assert_eq!(dressed(&store), (1, 0.1), "{id}");
        assert_eq!(store.get(id).unwrap().outfit.wear, Some(vec![(7, 49)]));
        // A hand's wear, or a body slot listed as full, chooses no new overlay.
        let same = looks(1, &[(3, 1), (7, 49), (8, 100)]);
        store.replace_outfit(id, same.clone(), None, 0.3).unwrap();
        assert_eq!(dressed(&store), (1, 0.1), "{id}");
        assert_eq!(store.get(id).unwrap().outfit, same);
        // Crossing a band, either way, dresses again.
        store.replace_outfit(id, looks(1, &[(7, 30)]), None, 0.4).unwrap();
        assert_eq!(dressed(&store), (2, 0.4), "{id}");
        store.replace_outfit(id, looks(1, &[(7, 31)]), None, 0.5).unwrap();
        assert_eq!(dressed(&store), (3, 0.5), "{id}");
        // Any other looks change dresses again, whatever the wear does.
        store.replace_outfit(id, looks(2, &[(7, 32)]), None, 0.6).unwrap();
        assert_eq!(dressed(&store), (4, 0.6), "{id}");
    }

    // Once the own player has its inventory copy's choices, `wear` alone never dresses it again.
    store.set_own_wear(vec![(7, 1)], 0.7);
    assert_eq!(store.get(1).unwrap().looks_revision, 5);
    store.replace_outfit(1, looks(2, &[(7, 10)]), None, 0.8).unwrap();
    let own = store.get(1).unwrap();
    assert_eq!((own.looks_revision, own.looks_changed), (5, 0.7));
    assert_eq!(own.outfit.wear, Some(vec![(7, 10)]));
}

#[test]
fn itm_077_worn_wear_follows_the_inventory_copy_for_the_own_player_and_wear_for_others() {
    use crate::items::outfit::WornWear;
    let mut store = store(EntitySettings::default());
    store
        .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    // A player without `wear`, the own player included, is full in every slot; an NPC's durability is
    // not known.
    assert_eq!(
        store.get(1).unwrap().worn_wear(true),
        WornWear::Percent(Vec::new())
    );
    assert_eq!(
        store.get(4).unwrap().worn_wear(false),
        WornWear::Percent(Vec::new())
    );
    assert_eq!(store.get(2).unwrap().worn_wear(false), WornWear::Unknown);
    let worn = Outfit {
        equipment: vec![(7, 10)],
        wear: Some(vec![(7, 20)]),
        ..Default::default()
    };
    store.replace_outfit(4, worn, None, 0.1).unwrap();
    assert_eq!(
        store.get(4).unwrap().worn_wear(false),
        WornWear::Percent(vec![(7, 20)])
    );

    // The own player's choices dress it again only when they change.
    store.set_own_wear(vec![(7, 1)], 0.2);
    store.set_own_wear(vec![(7, 1)], 0.3);
    let own = store.get(1).unwrap();
    assert_eq!((own.looks_revision, own.looks_changed), (1, 0.2));
    assert_eq!(own.worn_wear(true), WornWear::Chosen(vec![(7, 1)]));
    store.set_own_wear(vec![(7, 0)], 0.4);
    store.set_own_wear(Vec::new(), 0.5);
    let own = store.get(1).unwrap();
    assert_eq!((own.looks_revision, own.looks_changed), (3, 0.5));
    assert_eq!(own.worn_wear(true), WornWear::Chosen(Vec::new()));
}

#[test]
fn itm_077_the_own_player_uses_its_own_wear_until_its_inventory_copy() {
    use crate::items::outfit::WornWear;
    // Q-1571: until the client sets the choices from its inventory copy, the own player's `EntityLooks`
    // `wear` is read the same way as another player's.
    let mut store = store(EntitySettings::default());
    let worn = Outfit {
        equipment: vec![(7, 10), (8, 11)],
        wear: Some(vec![(7, 20), (8, 90)]),
        ..Default::default()
    };
    store.replace_outfit(1, worn, None, 0.1).unwrap();
    assert_eq!(
        store.get(1).unwrap().worn_wear(true),
        WornWear::Percent(vec![(7, 20), (8, 90)])
    );
    // The inventory copy's choices then win, even when they list no slot.
    store.set_own_wear(Vec::new(), 0.2);
    assert_eq!(
        store.get(1).unwrap().worn_wear(true),
        WornWear::Chosen(Vec::new())
    );
    // Read as another player's, the same record still gives its `wear`.
    assert_eq!(
        store.get(1).unwrap().worn_wear(false),
        WornWear::Percent(vec![(7, 20), (8, 90)])
    );
}

#[test]
fn t_ent_11_clip_sounds_are_positioned_and_require_eligibility() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    let mut runtime = fixture.runtime();
    store.attach_model(3, fixture.model(1, "none"), None, false, 0.0);
    store
        .move_remote(
            3,
            MoveSample {
                tick: 1,
                position: Vec3::new(4.0, 0.0, 0.0),
                heading: 0.0,
                mode: Mode::Walk,
                speed: Some(1.0),
            },
        )
        .unwrap();
    store.advance(0.3, 0.3, |_| Some(0.0));
    store.animate(3, &mut runtime, 0.6, 0.6).unwrap();
    assert!(
        matches!(store.drain_sounds().next(), Some(Event::Clip { actor, action: Action::Moving, .. })
        if actor.id == 3 && actor.position[0] > 3.0 && actor.slots.movement == 2)
    );
    store.update_state(3, state::HIDDEN, 100, 0.7).unwrap();
    store.animate(3, &mut runtime, 1.6, 1.0).unwrap();
    assert!(store.drain_sounds().next().is_none());
}

#[test]
fn t_aud_04_running_strikes_play_both_slots_at_upper_clip_events() {
    let fixture = Fixture::new();
    for kind in [AttackKind::Strike, AttackKind::Ranged] {
        let mut store = store(EntitySettings::default());
        store.bindings = Bindings::for_test(vec![
            binding(AnimationKind::Monster, "run", "none", &[0]),
            AnimationBinding {
                upper: true,
                ..binding(AnimationKind::Monster, "attack_moving", "none", &[1])
            },
            AnimationBinding {
                upper: true,
                ..binding(AnimationKind::Monster, "shoot", "none", &[1])
            },
        ]);
        store.attach_model(3, fixture.model(1, "none"), None, false, 0.0);
        let mut runtime = fixture.runtime();
        store
            .move_remote(
                3,
                MoveSample {
                    tick: 1,
                    position: Vec3::new(4.0, 0.0, 0.0),
                    heading: 0.0,
                    mode: Mode::Run,
                    speed: Some(1.0),
                },
            )
            .unwrap();
        store.advance(0.3, 0.3, |_| Some(0.0));
        store
            .attack(
                Attack {
                    kind,
                    ..attack(3, 2, Outcome::Hit)
                },
                0.3,
            )
            .unwrap();
        store.animate(3, &mut runtime, 1.2, 0.9).unwrap();
        let actions: Vec<_> = store
            .drain_sounds()
            .filter_map(|event| match event {
                Event::Clip { action, event, .. } => Some((action, event)),
                _ => None,
            })
            .collect();
        assert_eq!(
            actions,
            [
                (Action::Attack, clips::EventKind::Sound0),
                (Action::Moving, clips::EventKind::Sound0),
                (Action::Attack, clips::EventKind::Sound1),
                (Action::Moving, clips::EventKind::Sound1),
            ]
        );
    }
}

#[test]
fn t_aud_04_only_the_local_attacker_uses_the_near_blow_position() {
    let mut store = store(EntitySettings::default());
    store
        .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    for (attacker, own) in [(1, true), (4, false)] {
        store.attack(attack(attacker, 3, Outcome::Hit), 0.0).unwrap();
        assert!(
            matches!(store.drain_sounds().next(), Some(Event::Strike { player, target, .. })
            if player == own && target.id == 3)
        );
    }
}

#[test]
fn ent_120_object_npc_with_a_null_look_plays_no_character_sounds_and_is_picked_through_its_object() {
    let mut store = store(EntitySettings::default());
    let mut object_npc = spawn(4, Kind::Npc, 0);
    object_npc.zone_object = Some(61);
    let shape_only = Traits {
        look: None,
        model: None,
        ..traits(false)
    };
    store.spawn(object_npc, shape_only, 0.0).unwrap();
    // A linked entity with its own look keeps its character sounds (ENT-120: "when its look is null").
    let mut linked = spawn(5, Kind::Npc, 0);
    linked.zone_object = Some(62);
    store.spawn(linked, traits(false), 0.0).unwrap();
    let entity = store.get(4).unwrap();
    assert!(entity.drawn_through_object());
    assert!(!entity.can_sound());
    assert_eq!(entity.pick(), Some(Pick::Object(61)));
    assert!(entity.contact().is_none());
    let with_look = store.get(5).unwrap();
    assert!(!with_look.drawn_through_object());
    assert!(with_look.can_sound());
    for (attacker, target) in [(1, 4), (4, 1), (1, 5)] {
        store.attack(attack(attacker, target, Outcome::Hit), 0.0).unwrap();
    }
    let strikes: Vec<_> = store
        .drain_sounds()
        .filter_map(|event| match event {
            Event::Strike { attacker, target, .. } => Some((attacker.map(|actor| actor.id), target.id)),
            Event::Clip { .. } => None,
        })
        .collect();
    assert_eq!(strikes, [(None, 1), (Some(1), 5)]);
}

#[test]
fn t_ent_062_lethal_strike_keeps_impact_without_reaction() {
    let fixture = Fixture::new();
    for (death_waits, outcome, reaction_action) in [
        (false, Outcome::Hit, "hit"),
        (true, Outcome::Hit, "hit"),
        (false, Outcome::Block, "guard"),
        (true, Outcome::Block, "guard"),
    ] {
        let mut store = store(EntitySettings::default());
        store.bindings = Bindings::for_test(vec![
            binding(AnimationKind::Npc, "attack", "none", &[2]),
            binding(AnimationKind::Monster, reaction_action, "none", &[3]),
        ]);
        for id in [2, 3] {
            store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
        }
        let (mut attacker, mut victim) = (fixture.runtime(), fixture.runtime());
        let strike = Attack {
            hp: if death_waits { 43 } else { 0 },
            ..attack(2, 3, outcome)
        };
        store.attack_with_swing(strike, 0.0, death_waits, false).unwrap();
        if death_waits {
            assert!(store.drain_impacts().next().is_none());
            assert!(store.drain_sounds().next().is_none());
            store.death(3, 0.1);
            store.animate(2, &mut attacker, 0.5, 0.5).unwrap();
        }
        assert_eq!(store.drain_impacts().next().unwrap().attack.hp, strike.hp);
        let strikes: Vec<_> = store
            .drain_sounds()
            .filter(|event| matches!(event, Event::Strike { .. }))
            .collect();
        assert!(matches!(
            strikes.as_slice(),
            [Event::Strike { target, reaction: None, .. }] if target.id == 3
        ));
        store.animate(3, &mut victim, 0.5, 0.0).unwrap();
        assert_eq!(victim.main().clip, 0);
    }
}

#[test]
fn t_ent_12_crowding_thresholds_and_effective_draw_limits() {
    let mut store = store(EntitySettings {
        draw_max: 20,
        ..Default::default()
    });
    for count in 3..=100 {
        store
            .spawn(spawn(count + 1, Kind::Monster, 0), traits(true), 0.0)
            .unwrap();
        if let Some(expected) = [(29, 0), (30, 1), (60, 2), (100, 3)]
            .into_iter()
            .find_map(|(threshold, level)| (count == threshold).then_some(level))
        {
            assert_eq!(
                store.crowding(&[30, 60, 100], CrowdingWeight::Count, |_| None),
                expected
            );
        }
    }
    store
        .spawn(spawn(151, Kind::Item, 0), traits(false), 0.0)
        .unwrap();
    assert_eq!(store.crowding_count(CrowdingWeight::Count, |_| None), 100);
    assert_eq!(store.draw_limit(0), Some(20));
    assert_eq!(store.draw_limit(1), Some(1));
    assert_eq!(store.draw_limit(30), Some(20));
}

// ENT-110 (Q-1586): `detail` sums 4 − the update-step LOD over the other characters in view.
#[test]
fn ent_110_detail_crowding_weights_characters_by_update_lod() {
    let thresholds = [30, 60, 100];
    let crowd = |count: u32| {
        let mut store = EntityStore::new(EntitySettings::default(), SpeedLimits::default());
        store
            .enter(spawn(1, Kind::Player, 0), traits(false), 0.0)
            .unwrap();
        for id in 2..2 + count {
            store
                .spawn(spawn(id, Kind::Monster, 0), traits(true), 0.0)
                .unwrap();
        }
        store
    };
    let level = |store: &EntityStore, weight, lod: &dyn Fn(EntityId) -> Option<usize>| {
        store.crowding(&thresholds, weight, |entity| lod(entity.id))
    };
    // Eight characters in view at LOD 0: 32 by detail, 8 by count.
    let store = crowd(8);
    assert_eq!(store.crowding_count(CrowdingWeight::Detail, |_| Some(0)), 32);
    assert_eq!(level(&store, CrowdingWeight::Detail, &|_| Some(0)), 1);
    assert_eq!(level(&store, CrowdingWeight::Count, &|_| Some(0)), 0);
    // Thirty characters behind the camera are culled by the update step.
    let mut store = crowd(30);
    assert_eq!(level(&store, CrowdingWeight::Detail, &|_| None), 0);
    assert_eq!(level(&store, CrowdingWeight::Count, &|_| None), 1);
    // A LOD outside 0 to 3 adds nothing; the own entity is never asked.
    assert_eq!(
        store.crowding_count(CrowdingWeight::Detail, |entity| {
            assert_ne!(entity.id, 1);
            Some(4)
        }),
        0
    );
    // Ten at LOD 3 and five at LOD 0 sum to 30.
    let mixed = |id: EntityId| {
        Some(if id < 12 {
            3
        } else if id < 17 {
            0
        } else {
            4
        })
    };
    assert_eq!(level(&store, CrowdingWeight::Detail, &mixed), 1);
    // Corpses count; removing characters and items do not.
    store
        .spawn(spawn(50, Kind::Player, state::DEAD), traits(true), 0.0)
        .unwrap();
    store.despawn(12, Despawn::OutOfRange, 0.0);
    store.spawn(spawn(40, Kind::Item, 0), traits(false), 0.0).unwrap();
    assert_eq!(store.get(50).unwrap().life, Life::Corpse);
    assert_eq!(store.get(12).unwrap().life, Life::Removing);
    let with_corpse = |entity: &Entity| {
        if entity.id == 50 {
            Some(1)
        } else {
            mixed(entity.id)
        }
    };
    assert_eq!(store.crowding_count(CrowdingWeight::Detail, with_corpse), 29);
}

// ENT-080, HUD-051 (Q-1584): a hidden enemy is seen through `detect` within its horizontal range,
// tested every frame, and through the GM level; only `detect` lets the player pick or select it.
#[test]
fn ent_080_detect_in_range_and_gm_level_see_hidden_enemies() {
    let mut store = store(EntitySettings {
        hidden_fade: 0.3,
        ..Default::default()
    });
    let own = Vec3::new(1.0, 1.0, 0.0);
    let enemy = |id, position| Spawn {
        position,
        ..spawn(id, Kind::Monster, state::HIDDEN)
    };
    // 20 m away horizontally but far above, and 31 m away.
    store
        .spawn(enemy(4, Vec3::new(1.0, 31.0, 20.0)), traits(true), 0.0)
        .unwrap();
    store
        .spawn(enemy(5, Vec3::new(1.0, 1.0, 31.0)), traits(true), 0.0)
        .unwrap();
    store.update_state(3, state::HIDDEN, 100, 0.0).unwrap();
    let now = 1.0;
    let seen = |store: &EntityStore, id| {
        let entity = store.get(id).unwrap();
        (
            entity.opacity(now),
            !entity.unseen_enemy(),
            !entity.hidden_enemy(),
            entity.pick().is_some(),
        )
    };
    assert_eq!(seen(&store, 4), (0.0, false, false, false));

    store.set_viewer(Some(30.0), 0);
    assert_eq!(seen(&store, 4), (0.4, true, true, true));
    assert_eq!(seen(&store, 5), (0.0, false, false, false));
    assert_eq!(store.get(4).unwrap().sight(), Sight::Detect);
    assert!(store.get(4).unwrap().can_sound());
    // The range is tested again every frame.
    store.place_own(own + Vec3::new(0.0, 0.0, 2.0), 0.0, Mode::Stopped, 1.0);
    store.advance(now, 0.0, |_| None);
    assert_eq!(seen(&store, 5), (0.4, true, true, true));
    store.place_own(own, 0.0, Mode::Stopped, 1.0);
    store.advance(now, 0.0, |_| None);
    assert_eq!(seen(&store, 5), (0.0, false, false, false));

    // A level-2 GM sees it with its plate but may not select it.
    store.set_viewer(None, 2);
    assert_eq!(seen(&store, 4), (0.4, true, false, false));
    assert_eq!(store.get(4).unwrap().sight(), Sight::Gm);
    store.set_viewer(None, 1);
    assert_eq!(seen(&store, 4), (0.0, false, false, false));
    // An unseen enemy revealed by the bit fades in from 0, with its exclusions ended at once.
    store.update_state(4, 0, 100, 2.0).unwrap();
    let revealed = store.get(4).unwrap();
    assert_eq!(revealed.opacity(2.0), 0.0);
    assert!((revealed.opacity(2.15) - 0.4).abs() < 1e-6);
    assert!(!revealed.hidden_enemy() && revealed.pick().is_some());
    // Friends are unaffected.
    store.update_state(2, state::HIDDEN, 100, 0.0).unwrap();
    assert_eq!(seen(&store, 2), (0.4, true, true, true));

    let mut never = store_with_gm_level(0);
    never.set_viewer(None, 255);
    assert_eq!(never.get(3).unwrap().opacity(now), 0.0);
}

fn store_with_gm_level(level: u8) -> EntityStore {
    let mut store = store(EntitySettings {
        hidden_gm_level: level,
        ..Default::default()
    });
    store.update_state(3, state::HIDDEN, 100, 0.0).unwrap();
    store
}

// ENT-081 (Q-1589): with `entities.plug_looks_opacity` false the plugs drop the looks row's term.
#[test]
fn ent_081_plugs_can_skip_the_looks_row_opacity() {
    let mut store = store(EntitySettings {
        fade_in: 1.0,
        ..Default::default()
    });
    store
        .spawn(
            spawn(4, Kind::Player, 0),
            Traits {
                look_opacity: 0.5,
                ..traits(false)
            },
            0.0,
        )
        .unwrap();
    let entity = store.get(4).unwrap();
    for (now, parts, plugs) in [(1.0, 0.5, 1.0), (0.4, 0.2, 0.4)] {
        assert!((entity.opacity(now) - parts).abs() < 1e-6, "{now}");
        assert!((entity.plug_opacity(now, false) - plugs).abs() < 1e-6, "{now}");
        assert!((entity.plug_opacity(now, true) - parts).abs() < 1e-6, "{now}");
    }
}

fn binding(kind: AnimationKind, action: &str, weapon: &str, clips: &[u16]) -> AnimationBinding {
    AnimationBinding {
        kind: vec![kind],
        looks: None,
        action: action.into(),
        weapon: weapon.into(),
        clips: clips.iter().copied().map(ClipReference::Index).collect(),
        choice: ClipChoice::First,
        weights: None,
        upper: false,
        blend: Some(0.0),
    }
}

#[test]
fn t_ent_055_min_weight_picks_stance_b_and_its_attack_clips() {
    use cs_profile::engine::entities::StanceWhen;

    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        stance_when: StanceWhen::HostileTarget,
        ..Default::default()
    });
    let player = AnimationKind::Player;
    store.bindings = Bindings::for_test(vec![
        binding(player, "stance_idle", "light", &[0]),
        binding(player, "stance_idle", "heavy", &[1]),
        AnimationBinding {
            choice: ClipChoice::Random,
            ..binding(player, "attack", "heavy", &[2, 3])
        },
        AnimationBinding {
            upper: true,
            ..binding(player, "attack_moving", "heavy", &[4])
        },
    ]);
    store.bindings.weapons = vec![
        WeaponKind {
            name: "heavy".into(),
            right: Some(vec![7]),
            left: None,
            min_weight: Some(100),
        },
        WeaponKind {
            name: "light".into(),
            right: Some(vec![7]),
            left: None,
            min_weight: None,
        },
    ];
    let mut runtime = fixture.runtime();
    for (weight, expected_clip) in [(99, 0), (100, 1)] {
        let right = crate::items::outfit::OutfitHand {
            kind: Some(7),
            weight: Some(weight),
            ..Default::default()
        };
        let weapon = store.dressed_weapon_kind(right, Default::default());
        store.attach_model(1, fixture.model(1, weapon), None, false, 0.0);
        store.judge_stance_targets(None, |_, target, _| target.traits.hostile);
        store.animate(1, &mut runtime, 0.0, 0.0).unwrap();
        assert_eq!(runtime.main().clip, 0);
        store.death(3, 0.0);
        store.judge_stance_targets(Some(3), |_, target, _| target.traits.hostile);
        store.animate(1, &mut runtime, 0.0, 0.0).unwrap();
        assert_eq!(runtime.main().clip, expected_clip);
    }
    store.attack(attack(1, 3, Outcome::Hit), 1.0).unwrap();
    store.animate(1, &mut runtime, 1.0, 0.0).unwrap();
    assert!([2, 3].contains(&runtime.main().clip));
    store.place_own(Vec3::ZERO, 0.0, Mode::Walk, 1.0);
    store.attack(attack(1, 3, Outcome::Hit), 1.1).unwrap();
    store.animate(1, &mut runtime, 1.1, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 1);
    assert_eq!(runtime.upper().unwrap().clip, 4);
}

#[test]
fn t_ent_051_weighted_idle_draws_after_the_clip_ends_and_retries_the_same_clip() {
    use cs_profile::engine::entities::IdleJudge;

    let fixture = Fixture::new();
    let npc = AnimationKind::Npc;
    let exercise = |judge| {
        let mut store = store(EntitySettings {
            idle_judge: judge,
            ..Default::default()
        });
        store.bindings = Bindings::for_test_seed(
            vec![AnimationBinding {
                choice: ClipChoice::Random,
                weights: Some(vec![7, 3, 0]),
                ..binding(npc, "idle", "none", &[0, 1, 4])
            }],
            // A seed whose entity-stream draws (ENG-100) choose clip 0, 0, 1, 0, … by the weights.
            51_325,
        );
        store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
        let mut runtime = fixture.runtime();
        for step in 0..=3 {
            store
                .animate(2, &mut runtime, f64::from(step) * 0.1, 0.1)
                .unwrap();
            assert_eq!(runtime.main().clip, 0);
        }
        store.animate(2, &mut runtime, 1.1, 0.8).unwrap();
        assert_eq!(runtime.main().clip, 0);
        store.animate(2, &mut runtime, 1.2, 0.0).unwrap();
        assert_eq!(runtime.main().clip, 0, "the first redraw chooses the same clip");
        store.animate(2, &mut runtime, 1.3, 0.0).unwrap();
        runtime.main().clip
    };
    assert_eq!(exercise(IdleJudge::Ended), 1);
    assert_eq!(exercise(IdleJudge::EachFrame), 0);
}

#[test]
fn ent_056_rigid_character_draws_its_rest_pose_and_logs_nothing() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    let npc = AnimationKind::Npc;
    store.bindings = Bindings::for_test(vec![
        AnimationBinding {
            choice: ClipChoice::Random,
            ..binding(npc, "idle", "none", &[0, 1])
        },
        binding(npc, "walk", "none", &[2]),
    ]);
    let empty = Arc::new(ClipTable::new(Vec::new()).unwrap());
    let rigid = Model {
        asset: Arc::from("synthetic board"),
        clips: Arc::clone(&empty),
        ..fixture.model(1, "none")
    };
    store.attach_model(2, rigid, None, false, 0.0);
    let mut runtime = Animation::new(
        &fixture.skeleton,
        &fixture.timeline,
        &empty,
        0,
        &fixture.layers,
        SpeedLimits::default(),
    )
    .unwrap();
    store.animate(2, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, crate::animation::Controller::NO_CLIP);
    store
        .move_remote(
            2,
            MoveSample {
                tick: 1,
                position: Vec3::new(2.5, 1.0, 0.0),
                heading: 0.0,
                mode: Mode::Walk,
                speed: None,
            },
        )
        .unwrap();
    store.advance(0.1, 0.1, |_| Some(0.0));
    store.animate(2, &mut runtime, 0.1, 0.1).unwrap();
    assert_eq!(runtime.main().clip, crate::animation::Controller::NO_CLIP);
    assert!(!store.bindings.logged_missing("synthetic board"));
    assert!(store.bindings.fell_back.is_empty());
}

#[test]
fn q_1539_own_stance_is_rejudged_before_the_idle_clip_ends() {
    use cs_profile::engine::entities::{IdleJudge, StanceWhen};

    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        idle_judge: IdleJudge::Ended,
        stance_when: StanceWhen::HostileTarget,
        ..Default::default()
    });
    let player = AnimationKind::Player;
    store.bindings = Bindings::for_test(vec![
        binding(player, "idle", "none", &[0]),
        binding(player, "stance_idle", "none", &[1]),
    ]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    let mut runtime = fixture.runtime();
    store.judge_stance_targets(Some(3), |_, _, _| false);
    store.animate(1, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 0);

    // Hostility can change while the selection stays the same. Switching on
    // auto-attack re-judges the base action even with that unchanged selection.
    store.judge_stance_targets(Some(3), |_, _, _| true);
    store.judge_own_base_action();
    store.animate(1, &mut runtime, 0.1, 0.1).unwrap();
    assert_eq!(runtime.main().clip, 1);

    store.judge_stance_targets(None, |_, _, _| true);
    store.animate(1, &mut runtime, 0.2, 0.1).unwrap();
    assert_eq!(runtime.main().clip, 0);
}

#[test]
fn q_1539_predicted_own_swing_uses_hit0_without_restarting_on_result() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        own_swing: cs_profile::engine::entities::OwnSwing::Predicted,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![AnimationBinding {
        upper: true,
        ..binding(AnimationKind::Player, "attack_moving", "none", &[4])
    }]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    let mut runtime = fixture.runtime();
    let hit = attack(1, 3, Outcome::Hit);

    store.predict_own_swing(0.0);
    assert!(store.own_entity().unwrap().anim.overlay.is_none());
    store.attack(hit, 0.1).unwrap();
    store.animate(1, &mut runtime, 0.1, 0.0).unwrap();
    assert_eq!(
        runtime.main().clip,
        2,
        "fall back to the attack result until SelfStats"
    );
    store.animate(1, &mut runtime, 1.1, 1.0).unwrap();
    assert_eq!(store.drain_impacts().count(), 1);
    // The result's swing ends past its last frame; a swing still playing would not be restarted (Q-2289).
    store.animate(1, &mut runtime, 1.2, 0.1).unwrap();
    assert!(store.own_entity().unwrap().anim.overlay.is_none());

    store.set_own_attack_interval(1.0);
    store.predict_own_swing(2.0);
    store.animate(1, &mut runtime, 2.0, 0.1).unwrap();
    assert_eq!(runtime.main().clip, 2);
    let frame = runtime.main().frame;
    store.attack(hit, 2.1).unwrap();
    assert_eq!(store.drain_impacts().count(), 0, "hit0 is still ahead");
    store.animate(1, &mut runtime, 2.1, 0.0).unwrap();
    assert_eq!(runtime.main().frame, frame, "result must not restart the overlay");
    store.animate(1, &mut runtime, 2.15, 0.05).unwrap(); // Finish the blend before advancing the clip.
    store.animate(1, &mut runtime, 2.65, 0.5).unwrap();
    assert_eq!(store.drain_impacts().count(), 1);
    store.attack(hit, 2.7).unwrap();
    assert_eq!(store.drain_impacts().count(), 1, "hit0 already passed");

    store.predict_own_swing(2.75);
    assert!(!store.own_swing_ready(2.75));
    assert!(
        store.own_swing_ready(3.0),
        "result arrival did not shift the timer"
    );
    store.place_own(Vec3::ZERO, 0.0, Mode::Run, 1.0);
    store.predict_own_swing(3.0);
    store.animate(1, &mut runtime, 3.0, 0.0).unwrap();
    assert_eq!(runtime.upper().unwrap().clip, 4);
    assert!(!store.own_swing_ready(3.0));
    store.set_own_attack_interval(0.5);
    assert!(!store.own_swing_ready(3.49));
    assert!(
        store.own_swing_ready(3.5),
        "use the updated interval for the last swing"
    );
}

/// The predicted swings a run of frames starts: `attackable` is the INP-063 test on each frame,
/// and the client predicts only on frames that pass it (ENT-060).
fn predicted_swings(store: &mut EntityStore, frames: impl IntoIterator<Item = (f64, bool)>) -> Vec<f64> {
    let mut swings = Vec::new();
    for (now, attackable) in frames {
        if attackable {
            let before = store.own_predicted_swing_at;
            store.predict_own_swing(now);
            if store.own_predicted_swing_at != before {
                assert_eq!(store.own_predicted_swing_at, Some(now));
                swings.push(now);
            }
        }
    }
    swings
}

#[test]
fn q_1560_predicted_swings_wait_for_the_interval_since_the_previous_one() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        own_swing: cs_profile::engine::entities::OwnSwing::Predicted,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![binding(AnimationKind::Player, "attack", "none", &[2])]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    store.set_own_attack_interval(1.0);
    // Frames every 1/16 s, exact in binary.
    let frame = |n: u32| f64::from(n) / 16.0;

    // The first swing, with none before it, starts on the first attackable frame.
    assert_eq!(predicted_swings(&mut store, [(frame(32), true)]), [2.0]);
    assert!(store.own_entity().unwrap().anim.overlay.is_some());

    // Auto-attack switched off for 0.25 s and on again: no extra swing until the interval is up.
    let off_and_on = (33..=48).map(|n| (frame(n), !(36..40).contains(&n)));
    assert_eq!(predicted_swings(&mut store, off_and_on), [3.0]);

    // A target flickering in and out of reach (or facing) every frame starts none either.
    let flicker = (49..=80).map(|n| (frame(n), n % 2 == 1));
    assert_eq!(predicted_swings(&mut store, flicker), [4.0 + 1.0 / 16.0]);
}

/// A store under `own_swing = predicted` with the synthetic hero, whose `attack` clip (2) lasts 1 s with its `hit0`
/// 0.467 s in; `attack_moving` binds the same clip on the upper body. The own interval is `interval`.
fn swinging_store(fixture: &Fixture, interval: f32) -> EntityStore {
    let mut store = store(EntitySettings {
        own_swing: cs_profile::engine::entities::OwnSwing::Predicted,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Player, "attack", "none", &[2]),
        AnimationBinding {
            upper: true,
            ..binding(AnimationKind::Player, "attack_moving", "none", &[2])
        },
    ]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    store.set_own_attack_interval(interval);
    store
}

/// The own overlay's action, whether it plays on the upper body, and its serial.
fn own_swing(store: &EntityStore) -> Option<(String, bool, u64)> {
    let own = store.own_entity()?;
    let (name, upper) = own.animation_layers().1?;
    Some((name.to_owned(), upper, own.animation_overlay_serial()?))
}

/// Frames of a sixteenth of a second, exact in binary.
fn sixteenths(n: u32) -> f64 {
    f64::from(n) / 16.0
}

const ARMED: super::strike::OwnSwingFrame = super::strike::OwnSwingFrame {
    armed: true,
    attackable: true,
    command: None,
    cut: false,
};

/// T-ENT-07 (ENT-060, Q-2289): standing with auto-attack on, the swing the interval starts is followed by another
/// on the frame it ends, so a swing plays at every animation step whether the interval is three clip lengths
/// or half of one; an interval passing while a swing plays does not restart it, the repeats do not move INP-085's
/// swing timer, and an own result's strike resolves at the repeat's `hit0`.
#[test]
fn t_ent_07_q_2289_the_standing_swing_repeats_without_a_gap_and_is_never_restarted() {
    let fixture = Fixture::new();
    let mut runs = Vec::new();
    for interval in [3.0, 0.5] {
        let mut store = swinging_store(&fixture, interval);
        let mut runtime = fixture.runtime();
        let mut chain = super::strike::OwnSwingChain::default();
        let (mut starts, mut last, mut impacts) = (Vec::new(), None, Vec::new());
        for n in 0..=72 {
            let now = sixteenths(n);
            store.update_own_swing(now, &mut chain, ARMED);
            let (name, upper, serial) =
                own_swing(&store).unwrap_or_else(|| panic!("{interval}: no swing at {now} s"));
            assert_eq!((name.as_str(), upper), ("attack", false));
            if Some(serial) != last {
                assert!(last.is_none(), "{interval}: a playing swing restarted at {now} s");
                starts.push(now);
            }
            if interval == 3.0 && n == 20 {
                // 1.25 s: the first repeat plays, its hit0 still ahead.
                assert!(chain.repeating());
                store.attack(attack(1, 3, Outcome::Hit), now).unwrap();
            }
            store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
            impacts.push(store.drain_impacts().count());
            // A swing that ends is followed by the next in this animation update.
            last = own_swing(&store).map(|swing| swing.2);
            if last != Some(serial) {
                assert!(last.is_some(), "{interval}: no repeat at {now} s");
                assert_eq!(
                    runtime.main().frame,
                    fixture.clips.get(2).unwrap().start,
                    "{interval}: the next swing starts at its first frame at {now} s"
                );
                starts.push(now);
            }
            if interval == 3.0 && (16..48).contains(&n) {
                assert!(!store.own_swing_ready(now), "the repeats are no interval swings");
            }
        }
        if interval == 3.0 {
            assert_eq!(impacts[20], 0, "the result started no swing and waits for hit0");
            assert_eq!(
                impacts.iter().sum::<usize>(),
                1,
                "it resolved at the repeat's hit0"
            );
        }
        let gaps: Vec<_> = starts.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(
            gaps.iter().all(|&gap| (1.0..=1.0 + 1.0 / 16.0).contains(&gap)),
            "{interval}: swings start a clip length apart: {starts:?}"
        );
        assert!(starts.len() >= 4, "{interval}: {starts:?}");
        runs.push(starts);
    }
    assert_eq!(
        runs[0], runs[1],
        "the interval does not change the standing swings"
    );
}

/// T-ENT-07 (ENT-060, Q-2289): the standing repeat starts in the animation update of the frame the swing before it
/// ends, so after every animation step an `attack` plays and no frame shows the ended swing held at its last frame;
/// the new swing's clip is at its first frame, with none of that frame's time carried into it, and the next frame's
/// swing update keeps it. A predicted swing outside a chain does not repeat.
#[test]
fn t_ent_07_q_2289_the_standing_repeat_starts_on_the_frame_the_swing_ends() {
    let fixture = Fixture::new();
    let first_frame = fixture.clips.get(2).unwrap().start;
    let mut store = swinging_store(&fixture, 10.0);
    let mut runtime = fixture.runtime();
    let mut chain = super::strike::OwnSwingChain::default();
    let (mut repeats, mut shown) = (Vec::new(), None);
    for n in 0..=60 {
        let now = sixteenths(n);
        store.update_own_swing(now, &mut chain, ARMED);
        let before = own_swing(&store).map(|swing| swing.2);
        if n > 0 {
            assert_eq!(before, shown, "the swing update kept the swing at {now} s");
        }
        store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
        let (name, upper, serial) =
            own_swing(&store).unwrap_or_else(|| panic!("no swing plays after the animation at {now} s"));
        assert_eq!((name.as_str(), upper), ("attack", false));
        assert_eq!(runtime.main().clip, 2);
        if n > 0 && Some(serial) != before {
            assert_eq!(
                runtime.main().frame,
                first_frame,
                "the repeat starts at its first frame at {now} s"
            );
            repeats.push(now);
        }
        shown = Some(serial);
    }
    assert!(chain.repeating());
    assert!(repeats.len() >= 2, "{repeats:?}");

    let mut store = swinging_store(&fixture, 10.0);
    let mut runtime = fixture.runtime();
    store.predict_own_swing(0.0);
    for n in 0..=30 {
        store.animate(1, &mut runtime, sixteenths(n), 1.0 / 16.0).unwrap();
    }
    assert_eq!(own_swing(&store), None, "no chain, no repeat");
}

/// [`swinging_store`] under `struck_while_moving = upper_always`, with `hit` bound on the upper body to the short
/// `upper_salute` clip (4), which ends well before the 1 s swing.
fn reacting_store(fixture: &Fixture, interval: f32) -> EntityStore {
    let mut store = store(EntitySettings {
        own_swing: cs_profile::engine::entities::OwnSwing::Predicted,
        struck_while_moving: cs_profile::engine::entities::MovingReaction::UpperAlways,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Player, "attack", "none", &[2]),
        AnimationBinding {
            upper: true,
            ..binding(AnimationKind::Player, "attack_moving", "none", &[2])
        },
        AnimationBinding {
            upper: true,
            ..binding(AnimationKind::Player, "hit", "none", &[4])
        },
    ]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    store.set_own_attack_interval(interval);
    store
}

/// T-ENT-07 (ENT-060, ENT-062; Q-2292): struck mid-swing while standing, under `upper_always`, the swing's main clip
/// runs on to its end under the upper-body reaction and the whole body follows it again when the reaction ends. Its
/// repeat stops: with an interval of three clip lengths nothing plays after it until the interval's swing; with one
/// of half a clip length the interval passes while it plays, so it repeats on the frame it ends.
#[test]
fn t_ent_07_q_2292_struck_standing_the_swing_runs_to_its_end_and_repeats_only_after_an_interval() {
    let fixture = Fixture::new();
    let clip = fixture.clips.get(2).unwrap();
    for interval in [3.0, 0.5] {
        let mut store = reacting_store(&fixture, interval);
        let mut runtime = fixture.runtime();
        let mut chain = super::strike::OwnSwingChain::default();
        let mut frames = Vec::new();
        for n in 0..=56 {
            let now = sixteenths(n);
            store.update_own_swing(now, &mut chain, ARMED);
            if n == 2 {
                store.attack(attack(3, 1, Outcome::Hit), now).unwrap();
            }
            store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
            let main = runtime.main();
            let upper = runtime.upper().map(|upper| upper.clip);
            frames.push((own_swing(&store), main.clip, main.frame, upper));
        }
        let (name, upper, serial) = frames[0].0.clone().unwrap();
        assert_eq!((name.as_str(), upper), ("attack", false));
        assert_eq!(
            frames[2].3,
            Some(4),
            "{interval}: the reaction plays on the upper body"
        );
        let ran = frames
            .iter()
            .take_while(|frame| frame.0.as_ref().is_some_and(|swing| swing.2 == serial))
            .count();
        let swing = &frames[..ran];
        assert!(
            ran >= 15,
            "{interval}: the swing plays on under the reaction: {frames:?}"
        );
        assert!(
            swing.iter().all(|frame| frame.1 == 2) && swing.windows(2).all(|pair| pair[0].2 <= pair[1].2),
            "{interval}: its main clip runs on: {swing:?}"
        );
        assert!(
            swing[3..].iter().any(|frame| frame.3.is_none()),
            "{interval}: the whole body follows it again when the reaction ends: {swing:?}"
        );
        if interval == 3.0 {
            assert_eq!((frames[ran].1, frames[ran].2), (2, clip.end), "it ran to its end");
            assert!(
                frames[ran..48].iter().all(|frame| frame.0.is_none()),
                "no repeat: {:?}",
                &frames[ran..48]
            );
            let next = frames[48].0.clone().unwrap();
            assert_eq!(next.0, "attack", "the interval's swing comes next");
            assert_ne!(next.2, serial);
        } else {
            let next = frames[ran].0.clone().unwrap();
            assert_eq!(next.0, "attack", "the interval passed during it: it repeats");
            assert_eq!((frames[ran].1, frames[ran].2), (2, clip.start));
        }
    }
}

/// T-ENT-07 (ENT-060, ENT-062; Q-2292): moving with forward held, under `upper_always`, a hit's reaction takes the
/// upper-body swing's place for one frame, whether the strike resolves before or after that frame's swing update,
/// and the next frame's command starts `attack_moving` again from its first frame.
#[test]
fn t_ent_07_q_2292_struck_with_forward_held_the_moving_swing_starts_again_on_the_next_frame() {
    use super::strike::{OwnSwingChain, OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    let command = |changed| OwnSwingFrame {
        command: Some(SwingCommand { changed }),
        ..ARMED
    };
    for before_update in [false, true] {
        let mut store = reacting_store(&fixture, 10.0);
        let mut runtime = fixture.runtime();
        let mut chain = OwnSwingChain::default();
        let mut swings = Vec::new();
        for n in 0..8 {
            let now = sixteenths(n);
            store.place_own(Vec3::ZERO, 0.0, Mode::Run, 1.0);
            if n == 4 && before_update {
                store.attack(attack(3, 1, Outcome::Hit), now).unwrap();
            }
            store.update_own_swing(now, &mut chain, command(n == 0));
            if n == 4 && !before_update {
                store.attack(attack(3, 1, Outcome::Hit), now).unwrap();
            }
            store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
            let upper = runtime.upper().map(|upper| (upper.clip, upper.frame));
            swings.push((own_swing(&store), upper));
        }
        let (name, upper, serial) = swings[3].0.clone().unwrap();
        assert_eq!((name.as_str(), upper), ("attack_moving", true));
        assert!(
            swings[..4]
                .iter()
                .all(|swing| swing.0.as_ref().map(|own| own.2) == Some(serial))
        );
        assert_eq!(
            (
                swings[4].0.as_ref().map(|own| own.0.as_str()),
                swings[4].1.map(|upper| upper.0)
            ),
            (Some("hit"), Some(4)),
            "{before_update}: the reaction shows for one frame: {swings:?}"
        );
        let (name, upper, again) = swings[5].0.clone().unwrap();
        assert_eq!((name.as_str(), upper), ("attack_moving", true), "{swings:?}");
        assert_ne!(again, serial);
        assert_eq!(
            swings[5].1, swings[0].1,
            "{before_update}: from its first frame, as a new swing"
        );
        assert!(
            swings[6..]
                .iter()
                .all(|swing| swing.0.as_ref().map(|own| own.2) == Some(again))
        );
    }
}

/// One frame of the own entity under [`swinging_store`] in `mode`: the swing shown after the swing update, and the
/// upper controller's clip, frame and whether it has ended after the animation.
type ClosingFrame = (Option<(String, bool, u64)>, Option<(usize, f32, bool)>);

fn closing_frame(
    store: &mut EntityStore,
    runtime: &mut Animation<'_>,
    chain: &mut super::strike::OwnSwingChain,
    n: u32,
    mode: Mode,
    changed: Option<bool>,
) -> ClosingFrame {
    let now = sixteenths(n);
    store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
    let swing = super::strike::OwnSwingFrame {
        command: changed.map(|changed| super::strike::SwingCommand { changed }),
        ..ARMED
    };
    store.update_own_swing(now, chain, swing);
    let shown = own_swing(store);
    store.animate(1, runtime, now, 1.0 / 16.0).unwrap();
    let upper = runtime
        .upper()
        .map(|upper| (upper.clip, upper.frame, upper.has_ended()));
    (shown, upper)
}

/// T-ENT-07 (ENT-060, ANI-022; Q-2293): with forward held, the moving swing plays on the upper body through its
/// closing: the next `attack_moving` starts on the first frame after the upper controller is cleared, not on the
/// frame the clip reaches its end, under `blend` and `hold` alike, and the runtime closes as the store says.
#[test]
fn t_ent_07_q_2293_with_forward_held_the_next_moving_swing_starts_after_the_closing() {
    use crate::animation::UpperClosing;

    let fixture = Fixture::new();
    for closing in [UpperClosing::Blend, UpperClosing::Hold] {
        let mut store = swinging_store(&fixture, 10.0);
        store.upper_closing = closing;
        let mut runtime = fixture.runtime();
        let mut chain = super::strike::OwnSwingChain::default();
        let frames: Vec<_> = (0..30)
            .map(|n| closing_frame(&mut store, &mut runtime, &mut chain, n, Mode::Run, Some(n == 0)))
            .collect();
        assert_eq!(runtime.upper_closing(), closing);
        let (name, upper, first) = frames[0].0.clone().unwrap();
        assert_eq!((name.as_str(), upper), ("attack_moving", true));
        let end = frames
            .iter()
            .position(|frame| frame.1.is_some_and(|upper| upper.2))
            .unwrap_or_else(|| panic!("{closing:?}: the clip reaches its end: {frames:?}"));
        let cleared = frames
            .iter()
            .position(|frame| frame.1.is_none())
            .unwrap_or_else(|| panic!("{closing:?}: the controller clears: {frames:?}"));
        assert!(
            cleared > end + 1,
            "{closing:?}: the closing spans frames: {frames:?}"
        );
        assert!(
            frames[..=cleared]
                .iter()
                .all(|frame| frame.0.as_ref().map(|swing| swing.2) == Some(first)),
            "{closing:?}: the swing plays on through its closing: {frames:?}"
        );
        let (name, upper, next) = frames[cleared + 1].0.clone().unwrap();
        assert_eq!((name.as_str(), upper), ("attack_moving", true));
        assert_ne!(
            next, first,
            "{closing:?}: the next swing starts after the controller clears"
        );
        assert_eq!(
            frames[cleared + 1].1,
            frames[0].1,
            "{closing:?}: from its first frame: {frames:?}"
        );
    }
}

/// T-ENT-07 (ENT-060, ANI-022; Q-2293): a command that changes the movement state during the moving swing's closing
/// ends it at once, closing included, and the new swing starts on the same frame: `attack` on release, `attack_moving`
/// on a change to walking backward.
#[test]
fn t_ent_07_q_2293_a_movement_change_during_the_closing_starts_the_new_swing_at_once() {
    use crate::animation::UpperClosing;

    let fixture = Fixture::new();
    // The swings start without a blend, so the first frame of a swing is one step past the clip's start.
    let clip = fixture.clips.get(2).unwrap();
    let first_frame = clip.start + clip.rate / 16.0;
    for closing in [UpperClosing::Blend, UpperClosing::Hold] {
        for mode in [Mode::Stopped, Mode::Back] {
            let mut store = swinging_store(&fixture, 10.0);
            store.upper_closing = closing;
            let mut runtime = fixture.runtime();
            let mut chain = super::strike::OwnSwingChain::default();
            let mut n = 0;
            let first = loop {
                let frame = closing_frame(&mut store, &mut runtime, &mut chain, n, Mode::Run, Some(n == 0));
                n += 1;
                if frame.1.is_some_and(|upper| upper.2) {
                    break frame.0.unwrap();
                }
                assert!(n < 30, "{closing:?}: the clip reaches its end");
            };
            assert_eq!((first.0.as_str(), first.1), ("attack_moving", true));
            let (shown, upper) = closing_frame(&mut store, &mut runtime, &mut chain, n, mode, Some(true));
            let (name, on_upper, serial) =
                shown.unwrap_or_else(|| panic!("{closing:?} {mode:?}: a swing on the change frame"));
            assert_ne!(serial, first.2, "{closing:?} {mode:?}: the closing ended at once");
            if mode == Mode::Stopped {
                assert_eq!((name.as_str(), on_upper), ("attack", false));
                assert_eq!(upper, None, "{closing:?}: the whole body swings");
                assert_eq!((runtime.main().clip, runtime.main().frame), (2, first_frame));
            } else {
                assert_eq!((name.as_str(), on_upper), ("attack_moving", true));
                assert_eq!(
                    upper,
                    Some((2, first_frame, false)),
                    "{closing:?}: from its first frame"
                );
            }
        }
    }
}

/// ANI-022 (Q-2293): a store made from a profile closes every runtime it animates by `anim.upper_closing`.
#[test]
fn q_2293_the_store_closes_its_runtimes_by_the_profile() {
    use crate::animation::UpperClosing;
    use cs_profile::{EngineTables, MemorySource, ProfileSchema};

    let schema = ProfileSchema::from_registrars(&[crate::animation::register_profile]).unwrap();
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = \"synthetic\"\nversion = \"1.0.0\"\nprofile_api = \"3.0\"\n[parts]\nvalues = [\"anim\"]\n",
        )
        .with("profile/anim.toml", "upper_closing = \"hold\"");
    let profile = Profile::load(&source, &schema, &EngineTables::new()).unwrap();
    let fixture = Fixture::new();
    let mut store = EntityStore::with_profile(&profile, 0);
    store
        .enter(spawn(1, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    store.entered();
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    let mut runtime = fixture.runtime();
    assert_eq!(runtime.upper_closing(), UpperClosing::Blend);
    store.animate(1, &mut runtime, 0.0, 1.0 / 16.0).unwrap();
    assert_eq!(runtime.upper_closing(), UpperClosing::Hold);
}

/// T-ENT-07 (ENT-060, Q-2289): pressing forward ends the standing swing and starts `attack_moving` on that frame,
/// holding it starts another each time one ends, and releasing it starts one `attack`, which does not repeat; with
/// the target not attackable, or not armed (a main cast in progress), a command starts none.
#[test]
fn t_ent_07_q_2289_movement_commands_start_moving_and_stopping_swings_but_not_during_a_main_cast() {
    use super::strike::{OwnSwingChain, OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    let mut store = swinging_store(&fixture, 10.0);
    let mut runtime = fixture.runtime();
    let mut chain = OwnSwingChain::default();
    let command = |changed| OwnSwingFrame {
        command: Some(SwingCommand { changed }),
        ..ARMED
    };
    let upper_clip = std::cell::Cell::new(None);
    let mut frame = |store: &mut EntityStore, n: u32, mode: Mode, swing: OwnSwingFrame| {
        let now = sixteenths(n);
        store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
        store.update_own_swing(now, &mut chain, swing);
        let shown = own_swing(store);
        store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
        upper_clip.set(runtime.upper().map(|upper| upper.clip));
        shown
    };
    let standing = frame(&mut store, 0, Mode::Stopped, ARMED).unwrap();
    assert_eq!((standing.0.as_str(), standing.1), ("attack", false));
    for n in 1..4 {
        assert_eq!(frame(&mut store, n, Mode::Stopped, ARMED), Some(standing.clone()));
    }

    let pressed = frame(&mut store, 4, Mode::Run, command(true)).unwrap();
    assert_eq!(
        (pressed.0.as_str(), pressed.1),
        ("attack_moving", true),
        "on the press frame"
    );
    assert_ne!(pressed.2, standing.2);
    assert_eq!(upper_clip.get(), Some(2));
    let mut serials = vec![pressed.2];
    for n in 5..45 {
        let (name, upper, serial) = frame(&mut store, n, Mode::Run, command(false)).unwrap();
        assert_eq!(
            (name.as_str(), upper),
            ("attack_moving", true),
            "held at {} s",
            sixteenths(n)
        );
        if serials.last() != Some(&serial) {
            serials.push(serial);
        }
    }
    assert!(
        serials.len() >= 3,
        "holding forward repeats the moving swing: {serials:?}"
    );

    let released = frame(&mut store, 45, Mode::Stopped, command(true)).unwrap();
    assert_eq!(
        (released.0.as_str(), released.1),
        ("attack", false),
        "on the release frame"
    );
    assert_ne!(Some(&released.2), serials.last());
    let mut shown = Vec::new();
    for n in 46..100 {
        shown.push(frame(&mut store, n, Mode::Stopped, ARMED).map(|swing| swing.2));
    }
    let played = shown
        .iter()
        .take_while(|serial| **serial == Some(released.2))
        .count();
    assert!(
        (14..=17).contains(&played),
        "the stop's swing plays once: {shown:?}"
    );
    assert!(
        shown[played..].iter().all(Option::is_none),
        "and does not repeat by itself: {shown:?}"
    );

    let unattackable = OwnSwingFrame {
        attackable: false,
        ..command(true)
    };
    assert_eq!(frame(&mut store, 100, Mode::Run, unattackable), None);
    let casting = OwnSwingFrame {
        armed: false,
        ..command(true)
    };
    assert_eq!(
        frame(&mut store, 101, Mode::Stopped, casting),
        None,
        "none during a main cast"
    );
    assert_eq!(frame(&mut store, 102, Mode::Run, casting), None);
}

/// T-ENT-07 (ENT-060, Q-2289): auto-attack on, forward pressed during the interval's swing and released two frames
/// later. The stop's `attack` plays once, though the interval passes while it plays, and the figure stands in the
/// stance until the interval has next passed; the swing that starts then is the interval's and repeats without a gap.
#[test]
fn t_ent_07_q_2289_the_stop_swing_plays_once_and_the_next_interval_swing_repeats() {
    use super::strike::{OwnSwingChain, OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    // The interval is the clip's length: it passes at 1 s, while the stop's swing (from 0.375 s) plays.
    let mut store = swinging_store(&fixture, 1.0);
    let mut runtime = fixture.runtime();
    let mut chain = OwnSwingChain::default();
    let command = |changed| OwnSwingFrame {
        command: Some(SwingCommand { changed }),
        ..ARMED
    };
    let mut shown = Vec::new();
    let mut repeating = Vec::new();
    for n in 0..=64 {
        let (mode, swing) = match n {
            4 => (Mode::Run, command(true)),
            5 => (Mode::Run, command(false)),
            6 => (Mode::Stopped, command(true)),
            _ => (Mode::Stopped, ARMED),
        };
        let now = sixteenths(n);
        store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
        store.update_own_swing(now, &mut chain, swing);
        repeating.push(chain.repeating());
        store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
        shown.push(own_swing(&store));
    }
    let (name, upper, first) = shown[0].clone().unwrap();
    assert_eq!((name.as_str(), upper), ("attack", false), "the interval's swing");
    let (name, upper, moving) = shown[5].clone().unwrap();
    assert_eq!((name.as_str(), upper), ("attack_moving", true), "{shown:?}");
    assert_ne!(moving, first);
    let (name, upper, stop) = shown[6].clone().unwrap();
    assert_eq!((name.as_str(), upper), ("attack", false), "the stop's swing");
    assert_ne!(stop, moving);
    let played = shown[6..]
        .iter()
        .take_while(|swing| swing.as_ref().map(|swing| swing.2) == Some(stop))
        .count();
    assert!(
        (14..=17).contains(&played),
        "the stop's swing plays once: {shown:?}"
    );
    let ended = 6 + played;
    assert!(ended < 32, "{shown:?}");
    assert!(
        shown[ended..32].iter().all(Option::is_none),
        "it does not repeat, though the interval passed while it played: the stance until 2 s: {:?}",
        &shown[ended..32]
    );
    assert!(
        !repeating[6..32].iter().any(|&repeating| repeating),
        "no chain holds it: {repeating:?}"
    );
    let (name, upper, next) = shown[32].clone().unwrap();
    assert_eq!(
        (name.as_str(), upper),
        ("attack", false),
        "the interval's swing at 2 s"
    );
    assert_ne!(next, stop);
    assert!(
        shown[32..].iter().all(Option::is_some),
        "it repeats without a gap: {:?}",
        &shown[32..]
    );
    let mut serials: Vec<_> = shown[32..].iter().flatten().map(|swing| swing.2).collect();
    serials.dedup();
    assert!(serials.len() >= 2, "it repeats: {serials:?}");
    assert!(repeating[32..].iter().all(|&repeating| repeating));
}

/// ENT-060 (Q-2289): the repeats go on while the target is not attackable between intervals, and end when it is
/// not attackable as the interval passes, or when the swings are no longer armed; without a cut (Q-2316) the swing
/// playing then plays out.
#[test]
fn q_2289_repeats_end_with_auto_attack_or_an_unattackable_target_at_the_interval() {
    use super::strike::{OwnSwingChain, OwnSwingFrame};

    let fixture = Fixture::new();
    for case in ["unattackable", "auto-attack off"] {
        let mut store = swinging_store(&fixture, 1.5);
        let mut runtime = fixture.runtime();
        let mut chain = OwnSwingChain::default();
        let (mut starts, mut last) = (Vec::new(), None);
        // To 3 s: the 2.5 s swing is the interval's, and repeats when it ends.
        for n in 0..=48 {
            let now = sixteenths(n);
            let swing = if case == "unattackable" {
                OwnSwingFrame {
                    attackable: n < 24 && !(14..=17).contains(&n) || n >= 40,
                    ..ARMED
                }
            } else {
                OwnSwingFrame {
                    armed: !(8..40).contains(&n),
                    ..ARMED
                }
            };
            store.update_own_swing(now, &mut chain, swing);
            let serial = own_swing(&store).map(|swing| swing.2);
            if serial.is_some() && serial != last {
                starts.push(now);
            }
            last = serial;
            store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
        }
        assert_eq!(
            starts.len(),
            if case == "unattackable" { 3 } else { 2 },
            "{case}: {starts:?}"
        );
        assert_eq!(starts[0], 0.0);
        if case == "unattackable" {
            assert!(
                (1.0..1.1).contains(&starts[1]),
                "{case}: the repeat ignores the frames between: {starts:?}"
            );
        }
        assert_eq!(
            *starts.last().unwrap(),
            2.5,
            "{case}: the next interval swing: {starts:?}"
        );
    }
}

/// One frame of [`cut_strike_frames`]: the own movement and the swings' frame.
type CutFrame = (Mode, super::strike::OwnSwingFrame);

/// What 40 frames of a sixteenth of a second give an own strike (ENT-060, Q-2319): the own standing swing of
/// [`swinging_store`] (its interval 10 s, so the interval starts no second one) starts at frame 0, and an own `Hit`
/// on the monster (3) leaving `hp` % arrives at frame 1, pending on that swing's `hit0`. `frame(n, store)` gives each
/// frame's movement and swing frame, after the store advanced and before the swings. Returns each frame's impacts,
/// strike sounds, and whether the strike still waited at its end.
fn cut_strike_frames(
    fixture: &Fixture,
    store: &mut EntityStore,
    hp: u8,
    mut frame: impl FnMut(u32, &mut EntityStore) -> CutFrame,
) -> (Vec<usize>, Vec<usize>, Vec<bool>) {
    let mut runtime = fixture.runtime();
    let mut chain = super::strike::OwnSwingChain::default();
    let (mut impacts, mut sounds, mut pending) = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..40 {
        let now = sixteenths(n);
        store.advance(now, 1.0 / 16.0, |_| None);
        let (mode, swing) = frame(n, store);
        store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
        if n == 1 {
            store
                .attack(
                    Attack {
                        hp,
                        ..attack(1, 3, Outcome::Hit)
                    },
                    now,
                )
                .unwrap();
        }
        store.update_own_swing(now, &mut chain, swing);
        store.animate(1, &mut runtime, now, 1.0 / 16.0).unwrap();
        impacts.push(store.drain_impacts().count());
        sounds.push(
            store
                .drain_sounds()
                .filter(|event| matches!(event, Event::Strike { .. }))
                .count(),
        );
        pending.push(!store.pending.is_empty());
    }
    (impacts, sounds, pending)
}

/// The frame of the only impact in `impacts`.
fn only_impact(impacts: &[usize]) -> usize {
    assert_eq!(impacts.iter().sum::<usize>(), 1, "{impacts:?}");
    impacts.iter().position(|&count| count > 0).unwrap()
}

/// The frame on which the uncut swing's `hit0` resolves the strike of [`cut_strike_frames`].
fn uncut_hit0(fixture: &Fixture) -> usize {
    let mut store = swinging_store(fixture, 10.0);
    let (impacts, ..) = cut_strike_frames(fixture, &mut store, 43, |_, _| (Mode::Stopped, ARMED));
    only_impact(&impacts)
}

/// The frame the cut strike's `entities.strike_wait` (1 s) after its arrival at frame 1 passes.
const CUT_STRIKE_DEADLINE: usize = 17;

/// The frame of [`cut_strike_frames`] that cuts the swing.
const CUT_FRAME: u32 = 2;

/// Auto-attack going off at [`CUT_FRAME`], and off after it.
fn auto_attack_cut(n: u32) -> CutFrame {
    use super::strike::OwnSwingFrame;
    match n {
        0..CUT_FRAME => (Mode::Stopped, ARMED),
        _ => (
            Mode::Stopped,
            OwnSwingFrame {
                armed: false,
                cut: n == CUT_FRAME,
                ..ARMED
            },
        ),
    }
}

/// T-ENT-07 (ENT-060, ENT-061; Q-2316, Q-2319): auto-attack's cut and a command that starts the run (the target then
/// out of reach, so no moving swing starts) both end the standing swing before its `hit0`, and its strike waits the
/// same: no swing or skill action follows, so it shows nothing and resolves unseen at `strike_wait`; uncut, it
/// resolves at the swing's `hit0`, which comes earlier.
#[test]
fn ent_060_q2316_a_pending_strike_resolves_as_when_a_movement_command_ends_the_swing() {
    use super::strike::{OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    assert!(uncut_hit0(&fixture) < CUT_STRIKE_DEADLINE);
    let mut resolved = Vec::new();
    for cause in ["movement", "cut"] {
        let mut store = swinging_store(&fixture, 10.0);
        let (impacts, sounds, pending) = cut_strike_frames(&fixture, &mut store, 43, |n, store| {
            if n == CUT_FRAME + 1 && cause == "movement" {
                assert_eq!(own_swing(store), None, "the run ended the swing");
            }
            match cause {
                "movement" if n >= CUT_FRAME => (
                    Mode::Run,
                    OwnSwingFrame {
                        attackable: false,
                        command: Some(SwingCommand {
                            changed: n == CUT_FRAME,
                        }),
                        ..ARMED
                    },
                ),
                _ => auto_attack_cut(n),
            }
        });
        assert_eq!(impacts.iter().sum::<usize>(), 0, "{cause}: {impacts:?}");
        assert_eq!(sounds.iter().sum::<usize>(), 0, "{cause}: {sounds:?}");
        resolved.push(pending.iter().skip(2).position(|&waits| !waits).unwrap() + 2);
    }
    assert_eq!(
        resolved, [CUT_STRIKE_DEADLINE; 2],
        "the cut resolves it as the movement command does"
    );
}

/// T-ENT-07 (ENT-060; Q-2319): a cut swing's pending strike resolves, and shows, at the `hit0` of the own entity's
/// next swing: a stop command's standing swing two frames after auto-attack's cut, or the moving swing that the
/// command which starts the run, and so cuts the standing swing, starts on that frame.
#[test]
fn q2319_a_cut_swings_strike_resolves_at_the_next_swings_hit0() {
    use super::strike::{OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    let hit0 = uncut_hit0(&fixture);
    for (cause, started) in [("cut", CUT_FRAME + 2), ("movement", CUT_FRAME)] {
        let mut store = swinging_store(&fixture, 10.0);
        let mut serials = Vec::new();
        let (impacts, sounds, _) = cut_strike_frames(&fixture, &mut store, 43, |n, store| {
            serials.push(own_swing(store).map(|swing| swing.2));
            match cause {
                "cut" if n == started => (
                    Mode::Stopped,
                    OwnSwingFrame {
                        command: Some(SwingCommand { changed: false }),
                        ..ARMED
                    },
                ),
                "cut" => (
                    Mode::Stopped,
                    OwnSwingFrame {
                        cut: n == CUT_FRAME,
                        ..ARMED
                    },
                ),
                _ if n >= CUT_FRAME => (
                    Mode::Run,
                    OwnSwingFrame {
                        command: Some(SwingCommand {
                            changed: n == CUT_FRAME,
                        }),
                        ..ARMED
                    },
                ),
                _ => (Mode::Stopped, ARMED),
            }
        });
        let first = serials[1];
        let next = serials[started as usize + 1];
        assert!(
            next.is_some() && next != first,
            "{cause}: a new swing plays: {serials:?}"
        );
        assert_eq!(
            only_impact(&impacts),
            hit0 + started as usize,
            "{cause}: at the new swing's hit0"
        );
        assert_eq!(sounds.iter().sum::<usize>(), 1, "{cause}: it shows");
    }
}

/// T-ENT-07 (ENT-060; Q-2319): a cut swing's pending strike resolves, and shows, at the `hit0` of the own entity's
/// next skill action, started two frames after auto-attack's cut.
#[test]
fn q2319_a_cut_swings_strike_resolves_at_the_next_skill_actions_hit0() {
    let fixture = Fixture::new();
    let hit0 = uncut_hit0(&fixture);
    let mut store = swinging_store(&fixture, 10.0);
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Player, "attack", "none", &[2]),
        binding(AnimationKind::Player, "skill_strike", "none", &[2]),
    ]);
    let started = CUT_FRAME + 2;
    let (mut action, mut hit_ahead) = (None, Vec::new());
    let (impacts, sounds, _) = cut_strike_frames(&fixture, &mut store, 43, |n, store| {
        if n == started {
            action = store.play_skill_action(1, Some("skill_strike"), None, None, sixteenths(n));
        }
        hit_ahead.push(action.is_some_and(|serial| store.skill_hit_pending(1, serial)));
        auto_attack_cut(n)
    });
    // The frame whose animation fired the action's hit0: its hit is ahead before it and not after it.
    let fired = hit_ahead
        .iter()
        .skip(started as usize)
        .position(|&ahead| !ahead)
        .unwrap()
        + started as usize
        - 1;
    assert!(
        fired < CUT_STRIKE_DEADLINE && fired >= hit0 + started as usize,
        "{hit_ahead:?}"
    );
    assert_eq!(only_impact(&impacts), fired, "at the skill action's hit0");
    assert_eq!(sounds.iter().sum::<usize>(), 1, "it shows");
}

/// T-ENT-07 (ENT-060, ENT-062; Q-2319): with no own swing or skill action after auto-attack's cut, the cut swing's
/// strike waits until `strike_wait` has passed since its arrival and then resolves without presentation, as a `miss`:
/// no impact, no strike sound; a later swing's `hit0` takes up nothing.
#[test]
fn q2319_a_cut_swings_strike_with_no_later_hit0_resolves_unseen_at_strike_wait() {
    use super::strike::{OwnSwingFrame, SwingCommand};

    let fixture = Fixture::new();
    let mut store = swinging_store(&fixture, 10.0);
    let (impacts, sounds, pending) = cut_strike_frames(&fixture, &mut store, 43, |n, _| {
        if n == CUT_STRIKE_DEADLINE as u32 + 1 {
            // A swing after the deadline finds no strike to take up.
            (
                Mode::Stopped,
                OwnSwingFrame {
                    command: Some(SwingCommand { changed: false }),
                    ..ARMED
                },
            )
        } else {
            auto_attack_cut(n)
        }
    });
    assert!(
        pending[1..CUT_STRIKE_DEADLINE].iter().all(|&waits| waits),
        "{pending:?}"
    );
    assert!(!pending[CUT_STRIKE_DEADLINE], "resolved at strike_wait");
    assert_eq!(impacts.iter().sum::<usize>(), 0, "{impacts:?}");
    assert_eq!(sounds.iter().sum::<usize>(), 0, "{sounds:?}");
    assert_eq!(
        store.get(3).unwrap().anim.last_strike,
        Some(sixteenths(CUT_STRIKE_DEADLINE as u32)),
        "it resolved, unseen"
    );
}

/// T-ENT-07 (ENT-060, ENT-070; Q-2319): a cut swing's killing strike (0 % left) holds the reported death until it
/// resolves unseen at `strike_wait`; then the target dies, with no blow shown.
#[test]
fn q2319_a_cut_killing_strike_still_lets_its_target_die() {
    let fixture = Fixture::new();
    let mut store = swinging_store(&fixture, 10.0);
    let mut lives = Vec::new();
    let (impacts, sounds, _) = cut_strike_frames(&fixture, &mut store, 0, |n, store| {
        if n == CUT_FRAME + 1 {
            store.death(3, sixteenths(n));
        }
        lives.push(store.get(3).map(|target| target.life));
        auto_attack_cut(n)
    });
    assert!(
        lives[CUT_FRAME as usize + 2..CUT_STRIKE_DEADLINE]
            .iter()
            .all(|&life| life == Some(Life::Doomed)),
        "the death waits on the strike: {lives:?}"
    );
    assert!(
        matches!(lives[CUT_STRIKE_DEADLINE], Some(Life::Dying)),
        "the target dies once it resolved: {lives:?}"
    );
    assert_eq!(impacts.iter().sum::<usize>(), 0, "{impacts:?}");
    assert_eq!(sounds.iter().sum::<usize>(), 0, "{sounds:?}");
}

#[test]
fn t_ent_062_upper_always_flinches_over_attacks_while_standing_and_moving() {
    use cs_profile::engine::entities::MovingReaction;

    let fixture = Fixture::new();
    let player = AnimationKind::Player;
    let mut store = store(EntitySettings {
        struck_while_moving: MovingReaction::UpperAlways,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![
        AnimationBinding {
            upper: true,
            ..binding(player, "attack_moving", "none", &[2])
        },
        AnimationBinding {
            upper: true,
            ..binding(player, "hit", "none", &[3])
        },
        binding(player, "cast_start", "none", &[4]),
    ]);
    let mut runtime = fixture.runtime();
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    for (i, mode) in [Mode::Stopped, Mode::Walk].into_iter().enumerate() {
        let now = i as f64;
        store.set_own_status_stunned(mode == Mode::Stopped);
        store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
        store.attack(attack(1, 2, Outcome::Hit), now).unwrap();
        store.animate(1, &mut runtime, now, 0.01).unwrap();
        let swing = runtime.upper().unwrap_or(runtime.main());
        assert_eq!(swing.clip, 2);
        store.attack(attack(2, 1, Outcome::Hit), now + 0.1).unwrap();
        store.animate(1, &mut runtime, now + 0.1, 0.01).unwrap();
        assert_eq!(runtime.upper().unwrap().clip, 3);
        // Q-2292: the own standing swing plays on under the reaction.
        assert_eq!(runtime.main().clip, [2, 1][i]);
    }

    store.place_own(Vec3::ZERO, 0.0, Mode::Stopped, 1.0);
    store.animate(1, &mut runtime, 2.0, 1.0).unwrap();
    store.animate(1, &mut runtime, 2.5, 0.5).unwrap();
    store.update_state(1, state::SITTING, 100, 2.6).unwrap();
    store.attack(attack(2, 1, Outcome::Hit), 2.6).unwrap();
    store.animate(1, &mut runtime, 2.6, 0.0).unwrap();
    assert!(runtime.upper().is_none());
    store.leave_skill_sit(1);
    store
        .play_skill_action(1, Some("cast_start"), None, None, 3.0)
        .unwrap();
    store.attack(attack(2, 1, Outcome::Hit), 3.0).unwrap();
    store.animate(1, &mut runtime, 3.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 4);
    assert!(runtime.upper().is_none());
}

/// Q-2352 (ENT-062, SKC-050): a skill action started while the standing own figure flinches, early or late in the
/// flinch, cuts it: its own clip takes the main controller from its start, as it does from the stance, and the
/// flinch and the skill are one overlay after another with no stance between them.
#[test]
fn q2352_a_skill_in_the_flinch_cuts_it_and_plays_from_its_start() {
    const STEP: f32 = 1.0 / 30.0;
    let fixture = Fixture::new();
    let standing = |struck: bool| {
        let mut store = store(EntitySettings::default());
        store.bindings = Bindings::for_test(vec![
            binding(AnimationKind::Player, "hit", "none", &[3]),
            binding(AnimationKind::Player, "skill_strike", "none", &[4]),
        ]);
        store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
        if struck {
            store.attack(attack(2, 1, Outcome::Hit), 0.0).unwrap();
        }
        store
    };
    let overlay = |store: &EntityStore| {
        store
            .get(1)
            .unwrap()
            .animation_layers()
            .1
            .map(|(name, _)| name.to_owned())
    };
    // The frames the flinch plays for.
    let mut probe = standing(true);
    let mut runtime = fixture.runtime();
    let mut frames = 0u32;
    while overlay(&probe).is_some() {
        probe
            .animate(1, &mut runtime, f64::from(frames) * f64::from(STEP), STEP)
            .unwrap();
        frames += 1;
        assert!(frames < 600, "the flinch never ends");
    }
    assert!(frames > 3, "the flinch plays for {frames} frames");
    // From the stance and early and late in the flinch, the skill pressed on frame `at`, then two more frames.
    let skill = |struck: bool, at: u32| {
        let mut store = standing(struck);
        let mut runtime = fixture.runtime();
        let mut seen = Vec::new();
        for n in 0..at + 3 {
            let now = f64::from(n) * f64::from(STEP);
            if n == at {
                assert_eq!(overlay(&store).as_deref(), struck.then_some("hit"), "frame {n}");
                store
                    .play_skill_action(1, Some("skill_strike"), None, None, now)
                    .unwrap();
            }
            store.animate(1, &mut runtime, now, STEP).unwrap();
            if n >= at {
                assert_eq!(overlay(&store).as_deref(), Some("skill_strike"), "frame {n}");
                seen.push((runtime.main().clip, runtime.main().frame));
            }
        }
        seen
    };
    for at in [1, frames - 2] {
        let flinched = skill(true, at);
        assert_eq!(flinched[0].0, 4, "{flinched:?}");
        assert_eq!(flinched, skill(false, at), "pressed on frame {at} of {frames}");
    }
}

#[test]
fn t_ent_070_killing_weapon_selects_the_death_pose_and_pushes_on_ground() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        death_push_speed: 4.0,
        death_push_hold: 0.25,
        death_push_end: 0.5,
        death_push_base: 0.5,
        death_push_radius_factor: 0.75,
        ..Default::default()
    });
    store.death_styles = vec![cs_profile::engine::entities::DeathStyle {
        weapons: vec!["hammer".into()],
        variant: 1,
        push: true,
        victims: vec![cs_profile::engine::entities::EntityKind::Monster],
    }];
    store.bindings = Bindings::for_test(vec![binding(AnimationKind::Monster, "die", "none", &[0, 4])]);
    store.attach_model(2, fixture.model(1, "hammer"), None, false, 0.0);
    store.attach_model(3, fixture.model(1, "none"), None, false, 0.0);
    let mut victim = fixture.runtime();
    store
        .attack_with_swing(attack(2, 3, Outcome::Hit), 0.0, false, false)
        .unwrap();
    store.death(3, 0.0);
    store.animate(3, &mut victim, 0.0, 0.0).unwrap();
    assert_eq!(victim.main().clip, 4);
    for (now, x) in [(0.125, 4.0), (0.25, 5.0), (0.5, 5.25), (0.75, 5.25)] {
        store.advance_with_corpse_ground(now, 0.125, |_| None, |_| Some(2.0));
        assert_eq!(
            store.get(3).unwrap().motion.displayed.position,
            Vec3::new(x, 2.0, 0.0)
        );
    }

    store.update_state(3, 0, 100, 0.8).unwrap();
    store
        .attack_with_swing(attack(2, 3, Outcome::Miss), 0.9, false, false)
        .unwrap();
    store.death(3, 0.9);
    store.animate(3, &mut victim, 0.9, 0.0).unwrap();
    assert_eq!(victim.main().clip, 0);
    store.advance(1.5, 0.5, |_| None);
    assert_eq!(
        store.get(3).unwrap().motion.displayed.position,
        Vec3::new(5.25, 2.0, 0.0)
    );
}

#[test]
fn t_ent_053_form_sitting_uses_the_form_idle_and_attaches_the_effect() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    store.form_sit_effect = Some(27);
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Form, "idle", "none", &[1]),
        binding(AnimationKind::Player, "sit_down", "none", &[2]),
        binding(AnimationKind::Form, "sit_down", "none", &[3]),
    ]);
    store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
    let mut runtime = fixture.runtime();
    store.animate(1, &mut runtime, 0.0, 0.0).unwrap();
    store.set_form_animations(1, true);
    store.update_state(1, state::SITTING, 100, 0.1).unwrap();
    store.animate(1, &mut runtime, 0.1, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 1);
    assert_eq!(store.form_sit_effect(1), Some(27));
    store.update_state(1, 0, 100, 0.2).unwrap();
    store.animate(1, &mut runtime, 0.2, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 1);
    assert_eq!(store.form_sit_effect(1), None);
    store.set_form_animations(1, false);
    store.update_state(1, state::SITTING, 100, 0.3).unwrap();
    store.animate(1, &mut runtime, 0.3, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 2);
    assert_eq!(store.form_sit_effect(1), None);
    store.set_form_animations(1, true);
    store.attach_model(1, fixture.model(1, "none"), None, true, 0.4);
    store.animate(1, &mut runtime, 0.4, 0.0).unwrap();
    assert_eq!(
        runtime.main().clip,
        1,
        "entering a form ends the sit-down overlay"
    );
    assert_eq!(store.form_sit_effect(1), Some(27));
}

#[test]
fn t_ent_054_binding_context_follows_the_form_looks_and_restores_the_player() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Player, "attack", "none", &[2]),
        binding(AnimationKind::Form, "attack", "none", &[3]),
        AnimationBinding {
            looks: Some(vec![7]),
            ..binding(AnimationKind::Form, "attack", "heavy", &[4])
        },
    ]);
    for (form, look, weapon, clip) in [
        (false, 1, "none", 2),
        (true, 7, "heavy", 4),
        (true, 8, "heavy", 3),
        (false, 1, "none", 2),
    ] {
        store.set_form_animations(1, form);
        store.attach_model(1, fixture.model(look, weapon), None, false, 0.0);
        let mut runtime = fixture.runtime();
        store.attack(attack(1, 3, Outcome::Miss), 0.0).unwrap();
        store.animate(1, &mut runtime, 0.0, 0.0).unwrap();
        assert_eq!(runtime.main().clip, clip);
    }
}

#[test]
fn t_ent_052_hostile_stance_uses_the_own_selection_and_the_remote_attack_target() {
    use cs_profile::engine::entities::StanceWhen;

    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        stance_when: StanceWhen::HostileTarget,
        ..Default::default()
    });
    store
        .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
        .unwrap();
    store.bindings = Bindings::for_test(vec![AnimationBinding {
        kind: vec![AnimationKind::Player, AnimationKind::Npc],
        ..binding(AnimationKind::Player, "stance_idle", "none", &[1])
    }]);
    for id in [1, 2, 4] {
        store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
    }
    for id in [2, 4] {
        store
            .attack_with_swing(attack(id, 3, Outcome::Miss), 0.0, false, false)
            .unwrap();
    }
    store.death(3, 0.1);
    store.judge_stance_targets(Some(3), |_, target, _| target.traits.hostile);
    for (id, expected) in [(1, 1), (2, 0), (4, 1)] {
        let mut runtime = fixture.runtime();
        store.animate(id, &mut runtime, 0.1, 0.0).unwrap();
        assert_eq!(runtime.main().clip, expected, "entity {id}");
    }

    store.track_stance_target(4, 1);
    store.judge_stance_targets(None, |_, target, _| target.traits.hostile);
    for id in [1, 4] {
        let mut runtime = fixture.runtime();
        store.animate(id, &mut runtime, 0.2, 0.0).unwrap();
        assert_eq!(runtime.main().clip, 0, "entity {id}");
    }
}

#[test]
fn t_ent_033_move_action_by_speed_uses_npc_radius_and_preserves_backpedaling() {
    use cs_profile::engine::entities::MoveAction;

    let fixture = Fixture::new();
    for (policy, npc_clip, player_clip) in [(MoveAction::Speed, 2, 1), (MoveAction::Mode, 1, 1)] {
        let mut store = store(EntitySettings {
            move_action: policy,
            ..Default::default()
        });
        store
            .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
            .unwrap();
        store.bindings = Bindings::for_test(
            [AnimationKind::Npc, AnimationKind::Player]
                .into_iter()
                .flat_map(|kind| {
                    [
                        binding(kind, "run", "none", &[2]),
                        binding(kind, "walk_back", "none", &[3]),
                    ]
                })
                .collect(),
        );
        for (id, expected) in [(2, npc_clip), (4, player_clip)] {
            store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
            let mut runtime = fixture.runtime();
            for (tick, mode, clip) in [(1, Mode::Walk, expected), (2, Mode::Back, 3)] {
                store
                    .move_remote(
                        id,
                        MoveSample {
                            tick,
                            position: Vec3::new(id as f32 + 1.0, 1.0, 0.0),
                            heading: 0.0,
                            mode,
                            speed: Some(2.0),
                        },
                    )
                    .unwrap();
                store.advance(f64::from(tick) * 0.1, 0.1, |_| None);
                store
                    .animate(id, &mut runtime, f64::from(tick) * 0.1, 0.0)
                    .unwrap();
                assert_eq!(runtime.main().clip, clip);
            }
        }
    }
}

#[test]
fn t_ent_058_standing_own_attack_uses_stat_without_remote_fit() {
    use cs_profile::engine::entities::AttackSpeed;

    let fixture = Fixture::new();
    for (policy, remote_frame) in [(AttackSpeed::Clip, 66.0), (AttackSpeed::Fit, 75.0)] {
        let mut store = store(EntitySettings {
            attack_speed: policy,
            ..Default::default()
        });
        store.set_own_attack_rate(1.5);
        for (id, expected) in [(1, 69.0), (2, remote_frame)] {
            store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
            let mut runtime = fixture.runtime();
            for time in [0.0, 0.4] {
                store.attack(attack(id, 3, Outcome::Hit), time).unwrap();
            }
            store.animate(id, &mut runtime, 0.4, 0.0).unwrap();
            store.animate(id, &mut runtime, 0.6, 0.2).unwrap();
            assert_eq!(runtime.main().frame, expected);
        }
    }
}

#[test]
fn t_ent_062_miss_hit_presentation_captures_prepare_at_arrival() {
    use cs_profile::engine::entities::MissPresentation;

    let fixture = Fixture::new();
    for (policy, preparing, expected_sound, victim_clip) in [
        (MissPresentation::None, false, None, 0),
        (MissPresentation::Hit, false, Some(StrikeReaction::Struck), 3),
        (MissPresentation::Hit, true, Some(StrikeReaction::Armour), 0),
    ] {
        let mut store = store(EntitySettings {
            miss_presentation: policy,
            ..Default::default()
        });
        store.bindings = Bindings::for_test(vec![binding(AnimationKind::Monster, "hit", "none", &[3])]);
        for id in [2, 3] {
            store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
        }
        let (mut attacker, mut victim) = (fixture.runtime(), fixture.runtime());
        store
            .attack_with_swing(attack(2, 3, Outcome::Miss), 0.0, true, preparing)
            .unwrap();
        assert!(store.drain_impacts().next().is_none());
        store.update_main_casts((!preparing).then_some(3));
        store.animate(2, &mut attacker, 0.5, 0.5).unwrap();
        assert_eq!(
            store.drain_impacts().next().map(|impact| impact.attack.result),
            expected_sound.map(|reaction| match reaction {
                StrikeReaction::Struck => Outcome::Hit,
                StrikeReaction::Armour => Outcome::Block,
            })
        );
        assert_eq!(
            store.drain_sounds().find_map(|event| match event {
                Event::Strike { reaction, .. } => Some(reaction),
                _ => None,
            }),
            expected_sound.map(Some)
        );
        store.animate(3, &mut victim, 0.5, 0.0).unwrap();
        assert_eq!(victim.main().clip, victim_clip);
    }
}

#[test]
fn t_ent_041_contact_dimensions_follow_status_and_form_draw_scale() {
    let mut store = store(EntitySettings::default());
    let npc = store.records.get_mut(&2).unwrap();
    npc.traits.scale = 2.0;
    npc.traits.look_height = Some(1.5);
    npc.traits.look_radius = Some(0.25);
    // An unloaded character uses the look overrides when present.
    store.refresh_dimensions(0.0);
    let npc = store.get(2).unwrap();
    assert_eq!(npc.contact().unwrap().height, 3.0);
    assert_eq!(npc.traits.radius, 0.5);

    let dimensions = LookDimensions {
        scale: [2.0; 3],
        height: 3.0,
        radius: 0.5,
    };
    store.set_loaded_dimensions(2, dimensions, 0.0);
    store.set_status_visuals(
        2,
        StatusVisuals {
            scale: 2.0,
            scale_rate: 1.0,
            ..Default::default()
        },
        0.0,
    );
    for (now, ratio) in [(0.5, 1.5), (1.0, 2.0)] {
        store.advance(now, 0.1, |_| Some(0.0));
        let npc = store.get(2).unwrap();
        assert_eq!(npc.draw_scale(now), 2.0 * ratio);
        assert_eq!(npc.contact().unwrap().height, dimensions.height * ratio);
        assert_eq!(npc.traits.radius, dimensions.radius * ratio);
    }

    let mut outfit = store.own_entity().unwrap().outfit.clone();
    outfit.form = Some(7);
    store.replace_outfit(1, outfit, None, 1.0).unwrap();
    store.set_form_scale(1, 1.0, 2.0, 1.0, 1.0);
    store.set_loaded_dimensions(1, dimensions, 1.0);
    store.set_status_visuals(
        1,
        StatusVisuals {
            scale: 2.0,
            ..Default::default()
        },
        1.0,
    );
    store.advance(1.5, 0.1, |_| Some(0.0));
    let player = store.own_entity().unwrap();
    assert_eq!(player.draw_scale(1.5), 3.0);
    assert_eq!(player.traits.height, 4.5);
    assert_eq!(player.traits.radius, 0.75);
}

#[test]
fn t_ent_03_distance_pace_keeps_npc_steps_continuous_and_selects_the_clip() {
    use cs_profile::engine::entities::{MoveAction, NpcPace};

    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        npc_pace: NpcPace::Distance,
        move_action: MoveAction::Speed,
        run_threshold: 3.53,
        catch_up: 1.0,
        hold_time: 0.0,
        ..Default::default()
    });
    let mut npc_traits = traits(false);
    npc_traits.radius = 0.6;
    let template_speed = npc_traits.speeds.run;
    store.spawn(spawn(2, Kind::Npc, 0), npc_traits, 0.0).unwrap();
    store.bindings = Bindings::for_test(vec![binding(AnimationKind::Npc, "run", "none", &[2])]);
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
    let mut runtime = fixture.runtime();
    for (index, (speed, clip)) in [(1.7_f32, 1), (1.955, 2), (1.99325, 2)].into_iter().enumerate() {
        let step = (index + 1) as u32;
        store
            .move_remote(
                2,
                MoveSample {
                    tick: step,
                    position: Vec3::new(2.0, 1.0, 3.0 * step as f32),
                    heading: 0.0,
                    mode: Mode::Run,
                    speed: Some(7.0),
                },
            )
            .unwrap();
        let start = store.get(2).unwrap().motion.displayed.position.z;
        let now = 1.5 * f64::from(step);
        store.advance(now, 1.5, |_| None);
        store.animate(2, &mut runtime, now, 0.0).unwrap();
        let pose = store.get(2).unwrap().motion.displayed;
        assert!((pose.position.z - start - speed * 1.5).abs() < 1e-5);
        assert!((pose.animation_rate - speed / template_speed).abs() < 1e-5);
        assert_eq!(runtime.main().clip, clip);
        assert_ne!(pose.movement, Mode::Stopped);
    }
    store.advance(5.0, 0.5, |_| None);
    let pose = store.get(2).unwrap().motion.displayed;
    assert_eq!(pose.position.z, 9.0);
    assert_eq!(pose.movement, Mode::Stopped);
}

#[test]
fn t_ent_06_moving_monster_swings_whole_until_clip_end_or_stop() {
    use cs_profile::engine::entities::NpcAttackWhileMoving;

    let fixture = Fixture::new();
    for (policy, distance, swing, after) in [
        (NpcAttackWhileMoving::None, 4.0, 1, 1),
        (NpcAttackWhileMoving::Whole, 4.0, 2, 1),
        (NpcAttackWhileMoving::Whole, 0.25, 2, 0),
    ] {
        let mut store = store(EntitySettings {
            npc_attack_while_moving: policy,
            catch_up: 1.0,
            hold_time: 0.0,
            ..Default::default()
        });
        store.bindings = Bindings::for_test(vec![
            binding(AnimationKind::Monster, "run", "none", &[1]),
            binding(AnimationKind::Monster, "attack", "none", &[2]),
        ]);
        store.attach_model(3, fixture.model(1, "none"), None, false, 0.0);
        let mut runtime = fixture.runtime();
        store
            .move_remote(
                3,
                MoveSample {
                    tick: 1,
                    position: Vec3::new(3.0, 1.0, distance),
                    heading: 0.0,
                    mode: Mode::Run,
                    speed: Some(1.0),
                },
            )
            .unwrap();
        store.advance(0.1, 0.1, |_| None);
        store.attack(attack(3, 2, Outcome::Hit), 0.1).unwrap();
        store.advance(0.2, 0.1, |_| None);
        store.animate(3, &mut runtime, 0.2, 0.1).unwrap();
        assert_eq!(runtime.main().clip, swing);
        assert!(runtime.upper().is_none());
        assert!((store.get(3).unwrap().motion.displayed.position.z - 0.2).abs() < 1e-5);
        if distance > 1.0 {
            store.advance(1.2, 1.0, |_| None);
            store.animate(3, &mut runtime, 1.2, 1.0).unwrap();
        }
        store.advance(1.3, 0.1, |_| None);
        store.animate(3, &mut runtime, 1.3, 0.1).unwrap();
        assert_eq!(runtime.main().clip, after);
    }
}

#[test]
fn t_ent_08_death_stops_a_step_and_bounds_the_wait_independently_of_the_clip() {
    let mut fixture = Fixture::new();
    let mut clips = fixture.clips.clips().to_vec();
    clips[4].start = 0.0;
    clips[4].end = 30.0;
    clips[4].rate = 5.0;
    fixture.clips = Arc::new(ClipTable::new(clips).unwrap());

    let mut store = store(EntitySettings {
        death_wait: 3.0,
        die_max: 60.0,
        ..Default::default()
    });
    store.bindings = Bindings::for_test(vec![binding(AnimationKind::Monster, "die", "none", &[4])]);
    for id in [2, 3] {
        store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
    }
    store
        .move_remote(
            3,
            MoveSample {
                tick: 1,
                position: Vec3::new(3.0, 1.0, 3.0),
                heading: 0.0,
                mode: Mode::Walk,
                speed: Some(2.0),
            },
        )
        .unwrap();
    store.advance(0.25, 0.25, |_| None);
    let killed_at = store.get(3).unwrap().motion.displayed.position;
    assert!(killed_at.z > 0.0 && killed_at.z < 3.0);
    store.attack(attack(2, 3, Outcome::Hit), 0.25).unwrap();
    store.death(3, 0.25);
    store.advance(1.5, 1.25, |_| None);
    let monster = store.get(3).unwrap();
    assert_eq!(monster.life, Life::Doomed);
    assert_eq!(monster.motion.goal, killed_at);
    assert_eq!(monster.motion.displayed.position, killed_at);
    assert!(monster.contact().is_none());

    store.advance(3.25, 1.75, |_| None);
    assert_eq!(store.get(3).unwrap().life, Life::Dying);
    let mut runtime = fixture.runtime();
    store.animate(3, &mut runtime, 3.25, 0.0).unwrap();
    for now in [4.25, 5.25, 6.25, 7.25, 8.25] {
        store.advance(now, 1.0, |_| None);
        store.animate(3, &mut runtime, now, 1.0).unwrap();
        assert_eq!(store.get(3).unwrap().life, Life::Dying);
        assert_eq!(store.get(3).unwrap().motion.displayed.position, killed_at);
    }
    store.animate(3, &mut runtime, 9.3, 1.05).unwrap();
    assert_eq!(store.get(3).unwrap().life, Life::Corpse);
    assert_eq!(runtime.main().frame, 30.0);
}

#[test]
fn t_ent_08_player_death_can_skip_waiting_and_weapon_styles() {
    use cs_profile::engine::entities::{DeathStyle, EntityKind};

    let fixture = Fixture::new();
    for wait_kinds in [vec![EntityKind::Npc], vec![EntityKind::Npc, EntityKind::Player]] {
        let waits = wait_kinds.contains(&EntityKind::Player);
        let mut store = store(EntitySettings {
            death_wait_kinds: wait_kinds,
            death_push_speed: 5.0,
            death_push_hold: 0.2,
            death_push_end: 0.4,
            ..Default::default()
        });
        store.bindings = Bindings::for_test(vec![binding(AnimationKind::Player, "die", "none", &[4, 0])]);
        store.death_styles = vec![DeathStyle {
            weapons: vec!["hammer".into()],
            variant: 1,
            push: true,
            victims: vec![EntityKind::Npc, EntityKind::Monster],
        }];
        store.attach_model(2, fixture.model(1, "hammer"), None, false, 0.0);
        store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
        let position = store.own_entity().unwrap().motion.displayed.position;
        store.attack(attack(2, 1, Outcome::Hit), 0.0).unwrap();
        store.death(1, 0.1);
        assert_eq!(
            store.own_entity().unwrap().life,
            if waits { Life::Doomed } else { Life::Dying }
        );
        assert_eq!(store.pending.len(), usize::from(waits));
        store.animate(2, &mut fixture.runtime(), 0.5, 0.5).unwrap();
        store.finish_presentation(0.5);
        let mut victim = fixture.runtime();
        store.animate(1, &mut victim, 0.5, 0.0).unwrap();
        assert_eq!(victim.main().clip, 4);
        store.advance(0.7, 0.2, |_| None);
        assert_eq!(store.own_entity().unwrap().motion.displayed.position, position);
    }
}

#[test]
fn t_ent_08_player_bodies_fade_and_leave_a_body_beside_a_new_spawn() {
    for from_death in [false, true] {
        let fixture = Fixture::new();
        let mut store = store(EntitySettings {
            corpse_players: true,
            corpse_from_death: from_death,
            corpse_remain: 20.0,
            corpse_fade: 10.0,
            ..Default::default()
        });
        store
            .spawn(spawn(4, Kind::Player, 0), traits(false), 0.0)
            .unwrap();
        store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
        store.attack(attack(2, 1, Outcome::Hit), 0.0).unwrap();
        store.death(1, 0.0);
        store.advance(1.0, 0.0, |_| None);
        store.death(4, 1.0);
        store.advance(15.0, 0.0, |_| None);
        let own = store.own_entity().unwrap();
        let expected = if from_death { 0.4 } else { 0.48 };
        assert!((own.opacity(15.0) - expected).abs() < 1e-6);
        let generation = store.get(4).unwrap().generation;
        store.despawn(4, Despawn::Left, 15.0);
        assert!(store.get(4).is_none());
        let mut replacement = spawn(4, Kind::Player, 0);
        replacement.position.z = 3.0;
        store.spawn(replacement, traits(false), 15.0).unwrap();
        let body = store.body(4, generation).unwrap();
        assert_eq!(body.motion.displayed.position.z, 0.0);
        assert_eq!(store.get(4).unwrap().motion.displayed.position.z, 3.0);
        assert!((body.opacity(20.0) - 0.24).abs() < 1e-6);
        store.advance(22.0, 0.0, |_| None);
        assert_eq!(store.own_entity().unwrap().opacity(22.0), 0.0);
        store.respawn(100);
        assert_eq!(store.own_entity().unwrap().opacity(22.0), 0.8);
        assert!(store.body(4, generation).is_some());
        store.advance(25.0, 0.0, |_| None);
        assert!(store.body(4, generation).is_none());
        assert_eq!(store.get(4).unwrap().life, Life::Alive);
    }
}

#[test]
fn t_ent_08_own_respawn_clears_dying_corpses_and_left_behind_bodies() {
    let mut store = store(EntitySettings {
        corpse_players: true,
        respawn_clears_corpses: true,
        ..Default::default()
    });
    store.death(2, 0.0);
    store
        .spawn(spawn(4, Kind::Player, state::DEAD), traits(false), 0.0)
        .unwrap();
    store
        .spawn(spawn(5, Kind::Monster, state::DEAD), traits(false), 0.0)
        .unwrap();
    let generation = store.get(4).unwrap().generation;
    store.despawn(4, Despawn::OutOfRange, 0.0);
    assert!(store.body(4, generation).is_some());
    store.death(1, 0.0);
    store.respawn(100);
    assert_eq!(store.own_entity().unwrap().life, Life::Alive);
    assert!(store.get(2).is_none());
    assert!(store.get(5).is_none());
    assert!(store.body(4, generation).is_none());
    assert_eq!(store.get(3).unwrap().life, Life::Alive);
}

#[test]
fn t_ent_09_protected_and_status_flicker_restart_and_yield_to_corpse_fade() {
    let mut store = store(EntitySettings {
        protected_flicker: 0.7,
        flicker_on: 0.5,
        flicker_off: 0.5,
        flicker_low: 0.5,
        corpse_players: true,
        corpse_remain: 2.0,
        corpse_fade: 1.0,
        ..Default::default()
    });
    let opacity = |store: &EntityStore, at: f64, expected: f32| {
        let actual = store.own_entity().unwrap().opacity(at);
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected} at {at}");
    };
    opacity(&store, 0.75, 0.8);
    store.update_state(1, state::PROTECTED, 100, 1.0).unwrap();
    opacity(&store, 1.0, 0.56);
    opacity(&store, 1.5, 0.28);
    store.set_status_visuals(
        1,
        StatusVisuals {
            flicker: 0.4,
            ..Default::default()
        },
        1.75,
    );
    opacity(&store, 1.75, 0.32);
    opacity(&store, 2.25, 0.16);
    store.update_state(1, 0, 100, 2.5).unwrap();
    opacity(&store, 2.5, 0.16);
    store.death(1, 3.0);
    opacity(&store, 3.0, 0.32);
    store.advance(4.25, 0.0, |_| None);
    opacity(&store, 4.25, 0.6);
    store.respawn(100);
    store.set_status_visuals(1, StatusVisuals::default(), 4.25);
    opacity(&store, 4.75, 0.8);
}

// ENT-057: `entities.actions` maps an `EntityAction` number to an overlay: the first row whose `id` and `kinds`
// match starts it (`strike` marks the cast), after a heading request toward the target; an unmapped number
// starts nothing and is logged once.
#[test]
fn ent_057_mapped_action_starts_the_first_matching_overlay_and_logs_unmapped_once() {
    use cs_profile::engine::entities::{EntityKind, MappedAction};
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    store.bindings = Bindings::for_test(vec![
        binding(AnimationKind::Npc, "idle", "none", &[0]),
        binding(AnimationKind::Npc, "wave", "none", &[2]),
        binding(AnimationKind::Npc, "dance", "none", &[3]),
    ]);
    let row = |id, kinds, action: &str, strike| MappedAction {
        id,
        kinds,
        action: action.into(),
        variant: None,
        strike,
    };
    store.bindings.actions = vec![
        row(8, None, "wave", false),
        row(
            9,
            Some(vec![EntityKind::Player, EntityKind::Monster]),
            "wave",
            false,
        ),
        row(9, Some(vec![EntityKind::Npc]), "dance", true),
        row(9, None, "wave", false),
    ];
    let mut runtime = fixture.runtime();
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
    store.animate(2, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!(runtime.main().clip, 0);

    // NPC 2 at x = 2 turns toward monster 3 at x = 3 (heading atan2(1, 0)).
    store.mapped_action(2, 9, Some(3));
    let overlay = store.get(2).unwrap().anim.overlay.as_ref().unwrap();
    assert!(overlay.cast(), "the NPC row with `strike = true` matched first");
    let serial = overlay.serial;
    store.animate(2, &mut runtime, 0.05, 0.05).unwrap();
    assert_eq!(runtime.main().clip, 3);
    for step in 1..=10 {
        store.advance(0.05 + f64::from(step) * 0.1, 0.1, |_| Some(1.0));
    }
    let heading = store.get(2).unwrap().motion.displayed.heading;
    assert!((heading - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "{heading}");

    // An unmapped number starts nothing and is recorded (logged) once.
    for _ in 0..2 {
        store.mapped_action(2, 77, None);
        assert_eq!(
            store.get(2).unwrap().anim.overlay.as_ref().unwrap().serial,
            serial
        );
    }
    assert_eq!(store.bindings.unmapped.iter().copied().collect::<Vec<_>>(), [77]);
    // Another number takes its own row: 8 starts `wave`, which is not a cast.
    store.mapped_action(2, 8, None);
    assert!(
        !store.get(2).unwrap().anim.overlay.as_ref().unwrap().cast(),
        "row 8 starts `wave`"
    );
}

/// Runs a frame as the client does: the fade clock first, then the store's advance.
fn frame(store: &mut EntityStore, now: f64, dt: f32, clamped: bool) {
    store.begin_frame(now, dt, clamped);
    store.advance(now, dt, |_| None);
}

/// ENG-022 (Q-1678): a fade-in integrates the clamped dt. Without a stall it completes `entities.fade_in` after
/// the spawn; across a 2 s stall, clamped to 0.1 s, it advances by 0.1 s only.
#[test]
fn eng_022_a_fade_in_across_a_2_s_stall_advances_by_the_clamp_only() {
    let settings = || EntitySettings {
        fade_in: 0.25,
        ..Default::default()
    };
    let fade = |store: &EntityStore, now| store.get(4).unwrap().plug_opacity(now, false);

    let mut steady = store(settings());
    frame(&mut steady, 0.0, 0.0, false);
    steady.spawn(spawn(4, Kind::Npc, 0), traits(false), 0.0).unwrap();
    for (now, expected) in [(0.05, 0.2), (0.1, 0.4), (0.15, 0.6), (0.2, 0.8), (0.25, 1.0)] {
        frame(&mut steady, now, 0.05, false);
        assert!(
            (fade(&steady, now) - expected).abs() < 1e-5,
            "{now}: {}",
            fade(&steady, now)
        );
    }

    let mut stalled = store(settings());
    frame(&mut stalled, 0.0, 0.0, false);
    stalled.spawn(spawn(4, Kind::Npc, 0), traits(false), 0.0).unwrap();
    frame(&mut stalled, 0.05, 0.05, false);
    assert!((fade(&stalled, 0.05) - 0.2).abs() < 1e-5);
    // The 2 s stall: the frame's dt is clamped to 0.1 s.
    frame(&mut stalled, 2.05, 0.1, true);
    assert!(
        (fade(&stalled, 2.05) - 0.6).abs() < 1e-5,
        "{}",
        fade(&stalled, 2.05)
    );
    frame(&mut stalled, 2.1, 0.05, false);
    assert!((fade(&stalled, 2.1) - 0.8).abs() < 1e-5);
    frame(&mut stalled, 2.15, 0.05, false);
    assert_eq!(fade(&stalled, 2.15), 1.0);
}

/// ENG-022 (Q-1678): the fade-out, load, hidden and corpse fades also integrate the clamped dt; across a 2 s stall
/// each advances by 0.1 s, and a removal that follows its fade waits for it.
#[test]
fn eng_022_fade_out_load_hidden_and_corpse_fades_advance_by_the_clamp_only() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings {
        fade_out: 0.5,
        load_fade: 0.5,
        hidden_fade: 0.5,
        corpse_remain: 1.0,
        corpse_fade: 0.5,
        ..Default::default()
    });
    frame(&mut store, 0.0, 0.0, false);
    // Monster 4 is spawned dead: a corpse whose timed removal fades from 0.5 s to 1 s.
    store
        .spawn(spawn(4, Kind::Monster, state::DEAD), traits(true), 0.0)
        .unwrap();
    store.spawn(spawn(5, Kind::Npc, 0), traits(false), 0.0).unwrap();
    frame(&mut store, 0.45, 0.45, false);
    store.despawn(3, Despawn::OutOfRange, 0.45);
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.45);
    store.update_state(5, state::HIDDEN, 100, 0.45).unwrap();
    let term = |store: &EntityStore, id, now| store.get(id).map(|entity| entity.plug_opacity(now, false));
    assert_eq!(term(&store, 3, 0.45), Some(1.0));
    assert_eq!(term(&store, 2, 0.45), Some(0.0));
    assert_eq!(term(&store, 5, 0.45), Some(1.0));
    assert_eq!(term(&store, 4, 0.45), Some(1.0));

    // The 2 s stall, clamped to 0.1 s. The corpse fade starts at 0.5 s, inside the stalled frame, so it has run
    // 0.05 s of it.
    frame(&mut store, 2.45, 0.1, true);
    let near = |value: Option<f32>, expected: f32| value.is_some_and(|value| (value - expected).abs() < 1e-5);
    assert!(
        near(term(&store, 3, 2.45), 0.8),
        "fade-out {:?}",
        term(&store, 3, 2.45)
    );
    assert!(
        near(term(&store, 2, 2.45), 0.2),
        "load {:?}",
        term(&store, 2, 2.45)
    );
    assert!(
        near(term(&store, 5, 2.45), 0.9),
        "hidden {:?}",
        term(&store, 5, 2.45)
    );
    assert!(
        near(term(&store, 4, 2.45), 0.9),
        "corpse {:?}",
        term(&store, 4, 2.45)
    );

    // Steady frames finish each fade on the clamped timeline.
    frame(&mut store, 2.75, 0.3, false);
    assert!(near(term(&store, 3, 2.75), 0.2));
    assert!(near(term(&store, 2, 2.75), 0.8));
    assert!(near(term(&store, 5, 2.75), 0.6));
    assert!(near(term(&store, 4, 2.75), 0.3));
    frame(&mut store, 2.88, 0.13, false);
    assert!(store.get(3).is_none(), "removed once its fade-out ends");
    assert_eq!(term(&store, 2, 2.88), Some(1.0));
    assert_eq!(term(&store, 5, 2.88), Some(0.5));
    assert!(
        near(term(&store, 4, 2.88), 0.04),
        "corpse {:?}",
        term(&store, 4, 2.88)
    );
    frame(&mut store, 2.95, 0.07, false);
    assert!(store.get(4).is_none(), "removed once its corpse fade ends");
}

/// Q-2029 (REF-033): the store a pin test runs: NPCs 2 and 4 in look 1, whose `idle` binding row draws at random
/// among the table's clips 0, 1 and 3 (`idle`, `walk` and `upper_wave`); `pin` is NPC 2's pin, if any.
fn pinned_store(fixture: &Fixture, pin: Option<anim::IdlePin>) -> EntityStore {
    let mut store = store(EntitySettings::default());
    store.spawn(spawn(4, Kind::Npc, 0), traits(false), 0.0).unwrap();
    store.bindings = Bindings::for_test_seed(
        vec![AnimationBinding {
            choice: ClipChoice::Random,
            ..binding(AnimationKind::Npc, "idle", "none", &[0, 1, 3])
        }],
        2_029,
    );
    for id in [2, 4] {
        store.attach_model(id, fixture.model(1, "none"), None, false, 0.0);
    }
    assert!(store.pin_idle(2, pin));
    store
}

/// Q-2029 (REF-033): a pinned NPC plays its `idle` binding row's clip at the pin's index alone, through its loops,
/// with no draw from the presentation stream (ENG-100): the other NPC's draws are those it makes when it animates
/// alone. From the pin's time on its frame follows the time, so it shows exactly the pin's frame at that time and the
/// same frame a whole loop later. The other NPC still draws among the row's clips; lifting the pin lets NPC 2 draw
/// again.
#[test]
fn q2029_a_pinned_idle_plays_its_clip_alone_and_shows_its_frame_at_the_pinned_time() {
    let fixture = Fixture::new();
    let pin = anim::IdlePin {
        variant: 1,
        frame: 12.0,
        at: Some(5.0),
    };
    // Clip 1 (`walk`) runs from frame 30 to 60 at 30 frames a second: one loop a second.
    let mut store = pinned_store(&fixture, Some(pin));
    let (mut pinned, mut other) = (fixture.runtime(), fixture.runtime());
    let mut other_clips = Vec::new();
    for step in 0..=240_u32 {
        let now = f64::from(step) / 20.0;
        store.animate(2, &mut pinned, now, 0.05).unwrap();
        store.animate(4, &mut other, now, 0.05).unwrap();
        assert_eq!(pinned.main().clip, 1, "at {now} s");
        other_clips.push(other.main().clip);
        let frame = pinned.main().frame;
        match step {
            100 | 120 => assert_eq!(frame, 42.0, "at {now} s"),
            // Half a loop on: 12 + 15 frames.
            110 => assert_eq!(frame, 57.0, "at {now} s"),
            // Before the pin's time, the frame runs back the same way: 12 − 7.5 frames at 4.75 s.
            95 => assert!((frame - 34.5).abs() < 1e-4, "at {now} s: {frame}"),
            _ => assert!((30.0..=60.0).contains(&frame), "at {now} s: {frame}"),
        }
    }
    let drawn: std::collections::BTreeSet<_> = other_clips.iter().copied().collect();
    assert!(
        drawn.len() > 1,
        "the unpinned NPC draws among the row's clips: {drawn:?}"
    );

    // The pinned NPC drew nothing: NPC 4 alone draws the same clips.
    let mut alone = pinned_store(&fixture, Some(pin));
    let mut runtime = fixture.runtime();
    let alone_clips: Vec<_> = (0..=240_u32)
        .map(|step| {
            alone
                .animate(4, &mut runtime, f64::from(step) / 20.0, 0.05)
                .unwrap();
            runtime.main().clip
        })
        .collect();
    assert_eq!(alone_clips, other_clips);

    // Lifted, the pin no longer holds NPC 2's idle: it draws again.
    assert!(store.pin_idle(2, None));
    let mut clips = std::collections::BTreeSet::new();
    for step in 241..=600_u32 {
        store
            .animate(2, &mut pinned, f64::from(step) / 20.0, 0.05)
            .unwrap();
        clips.insert(pinned.main().clip);
    }
    assert!(clips.len() > 1, "{clips:?}");
    assert!(!store.pin_idle(99, Some(pin)), "no entity 99");
}

/// Q-2029 (REF-033): an unphased pin plays its clip from the start with no draw; the store gives the look's clip table
/// and the idle row's clips, each its table index (`None` for one the table lacks), once a look is loaded.
#[test]
fn q2029_idle_clips_name_the_rows_clips_once_the_look_is_loaded() {
    let fixture = Fixture::new();
    let mut store = store(EntitySettings::default());
    store.bindings = Bindings::for_test(vec![AnimationBinding {
        choice: ClipChoice::Random,
        ..binding(AnimationKind::Npc, "idle", "none", &[0, 1, 99, 3])
    }]);
    assert!(store.idle_clips(2).is_none(), "no look loaded");
    store.attach_model(2, fixture.model(1, "none"), None, false, 0.0);
    let (table, clips) = store.idle_clips(2).unwrap();
    assert_eq!(clips, [Some(0), Some(1), None, Some(3)]);
    assert_eq!(table.get(3).unwrap().name, "upper_wave");
    assert!(store.idle_clips(99).is_none());
    store.pin_idle(
        2,
        Some(anim::IdlePin {
            variant: 3,
            frame: 0.0,
            at: None,
        }),
    );
    let mut runtime = fixture.runtime();
    store.animate(2, &mut runtime, 0.0, 0.0).unwrap();
    assert_eq!((runtime.main().clip, runtime.main().frame), (3, 90.0));
    store.animate(2, &mut runtime, 0.1, 0.1).unwrap();
    assert_eq!(runtime.main().clip, 3);
    assert!(
        (runtime.main().frame - 93.0).abs() < 1e-4,
        "{}",
        runtime.main().frame
    );
}

/// TST-051 (Q-2552): a replay's clips for the own entity's swings: its next swings play the clips at the given
/// indexes of their binding row, one each in order, and draw nothing; past them the swings draw again, as the store's
/// draws would have gone without the fixed swings. Over the seeds the draws give both clips. A store that holds no own
/// entity takes none.
#[test]
fn tst_051_q_2552_fixed_swing_clips_play_in_order_then_the_swings_draw_again() {
    let fixture = Fixture::new();
    let player = AnimationKind::Player;
    // The clips of `count` own swings, a second apart, with the entity stream seeded with `seed` and `fixed` given.
    let swings = |seed: u64, fixed: &[u16], count: u32| -> Vec<usize> {
        let mut store = store(EntitySettings::default());
        store.bindings = Bindings::for_test_seed(
            vec![AnimationBinding {
                choice: ClipChoice::Random,
                ..binding(player, "attack", "none", &[2, 3])
            }],
            seed,
        );
        store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
        assert!(store.fix_own_swing_clips(fixed.iter().copied()));
        let mut runtime = fixture.runtime();
        (0..count)
            .map(|n| {
                let now = 1.0 + f64::from(n);
                store.attack(attack(1, 3, Outcome::Hit), now).unwrap();
                store.animate(1, &mut runtime, now, 0.0).unwrap();
                runtime.main().clip
            })
            .collect()
    };
    for seed in 0..8 {
        let drawn = swings(seed, &[], 4);
        let replayed = swings(seed, &[1, 0, 1], 7);
        assert_eq!(replayed[..3], [3, 2, 3], "seed {seed}");
        assert_eq!(
            replayed[3..],
            drawn[..],
            "seed {seed}: the draws go on as without the fixed swings"
        );
    }
    let firsts: std::collections::BTreeSet<usize> = (0..8).map(|seed| swings(seed, &[], 1)[0]).collect();
    assert_eq!(firsts.len(), 2, "both clips are drawn over the seeds");
    let mut empty = EntityStore::new(EntitySettings::default(), SpeedLimits::default());
    assert!(!empty.fix_own_swing_clips([0]));
}

/// TST-051 (Q-2562): "a swing while moving has a single clip, the same for all weapons", so a replay's fixed clips
/// pass it by. Given `b, a` over a standing swing, one while moving and another standing, the first plays `b`, the
/// moving one its own clip on the upper body, and the second standing one `a`, the clip it is given, on every seed
/// (were the moving swing to take `a`, the last would draw, and over the seeds the draws give both clips).
#[test]
fn tst_051_q_2562_a_swing_while_moving_takes_no_fixed_clip() {
    let fixture = Fixture::new();
    let player = AnimationKind::Player;
    for seed in 0..8 {
        let mut store = store(EntitySettings::default());
        store.bindings = Bindings::for_test_seed(
            vec![
                AnimationBinding {
                    choice: ClipChoice::Random,
                    ..binding(player, "attack", "none", &[2, 3])
                },
                AnimationBinding {
                    upper: true,
                    ..binding(player, "attack_moving", "none", &[2])
                },
            ],
            seed,
        );
        store.attach_model(1, fixture.model(1, "none"), None, false, 0.0);
        assert!(store.fix_own_swing_clips([1, 0]));
        let mut runtime = fixture.runtime();
        let mut clips = Vec::new();
        for (n, mode) in [Mode::Stopped, Mode::Run, Mode::Stopped].into_iter().enumerate() {
            let now = 1.0 + f64::from(u32::try_from(n).unwrap());
            store.place_own(Vec3::ZERO, 0.0, mode, 1.0);
            store.attack(attack(1, 3, Outcome::Hit), now).unwrap();
            store.animate(1, &mut runtime, now, 0.0).unwrap();
            let (name, upper) = store.own_entity().unwrap().animation_layers().1.unwrap();
            let clip = if upper {
                runtime.upper().map(|upper| upper.clip)
            } else {
                Some(runtime.main().clip)
            };
            clips.push((name.to_owned(), clip));
        }
        assert_eq!(
            clips,
            [
                ("attack".to_owned(), Some(3)),
                ("attack_moving".to_owned(), Some(2)),
                ("attack".to_owned(), Some(2)),
            ],
            "seed {seed}"
        );
    }
}
