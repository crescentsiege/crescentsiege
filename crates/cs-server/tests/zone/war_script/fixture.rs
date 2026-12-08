use super::*;

const HOME_FILE: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }
[[object]]
event_id = 1
position = [20.0, 0.0, 4.0]
service = "warp"
nation = 0

[[warp]]
id = 1
trigger = { object = 1 }
to_zone = 2
to_position = [4.0, 0.0, 4.0]
"#;

pub(crate) const HOMES: &str = r#"
[[row]]
id = 1
nation = 1
zone = 1
area = [20, 4, 20, 4]
heading = 0
[[row]]
id = 2
nation = 2
zone = 3
area = [20, 4, 20, 4]
heading = 0
"#;

pub(crate) const RANKING: &str = r#"
[[row]]
id = 1
subject = "clan"
score = "members"
partition = "nation"
sets_clan_ranking = true
"#;

pub(super) fn synthetic() -> BuiltRelease {
    let zones = zone_rows().replacen("id = 1", "id = 1\nhome_nation = 1", 1)
        + r#"
[[row]]
id = 3
home_nation = 2
name = "zone.synthetic.name"
label = "zone.synthetic.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/war14-home.cszsrv"
"#;
    let mut arena = String::from("format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n");
    let mut templates = String::new();
    let mut combat = String::new();
    for (template, nation) in [1, 1, 2, 2, 2, 1, 2, 1, 0, 0].into_iter().enumerate() {
        use std::fmt::Write;
        let id = template + 1;
        let link = id + 100;
        write!(
            arena,
            "\n[[spawn]]\ntemplate = {id}\nposition = [5.0, 0.0, 4.0]\n"
        )
        .unwrap();
        write!(templates, "\n[[row]]\nid = {id}\nnation = {nation}\n").unwrap();
        write!(combat, "\n[[row]]\nid = {id}\naggression = 'peaceful'\n").unwrap();
        if id <= 8 {
            write!(arena, "war = 7\nobjective = {link}\n").unwrap();
            if id <= 4 {
                arena.push_str("respawn_mode = 'never'\n");
            } else {
                arena.push_str("respawn = 0.2\n");
            }
        } else {
            writeln!(arena, "zone_object = {link}").unwrap();
            templates.push_str("attackable = false\n");
        }
    }
    arena.push_str(
        r#"
[[switch]]
object = 109
gate = 110
kind = "flag"
nation = 0
open = true
block = [4.25, 3.75, 5.5, 4.25]
"#,
    );
    build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(zones),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.20'\n[parts]\nvalues = ['looks', 'war', 'wkc', 'npc']",
            ),
            ("profile/war.toml", include_str!("war.toml")),
            (
                "profile/wkc.toml",
                "[[wkc.war_map]]\nwindow = 'minimap'\nzones = [2]",
            ),
            ("profile/npc.toml", "corpse_time = 0.0"),
            ("profile/rules/war14.luau", include_str!("rules.luau")),
            ("profile/rules/regen.luau", NO_REGEN),
            ("tables/nation_homes.toml", HOMES),
            (
                "tables/nations.toml",
                "[[row]]\nid = 1\nname = 'war14.amber'\n[[row]]\nid = 2\nname = 'war14.birch'",
            ),
            (
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'",
            ),
            ("tables/war_objectives.toml", include_str!("objectives.toml")),
            (
                "tables/timer_kinds.toml",
                "[[row]]\nid = 1\nformat = 'minutes_seconds'",
            ),
            ("tables/clan_duties.toml", super::super::wave_a3::DUTIES),
            ("tables/rankings.toml", RANKING),
            ("tables/stats.toml", STANDING_STATS),
            ("tables/npc_templates.toml", &templates),
            ("tables/npc_combat.toml", &combat),
            ("zones/synthetic.cszsrv", HOME_FILE),
            ("zones/synthetic-second.cszsrv", &arena),
            ("zones/war14-home.cszsrv", HOME_FILE),
        ]),
        ..Default::default()
    })
}
