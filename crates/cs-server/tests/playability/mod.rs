mod hud;

use super::{ReleaseOverrides, build_synthetic_release, cmd_with_clean_env, write_server_config};
use cs_formats::{
    character::{Clip, ClipTable},
    zone::{Object, ObjectFlags, Zone},
};
use cs_server::{config::ServerConfig, content};
use std::collections::BTreeMap;
use tempfile::TempDir;

pub(super) const HERO: &str = "characters/hero/hero.cschr";
pub(super) const CLIPS: &str = "characters/hero/hero.csclips";
const ZONE: &str = "zones/synthetic.cszsrv";
const ZONE_START: &str = "format = 1\nstart = { position = [7, 0, 7], heading = 0 }\n";
const STAND_SPAWN: &str = "[[spawn]]\ntemplate = 7\nposition = [8, 0, 7]\n";
const WANDER_SPAWN: &str = "[[spawn]]\ntemplate = 7\nposition = [9, 0, 7]\nmove = 'wander'\n";
const NPC_WALK: &str = "
[[binding]]
kind = ['npc']
looks = [1]
action = 'walk'
clips = [1]
";
const OTHER_BINDINGS: &str = "
[[binding]]
kind = ['player', 'monster']
action = 'walk'
clips = ['stride']
";
const HUD: &str = "
[windows.hp_bar]
search = ['root', 'vitals']
[windows.hp_bar.ids]
text_id = { 1 = 'hErO' }
text_level = 'vitals/level'
text_position = ''
";

/// The `hp_bar` controls of HUD-001, with `text_id` and `text_level` under the names [HUD] maps them to.
fn hud_layout() -> String {
    use hud::N::{C, G};
    hud::layout(&[
        G("Vitals", vec![C("Hero", "text"), C("Level", "text")]),
        C("Progress_HP", "progress"),
        C("Progress_MSP", "progress"),
        C("Progress_HP_slow", "progress"),
        C("Progress_HP_drop", "progress"),
        C("Progress_HP_lasting", "progress"),
        C("Text_HP", "text"),
        C("Text_MSP", "text"),
        C("text_zoneid", "text"),
        C("btn_maximize", "button"),
        C("area_HPBar", "area"),
        G("group_minimap", Vec::new()),
    ])
}

pub(super) fn clips(names: &[&str]) -> Vec<u8> {
    ClipTable::new(names.iter().map(|&name| Clip::new(name, 0.0, 30.0)).collect())
        .unwrap()
        .to_toml()
        .into_bytes()
}

fn fixture(walk: bool, npc_only: bool, hud: &str) -> super::BuiltRelease {
    let bindings = format!("{}{}", if walk { NPC_WALK } else { "" }, OTHER_BINDINGS);
    let mut looks = format!("[[row]]\nid = 1\ncharacter = '{HERO}'\n");
    let mut templates = String::from("[[row]]\nid = 7\nkind = 'npc'\nlook = 1\n");
    let mut combat = String::from("[[row]]\nid = 7\n");
    let names: &[_] = if npc_only {
        &["idle", "stride"]
    } else {
        looks.push_str(&format!("[[row]]\nid = 0\ncharacter = '{HERO}'\n"));
        templates.push_str("[[row]]\nid = 8\nkind = 'monster'\nlook = 1\n");
        combat.push_str("[[row]]\nid = 8\n");
        &[
            "idle", "stride", "run", "attack", "hit", "die", "sit_down", "sitting",
        ]
    };
    // Compile the fixture with the current profile schema, then package the actual HUD-002 shape.
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("hud", "[windows.hp_bar.ids]\ntext_id = 'Hero'")),
        extra_files: BTreeMap::from([
            ("profile/entities/bindings.toml", OTHER_BINDINGS),
            (ZONE, &format!("{ZONE_START}{WANDER_SPAWN}")),
            (
                "profile/ui/windows.toml",
                "[hp_bar]\nlayout = { 1 = 'ui/playability.cslayout' }",
            ),
            ("tables/looks.toml", looks.as_str()),
            ("tables/npc_templates.toml", templates.as_str()),
            ("tables/npc_combat.toml", combat.as_str()),
        ]),
        extra_assets: BTreeMap::from([(
            "ui/playability.cslayout",
            (
                cs_pack_core::AssetKind::Layout,
                cs_pack_core::Role::Client,
                hud_layout().into_bytes(),
            ),
        )]),
        replace_assets: BTreeMap::from([
            ("profile/hud.toml", hud.as_bytes().to_vec()),
            ("profile/entities/bindings.toml", bindings.into_bytes()),
            (CLIPS, clips(names)),
        ]),
        asset_roles: BTreeMap::from([
            (HERO, cs_pack_core::Role::Client),
            (CLIPS, cs_pack_core::Role::Client),
        ]),
        ..Default::default()
    })
}

fn config(release: &super::BuiltRelease, work: &TempDir) -> std::path::PathBuf {
    write_server_config(work.path(), release, &work.path().join("server.sqlite"), "").0
}

fn clip_errors(
    template_fields: &str,
    names: &[&str],
    spawns: &str,
    extra_files: &[(&'static str, &str)],
) -> Vec<String> {
    let looks = format!("[[row]]\nid = 1\ncharacter = '{HERO}'\n");
    let template = format!("[[row]]\nid = 7\nlook = 1\n{template_fields}");
    let zone = format!("{ZONE_START}{spawns}");
    let mut files = BTreeMap::from([
        ("tables/looks.toml", looks.as_str()),
        ("tables/npc_templates.toml", template.as_str()),
        ("tables/npc_combat.toml", "[[row]]\nid = 7\n"),
        (ZONE, zone.as_str()),
    ]);
    files.extend(extra_files.iter().copied());
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        replace_assets: BTreeMap::from([
            (CLIPS, clips(names)),
            (GEOMETRY, zone_with_placed_objects(&[PLACED_EVENT])),
        ]),
        ..Default::default()
    });
    checked_clip_errors(&release)
}

pub(super) const GEOMETRY: &str = "zones/synthetic.cszone";
/// The `event_id` of the one placed object in [clip_errors]'s zone geometry.
const PLACED_EVENT: u32 = 3;

/// The synthetic zone geometry with one placed object per `event_ids` entry (specs/17 §4).
pub(super) fn zone_with_placed_objects(event_ids: &[u32]) -> Vec<u8> {
    let mut zone = Zone::from_slice(&super::minimal_valid_zone_bytes()).unwrap();
    zone.shapes.push("shapes/gate.csshape".to_owned());
    zone.objects.extend(event_ids.iter().map(|&event_id| Object {
        shape: 0,
        position: [8.0, 0.0, 7.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        home_cell: [0, 0],
        flags: ObjectFlags {
            server_owned: true,
            ..Default::default()
        },
        event_id,
        event_kind: 0,
        nation: 0,
        link_id: 0,
        link_state: 0,
    }));
    zone.to_bytes().unwrap()
}

fn checked_clip_errors(release: &super::BuiltRelease) -> Vec<String> {
    let work = TempDir::new().unwrap();
    let cfg = ServerConfig::load(Some(&config(release, &work)), &[]).unwrap();
    let report = content::check_content(&cfg.content).unwrap();
    assert!(report.zones_checked > 0, "{:?}", report.problems);
    report
        .problems
        .into_iter()
        .filter(|problem| {
            problem.message.starts_with("TST-041 clips:") || problem.message.starts_with("TST-041 links:")
        })
        .map(|problem| problem.message)
        .collect()
}

#[test]
fn t_tst_044_unspawned_unsummonable_template_with_no_clips_passes() {
    for names in [&[][..], &["idle"][..]] {
        let errors = clip_errors(
            "kind = 'npc'",
            names,
            "",
            &[(
                "tables/companion_kinds.toml",
                "[[row]]\nid = 1\nkey = 'unused_guard'\nrole = 'guard'\ntemplate = 7",
            )],
        );
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn t_tst_044_spawned_rigid_template_passes() {
    assert_eq!(
        clip_errors("kind = 'monster'", &[], WANDER_SPAWN, &[]),
        Vec::<String>::new()
    );
}

#[test]
fn t_tst_041_player_look_with_no_clips_still_fails() {
    let looks = format!("[[row]]\nid = 0\ncharacter = '{HERO}'\n[[row]]\nid = 1\ncharacter = '{HERO}'\n");
    let errors = clip_errors("kind = 'npc'", &[], "", &[("tables/looks.toml", &looks)]);
    assert!(errors.iter().any(|error| {
        error == "TST-041 clips: player looks IDs 0 (1) missing action(s) idle, walk, run, attack, struck, death, sit"
    }), "{errors:?}");
}

fn player_cast_errors(skills: &str, bindings: &str) -> Vec<String> {
    let looks = format!("[[row]]\nid = 0\ncharacter = '{HERO}'\n[[row]]\nid = 1\ncharacter = '{HERO}'\n");
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("skills", "weapon_kinds = [{ name = 'blade', right = [7] }]")),
        extra_files: BTreeMap::from([
            ("tables/classes.toml", "[[row]]\nid = 1\nname = 'class.fixture'"),
            ("tables/looks.toml", looks.as_str()),
            ("tables/skills.toml", skills),
            (ZONE, ZONE_START),
            ("profile/entities/bindings.toml", ""),
        ]),
        // Look-specific bindings are validated once the compiled looks table is packaged.
        replace_assets: BTreeMap::from([
            ("profile/entities/bindings.toml", bindings.as_bytes().to_vec()),
            (
                CLIPS,
                clips(&[
                    "idle", "walk", "run", "attack", "hit", "die", "sit_down", "sitting", "channel", "lunge",
                ]),
            ),
        ]),
        ..Default::default()
    });
    checked_clip_errors(&release)
}

const CAST_SKILLS: &str = "
[[row]]
id = 21
name = 'skill.focus'
classes = [1]
cast_action = 'channel'
[[row]]
id = 22
name = 'skill.lunge'
cast_action = 'skill_lunge'
";

#[test]
fn t_tst_044_player_cast_resolves_per_skill_without_cast_start() {
    let errors = player_cast_errors(
        CAST_SKILLS,
        "
[[binding]]
kind = ['player']
looks = [0]
weapon = 'blade'
action = 'skill_lunge'
clips = ['lunge']
",
    );
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn t_tst_044_unresolved_player_cast_names_look_skill_and_action() {
    let errors = player_cast_errors(
        CAST_SKILLS,
        "
[[binding]]
kind = ['player']
looks = [1]
action = 'skill_lunge'
clips = ['lunge']
",
    );
    assert_eq!(
        errors,
        [
            "TST-041 clips: player looks IDs 0 (1) unresolved cast action(s) \"skill_lunge\" for skill IDs [22]"
        ]
    );
}

#[test]
fn t_tst_044_player_skill_without_cast_action_passes() {
    let errors = player_cast_errors(
        "[[row]]\nid = 21\nname = 'skill.instant'\nrelease_action = 'separate_release'",
        "",
    );
    assert!(errors.is_empty(), "{errors:?}");
}

/// Q-1237 counts only skills a profile class can learn: page 0 within the level cap (SKS-020).
#[test]
fn t_tst_044_unreachable_player_skill_needs_no_cast_clip() {
    let unreachable =
        "[[row]]\nid = 23\nname = 'skill.npc_only'\nrequired = 65535\ncast_action = 'npc_breath'";
    assert_eq!(player_cast_errors(unreachable, ""), Vec::<String>::new());
    let reachable = "[[row]]\nid = 23\nname = 'skill.npc_only'\nrequired = 1\ncast_action = 'npc_breath'";
    assert_eq!(
        player_cast_errors(reachable, ""),
        ["TST-041 clips: player looks IDs 0 (1) unresolved cast action(s) \"npc_breath\" for skill IDs [23]"]
    );
}

#[test]
fn t_tst_044_zero_walk_speed_exempts_movement_clips() {
    let names = ["idle", "attack", "hit", "die"];
    assert_eq!(
        clip_errors("kind = 'monster'\nwalk_speed = 0", &names, WANDER_SPAWN, &[]),
        Vec::<String>::new()
    );
}

#[test]
fn t_tst_044_all_stationary_spawns_exempt_movement_clips() {
    let spawns = format!("{STAND_SPAWN}{STAND_SPAWN}move = 'stand'\n");
    assert_eq!(
        clip_errors("kind = 'npc'", &["idle"], &spawns, &[]),
        Vec::<String>::new()
    );
}

#[test]
fn t_tst_044_war_gated_moving_spawn_requires_movement_clips() {
    let spawns = format!("{STAND_SPAWN}{WANDER_SPAWN}war = 4\n");
    assert_eq!(
        clip_errors(
            "kind = 'monster'",
            &["idle", "attack", "hit", "die"],
            &spawns,
            &[]
        ),
        ["TST-041 clips: monster template IDs 7 (1) missing action(s) walk, run"]
    );
}

#[test]
fn t_tst_044_unspawned_summonable_guard_requires_clips() {
    assert_eq!(
        clip_errors(
            "kind = 'npc'",
            &["idle"],
            "",
            &[
                (
                    "tables/companion_kinds.toml",
                    "[[row]]\nid = 1\nkey = 'test_guard'\nrole = 'guard'\ntemplate = 7",
                ),
                ("tables/skills.toml", "[[row]]\nid = 1\nname = 'skill.guard'"),
                (
                    "tables/skill_effects.toml",
                    "[[row]]\nskill = 1\norder = 0\nkind = 'summon'\ncompanion = 1",
                ),
            ],
        ),
        ["TST-041 clips: NPC template IDs 7 (1) missing action(s) walk"]
    );
}

#[test]
fn t_tst_044_summonable_familiar_can_move_with_only_stationary_spawns() {
    for spawns in ["", STAND_SPAWN] {
        let errors = clip_errors(
            "kind = 'npc'",
            &["idle"],
            spawns,
            &[
                (
                    "tables/companion_kinds.toml",
                    "[[row]]\nid = 1\nkey = 'test_familiar'\nrole = 'familiar'\ntemplate = 7\nitem = 600",
                ),
                (
                    "tables/items.toml",
                    "[[row]]\nid = 600\nname = 'item.test_familiar'\nfamiliar = 'familiar'\nfamiliar_kind = 1",
                ),
                ("tables/skills.toml", "[[row]]\nid = 1\nname = 'skill.familiar'"),
                (
                    "tables/skill_effects.toml",
                    "[[row]]\nskill = 1\norder = 0\nkind = 'familiar'\nfamiliar_action = 'summon'",
                ),
            ],
        );
        assert_eq!(
            errors,
            ["TST-041 clips: NPC template IDs 7 (1) missing action(s) walk"]
        );
    }
}

/// Spawns of template 7 linked to zone object 3 (ENT-120), one standing and one wandering.
const LINKED_SPAWNS: &str = "[[spawn]]\ntemplate = 7\nposition = [8, 0, 7]\nzone_object = 3\n\
     [[spawn]]\ntemplate = 7\nposition = [9, 0, 7]\nmove = 'wander'\nzone_object = 3\n";

/// Clip and link errors for template 7 with a null look (no `look` field), like an object
/// NPC, or with `look = 99`, which names no looks row.
fn null_look_clip_errors(
    template_fields: &str,
    spawns: &str,
    extra_files: &[(&'static str, &str)],
) -> Vec<String> {
    let template = format!("[[row]]\nid = 7\n{template_fields}");
    let mut files = vec![("tables/npc_templates.toml", template.as_str())];
    files.extend(extra_files.iter().copied());
    clip_errors("", &["idle"], spawns, &files)
}

#[test]
fn t_tst_041_null_look_template_spawned_only_linked_passes() {
    // Q-1631: ENT-020 draws a null or missing look only through its linked object, so it needs no
    // clips.
    for (kind, look) in [
        ("npc", ""),
        ("monster", ""),
        ("npc", "\nlook = 99"),
        ("monster", "\nlook = 99"),
    ] {
        // Every spawn names the object itself.
        let errors = null_look_clip_errors(&format!("kind = '{kind}'{look}"), LINKED_SPAWNS, &[]);
        assert!(errors.is_empty(), "{kind}{look}: {errors:?}");
        // The spawn inherits the template's link (ENT-120).
        let errors = null_look_clip_errors(
            &format!("kind = '{kind}'{look}\nzone_object = 3"),
            &format!("{STAND_SPAWN}{WANDER_SPAWN}"),
            &[],
        );
        assert!(errors.is_empty(), "{kind}{look}, template link: {errors:?}");
    }
}

#[test]
fn t_tst_041_null_look_template_with_an_unlinked_spawn_fails() {
    let expected = ["TST-041 clips: NPC template IDs 7 (1) missing action(s) idle \
         (null or missing look with an unlinked spawn or summon: ENT-020 draws it only through a linked object)"];
    let spawns = format!("{LINKED_SPAWNS}{STAND_SPAWN}");
    assert_eq!(
        null_look_clip_errors("kind = 'npc'\nwalk_speed = 0", &spawns, &[]),
        expected
    );
    assert_eq!(
        null_look_clip_errors("kind = 'npc'\nlook = 99\nwalk_speed = 0", &spawns, &[]),
        expected
    );
    // A summoned companion has no spawn override, so only a template link covers it.
    let summon: &[(&'static str, &str)] = &[
        (
            "tables/companion_kinds.toml",
            "[[row]]\nid = 1\nkey = 'test_guard'\nrole = 'guard'\ntemplate = 7",
        ),
        ("tables/skills.toml", "[[row]]\nid = 1\nname = 'skill.guard'"),
        (
            "tables/skill_effects.toml",
            "[[row]]\nskill = 1\norder = 0\nkind = 'summon'\ncompanion = 1",
        ),
    ];
    assert_eq!(
        null_look_clip_errors("kind = 'npc'\nwalk_speed = 0", LINKED_SPAWNS, summon),
        expected
    );
    assert_eq!(
        null_look_clip_errors("kind = 'npc'\nzone_object = 3", LINKED_SPAWNS, summon),
        Vec::<String>::new()
    );
}

#[test]
fn t_tst_041_looked_template_missing_clips_still_fails_when_linked() {
    // A link exempts only a null look: a template with a model still needs its clips. (`idle`
    // itself cannot be missing from a model with clips: it falls back to clip 0, ENT-056 step 7.)
    assert_eq!(
        clip_errors("kind = 'npc'", &["idle"], LINKED_SPAWNS, &[]),
        ["TST-041 clips: NPC template IDs 7 (1) missing action(s) walk"]
    );
    assert_eq!(
        clip_errors("kind = 'monster'", &["idle", "stride"], LINKED_SPAWNS, &[]),
        ["TST-041 clips: monster template IDs 7 (1) missing action(s) walk, run, attack, struck, death"]
    );
}

#[test]
fn t_tst_041_dangling_zone_object_link_fails() {
    // Q-1631: event 4 names no placed object of the zone (its only one carries event 3).
    let dangling = "[[spawn]]\ntemplate = 7\nposition = [8, 0, 7]\nzone_object = 4\n";
    let expected = ["TST-041 links: template 7 in zone 1 links event id 4, \
         which names no placed object in the zone (spawn rows 0, 2)"];
    let spawns = format!("{dangling}{STAND_SPAWN}{dangling}");
    // A looked template with its clips, so that only the link fails.
    assert_eq!(
        clip_errors("kind = 'npc'\nwalk_speed = 0", &["idle"], &spawns, &[]),
        expected
    );
    // The same through the template's link, inherited by a spawn without its own.
    assert_eq!(
        clip_errors(
            "kind = 'npc'\nwalk_speed = 0\nzone_object = 4",
            &["idle"],
            &format!("{STAND_SPAWN}{STAND_SPAWN}zone_object = 3\n{STAND_SPAWN}"),
            &[],
        ),
        ["TST-041 links: template 7 in zone 1 links event id 4, \
         which names no placed object in the zone (spawn rows 0, 2)"]
    );
    // A dangling link still fails for a linked null look, which is exempt from clips.
    assert_eq!(
        null_look_clip_errors("kind = 'npc'", dangling, &[]),
        ["TST-041 links: template 7 in zone 1 links event id 4, \
         which names no placed object in the zone (spawn rows 0)"]
    );
}

#[test]
fn t_tst_041_zone_object_link_naming_a_placed_object_passes() {
    let spawns = format!("{STAND_SPAWN}zone_object = {PLACED_EVENT}\n");
    assert_eq!(
        clip_errors("kind = 'npc'\nwalk_speed = 0", &["idle"], &spawns, &[]),
        Vec::<String>::new()
    );
    assert_eq!(
        null_look_clip_errors(
            &format!("kind = 'npc'\nzone_object = {PLACED_EVENT}"),
            STAND_SPAWN,
            &[]
        ),
        Vec::<String>::new()
    );
}

#[test]
fn t_tst_041_removed_walk_binding_fails_for_template_and_action() {
    let release = fixture(false, false, HUD);
    let work = TempDir::new().unwrap();
    let cfg = config(&release, &work);
    let output = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(cfg)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(
        stdout.contains("TST-041 clips: NPC template IDs 7 (1) missing action(s) walk"),
        "{stdout}"
    );
    assert_eq!(
        stdout.lines().filter(|line| line.starts_with("ERROR:")).count(),
        1,
        "{stdout}"
    );

    // Boot loads the same profile, per-nation `ids` included, and leaves structural playability to check-content.
    let release = fixture(false, false, HUD);
    let cfg = ServerConfig::load(Some(&config(&release, &work)), &[]).unwrap();
    content::load_content(&cfg.content).unwrap();
}

#[test]
fn t_tst_041_npc_only_requires_idle_and_walk() {
    let release = fixture(true, true, HUD);
    let work = TempDir::new().unwrap();
    let cfg = ServerConfig::load(Some(&config(&release, &work)), &[]).unwrap();
    let report = content::check_content(&cfg.content).unwrap();
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn t_tst_041_hud_missing_control_is_an_error() {
    let hud = HUD.replace("'hErO'", "'missing'");
    let release = fixture(true, false, &hud);
    let work = TempDir::new().unwrap();
    let cfg = config(&release, &work);
    let output = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(cfg)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(
        stdout.contains(
            "TST-041 HUD: window hp_bar: required control text_id (Text) did not resolve, for nation 1"
        ),
        "{stdout}"
    );
    assert_eq!(
        stdout.lines().filter(|line| line.starts_with("ERROR:")).count(),
        1,
        "{stdout}"
    );
}

#[test]
fn t_tst_041_complete_synthetic_release_passes() {
    let release = fixture(true, false, HUD);
    let work = TempDir::new().unwrap();
    let cfg = config(&release, &work);
    let output = cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(cfg)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("0 problem(s)"), "{stdout}");
}
