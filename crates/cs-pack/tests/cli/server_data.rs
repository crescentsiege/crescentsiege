use cs_formats::{events::GLOBAL_ID, terrain, zone::Zone};

use super::*;

const LOCAL: &str = "events/dock.csevt";
const ZONE_FILE: &str = "zones/dock.cszsrv";
const COMBAT_FILE: &str = "tables/npc_combat.csv";
const MALL_FILE: &str = "tables/mall_offers.toml";
const OBJECTIVES_FILE: &str = "tables/war_objectives.toml";
const GLOBAL: &str = "
format = 1
[[event]]
id = 10
do = [{ op = 'run', event = 11 }]
[[event]]
id = 11
do = [{ op = 'set_world_var', name = 'tide', value = 1 }]
";
const MALL: &str = "
[[row]]
id = 1
item = 101
price = 20
page = 0
place = 1
";
const COMBAT: &str = "id,talk,talk_arg\n1,event,20\n2,warp_list,8\n";
const OBJECTIVES: &str = "
[[row]]
id = 41
war = 7
zone = 10
index = 1
kind = 'keeper'
link = 6
";

const ZONE: &str = "
format = 1
start = { position = [2, 0, 2], heading = 0 }
events = 'events/dock.csevt'
[[bind]]
id = 4
nation = 1
position = [2, 0, 2]
heading = 0
radius = 1
[[warp]]
id = 5
group = 8
to_zone = 10
to_position = [2, 0, 2]
[[spawn]]
template = 1
position = [2, 0, 2]
[[spawn]]
template = 2
position = [2, 0, 2]
war = 7
objective = 6
";

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        descriptor(&input, "base", "");
        put_war_profile(&input);
        put(
            &input,
            "tables/zones.csv",
            "id,name,label,zone,environment,server\n10,zone.name,zone.label,zones/dock.cszone,zones/dock.csenv,zones/dock.cszsrv\n",
        );
        put(
            &input,
            "zones/dock.csenv",
            include_bytes!("../../../cs-formats/fuzz/corpus/environment_parse/minimal.csenv"),
        );
        let visual = include_bytes!("../../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone");
        let mut visual = Zone::from_slice(visual).unwrap();
        visual.header.terrain = "terrain/dock.csterrain".into();
        put(&input, "zones/dock.cszone", visual.to_bytes().unwrap());
        let terrain = terrain::Terrain {
            header: terrain::Header {
                origin: [0.0, 0.0],
                cell_size: 1.0,
                samples_per_side: 33,
                layer_blend: terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; 33 * 33],
            cells: vec![
                terrain::Cell {
                    tiles: [terrain::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false
                };
                32 * 32
            ],
            normals: None,
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        put(&input, &visual.header.terrain, terrain::write(&terrain).unwrap());
        put(&input, ZONE_FILE, ZONE);
        put(
            &input,
            "tables/npc_templates.toml",
            "[[row]]\nid = 1\n[[row]]\nid = 2",
        );
        put(&input, COMBAT_FILE, COMBAT);
        put(&input, OBJECTIVES_FILE, OBJECTIVES);
        put(
            &input,
            "tables/schedules.csv",
            "id,when,every,action,event\n1,every,10,event,10\n",
        );
        put(&input, GLOBAL_ID, GLOBAL);
        put(
            &input,
            LOCAL,
            "format=1\n[[event]]\nid=20\ndo=[{op='say',text='dock.hello'},{op='run',event=10}]",
        );
        put(&input, "strings/en/dock.toml", "dock.hello = 'Welcome'");
        put(
            &input,
            "tables/items.toml",
            "[[row]]\nid=101\nname='dock.item'\ncategory='other'",
        );
        put(&input, MALL_FILE, MALL);
        Self { temp }
    }

    fn input(&self) -> PathBuf {
        self.temp.path().join("input")
    }

    fn store(&self) -> PathBuf {
        self.temp.path().join("store")
    }

    fn build(&self) -> Command {
        build(&self.input(), &self.store())
    }
}

/// ROM-042 (Q-2696): a stage's `cleared` template needs a spawn row in the event's zone: zone 11's server file spawns
/// template 1 only, so `cleared = [1]` builds and `cleared = [2]` (a known template) is refused.
#[test]
fn rom_042_q2696_a_cleared_template_needs_a_spawn_row_in_the_zone() {
    let fixture = Fixture::new();
    let input = fixture.input();
    put(
        &input,
        "tables/zones.csv",
        "id,name,label,zone,environment,server\n10,zone.name,zone.label,zones/dock.cszone,zones/dock.csenv,zones/dock.cszsrv\n\
         11,zone.name,zone.label,zones/dock.cszone,zones/dock.csenv,zones/second.cszsrv\n",
    );
    put(
        &input,
        "zones/second.cszsrv",
        "format = 1\nstart = { position = [2, 0, 2], heading = 0 }\nevents = 'events/dock.csevt'\n\
         [[spawn]]\ntemplate = 1\nposition = [2, 0, 2]\n",
    );
    put(
        &input,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = ['war', 'room_events']\n"),
    );
    let event = |cleared: u32| {
        format!(
            "[[room_event]]\nid = 9\nname = 'event.play'\nzone = 11\nstyle = 'teams'\nnations = [1, 2]\n\
             brackets = [[1, 10]]\ndecide = ['score']\nstages = [{{ cleared = [{cleared}] }}]\n"
        )
    };
    put(&input, "profile/room_events.toml", event(1));
    success(&mut fixture.build());
    put(&input, "profile/room_events.toml", event(2));
    failed(
        &mut fixture.build(),
        &["room_event.0.stages.0.cleared.0: no spawn row of zone 11 has NPC template 2"],
    );
}

#[test]
fn pack_checks_complete_synthetic_package_builds() {
    let fixture = Fixture::new();
    success(&mut fixture.build());
    success(dated(&mut compose(&fixture.store(), 1, &[BASE])));
}

#[test]
fn t_nqs_03_build_refuses_invalid_event_references() {
    let fixture = Fixture::new();
    for (event, diagnostic) in [
        ("do=[{op='run',event=777}]", "missing Event(777)"),
        ("do=[{op='quest_start',quest=777}]", "missing Quest(777)"),
        ("do=[{op='give_item',item=777}]", "missing Item(777)"),
        (
            "when=[{op='any',any=[{op='npc',in=[777]}]}]",
            "missing Template(777)",
        ),
        (
            "do=[{op='say',text='dock.hello',portrait=777}]",
            "missing Portrait(777)",
        ),
        (
            "do=[{op='say',text='dock.missing'}]",
            "missing String(\"dock.missing\")",
        ),
        ("do=[{op='bind',bind=777}]", "missing Bind(777)"),
        ("do=[{op='teleport',warp=777}]", "missing Warp(777)"),
        ("[[event]]\nid=20", "duplicate event 20"),
        ("do=[{op='unknown'}]", "event 20 do[0]"),
        ("do=[{op='stop',extra=1}]", "unknown field"),
        ("when=[{op='level',min=3,max=2}]", "range bounds"),
    ] {
        put(
            &fixture.input(),
            LOCAL,
            format!("format=1\n[[event]]\nid=20\n{event}"),
        );
        failed(&mut fixture.build(), &[LOCAL, diagnostic]);
    }
}

#[test] // ITM-002A (Q-2198): an event's item numbers resolve by ITM-001, variants included.
fn itm_002a_event_item_numbers_resolve_variants() {
    let fixture = Fixture::new();
    let input = fixture.input();
    put(
        &input,
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['war', 'items']\n",
    );
    put(&input, "profile/items.toml", "variant_divisor = 10\n");
    put(
        &input,
        "tables/items.toml",
        "[[row]]\nid=101\nname='dock.item'\ncategory='other'\n[[row]]\nid=120\nname='dock.item'\ncategory='other'\nvariant_set=3\n[[row]]\nid=130\nname='dock.item'\ncategory='other'",
    );
    put(&input, "tables/item_variants.toml", "[[row]]\nid=31");
    // With a divisor of 10, 101 would be variant 1 of 100; the offer names 130, an item without a variant set.
    put(&input, MALL_FILE, MALL.replace("item = 101", "item = 130"));
    // 121 is variant 1 of 120 (variant set 3 has row 31); no `items` row has the key 121.
    put(
        &input,
        LOCAL,
        "format=1\n[[event]]\nid=20\nwhen=[{op='item',item=121}]\ndo=[{op='give_item',item=121}]",
    );
    success(&mut fixture.build());
    // 122 would be variant 2, which set 3 lacks.
    put(
        &input,
        LOCAL,
        "format=1\n[[event]]\nid=20\ndo=[{op='give_item',item=122}]",
    );
    failed(&mut fixture.build(), &[LOCAL, "missing Item(122)"]);
}

#[test]
fn t_nqs_03_build_warns_on_event_graph_and_only_undefined_rules() {
    let fixture = Fixture::new();
    put(
        &fixture.input(),
        "profile/rules/dock.luau",
        "return { dock_actions = function() return {} end }",
    );
    put(
        &fixture.input(),
        LOCAL,
        "format=1
[[event]]
id=20
do=[{op='rule',name='dock_actions'}]
[[event]]
id=21
do=[{op='run',event=21},{op='rule',name='undefined_actions'}]
",
    );
    let output = fixture.build().output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    for warning in [
        "unreachable from a declared trigger",
        "cycle in event calls",
        "undefined rule undefined_actions",
    ] {
        assert!(
            stderr.contains(&format!("warning: {LOCAL}: event 21: {warning}")),
            "{stderr}"
        );
    }
    for unexpected in [
        "event 20: unreachable",
        "undefined rule dock_actions",
        "event 10: unreachable",
    ] {
        assert!(!stderr.contains(unexpected), "{stderr}");
    }
}

#[test]
fn nqs_113_build_checks_transitive_schedule_events_in_world_context() {
    let fixture = Fixture::new();
    for (event, diagnostic) in [
        (
            "do=[{op='give_money',amount=10}]",
            "give_money is unavailable in world context",
        ),
        (
            "when=[{op='level',min=1}]",
            "level is unavailable in world context",
        ),
    ] {
        put(
            &fixture.input(),
            GLOBAL_ID,
            GLOBAL.replace("do = [{ op = 'set_world_var', name = 'tide', value = 1 }]", event),
        );
        failed(
            &mut fixture.build(),
            &[
                "tables/schedules.cstbl",
                "row key 1, column event",
                "event 11",
                diagnostic,
            ],
        );
    }
    put(&fixture.input(), GLOBAL_ID, GLOBAL);
    put(
        &fixture.input(),
        "tables/schedules.csv",
        "id,when,every,action,event\n1,every,10,event,20\n",
    );
    failed(&mut fixture.build(), &["column event", "missing global event 20"]);
}

#[test]
fn t_svd_02_build_refuses_unreachable_talk_events_and_warp_groups() {
    let fixture = Fixture::new();
    put(
        &fixture.input(),
        "events/other.csevt",
        "format=1\n[[event]]\nid=99",
    );
    for (combat, id, error) in [
        ("1,event,99\n2,warp_list,8\n", "1", "missing event 99"),
        ("1,quests,99\n2,warp_list,8\n", "1", "missing event 99"),
        (
            "1,event,20\n2,warp_list,9\n",
            "2",
            "no warp group 9 in a zone where the template spawns",
        ),
    ] {
        put(
            &fixture.input(),
            COMBAT_FILE,
            format!("id,talk,talk_arg\n{combat}"),
        );
        failed(
            &mut fixture.build(),
            &[
                "tables/npc_combat.cstbl",
                &format!("row key {id}, column talk_arg"),
                error,
            ],
        );
    }
}

#[test]
fn svd_007_build_refuses_missing_mall_items_and_duplicate_placements() {
    let fixture = Fixture::new();
    put(
        &fixture.input(),
        MALL_FILE,
        MALL.replace("item = 101", "item = 999"),
    );
    failed(
        &mut fixture.build(),
        &[
            "tables/mall_offers.cstbl",
            "row key 1, column item: missing item 999",
        ],
    );
    put(
        &fixture.input(),
        MALL_FILE,
        format!("{MALL}{}", MALL.replace("id = 1", "id = 2")),
    );
    failed(
        &mut fixture.build(),
        &[
            "tables/mall_offers.cstbl",
            "mall offers 1 and 2 use page 0 place 1",
        ],
    );
}

#[test]
fn t_svd_03_build_refuses_unknown_spawn_wars_and_objective_links() {
    let fixture = Fixture::new();
    put(&fixture.input(), ZONE_FILE, ZONE.replace("war = 7", "war = 9"));
    failed(&mut fixture.build(), &[ZONE_FILE, "spawn[1].war: unknown war 9"]);
    put(
        &fixture.input(),
        ZONE_FILE,
        ZONE.replace("objective = 6", "objective = 9"),
    );
    failed(
        &mut fixture.build(),
        &[ZONE_FILE, "spawn[1].objective: no keeper or monument links to 9"],
    );
    put(&fixture.input(), ZONE_FILE, ZONE);
    put(
        &fixture.input(),
        OBJECTIVES_FILE,
        OBJECTIVES.replace("'keeper'", "'flag'"),
    );
    failed(
        &mut fixture.build(),
        &[ZONE_FILE, "spawn[1].objective: no keeper or monument links to 6"],
    );
}

#[test]
fn nqs_027_compose_checks_event_references_deferred_to_dependencies() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let base = temp.path().join("base");
    let overlay = temp.path().join("overlay");
    descriptor(&base, "base", "");
    put(&base, GLOBAL_ID, GLOBAL);
    success(&mut build(&base, &store));

    descriptor(&overlay, "overlay", "[depends]\nbase = '^1.0'\n");
    let event = |id| format!("format=1\n[[event]]\nid=20\ndo=[{{op='run',event={id}}}]");
    put(&overlay, LOCAL, event(999));
    success(&mut build(&overlay, &store));
    failed(
        dated(&mut compose(&store, 1, &[BASE, OVERLAY])),
        &[LOCAL, "missing Event(999)"],
    );

    put(&overlay, LOCAL, event(10));
    success(&mut build(&overlay, &store));
    success(dated(&mut compose(&store, 1, &[BASE, OVERLAY])));
}

/// A profile binding the event `procession` of its own and the engine event `level_up` (FXR-098, Q-1714),
/// after the value files `parts`.
fn put_effect_events_profile(input: &Path, parts: &str) {
    put(
        input,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = [{parts}'effects']\n"),
    );
    put(
        input,
        "profile/effects.toml",
        "[events.procession]\nids = [7001]\n[events.level_up]\nids = [5]\n",
    );
}

/// Event 20 of the local set starts the effect event `name` (NQS-022).
fn effect_event(name: &str) -> String {
    format!("format=1\n[[event]]\nid=20\ndo=[{{op='effect',event='{name}'}},{{op='say',text='dock.hello'}}]")
}

/// The problem the server's event loader also reports for an `effect` action naming `name` (Q-1718).
fn not_a_profile_event(name: &str) -> String {
    format!(
        "{LOCAL}: event 20: effect event \"{name}\" is not an event the profile binds of its own in effects.events"
    )
}

#[test]
fn fxr_098_build_refuses_an_unknown_effect_event_naming_file_event_and_name() {
    let fixture = Fixture::new();
    put_effect_events_profile(&fixture.input(), "'war', ");
    put(&fixture.input(), LOCAL, effect_event("procesison"));
    failed(&mut fixture.build(), &[&not_a_profile_event("procesison")]);
}

#[test]
fn fxr_098_build_refuses_an_engine_event_in_an_effect_action() {
    let fixture = Fixture::new();
    put_effect_events_profile(&fixture.input(), "'war', ");
    put(&fixture.input(), LOCAL, effect_event("level_up"));
    failed(&mut fixture.build(), &[&not_a_profile_event("level_up")]);
}

#[test]
fn fxr_098_build_and_compose_accept_an_effect_event_the_profile_binds() {
    let fixture = Fixture::new();
    put_effect_events_profile(&fixture.input(), "'war', ");
    put(&fixture.input(), LOCAL, effect_event("procession"));
    success(&mut fixture.build());
    success(dated(&mut compose(&fixture.store(), 1, &[BASE])));
}

#[test]
fn fxr_098_compose_checks_effect_events_of_a_package_without_the_profile() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let base = temp.path().join("base");
    let overlay = temp.path().join("overlay");
    descriptor(&base, "base", "");
    put_effect_events_profile(&base, "");
    put(&base, GLOBAL_ID, GLOBAL);
    success(&mut build(&base, &store));

    descriptor(&overlay, "overlay", "[depends]\nbase = '^1.0'\n");
    put(&overlay, "strings/en/dock.toml", "dock.hello = 'Welcome'");
    put(&overlay, LOCAL, effect_event("procesison"));
    success(&mut build(&overlay, &store));
    failed(
        dated(&mut compose(&store, 1, &[BASE, OVERLAY])),
        &[&not_a_profile_event("procesison")],
    );

    put(&overlay, LOCAL, effect_event("procession"));
    success(&mut build(&overlay, &store));
    success(dated(&mut compose(&store, 1, &[BASE, OVERLAY])));
}

const QUESTS_FILE: &str = "tables/quests.toml";
const QUESTS: &str = "[[row]]\nid = 3\ntitle = 'dock.hello'\n";
const SCRIPTS_TOML: &str = "
[[row]]
quest = 3
start_event = 20
complete_event = 10
";
const SCRIPTS_CSV: &str = "quest,offer_event,start_event,complete_event,abandon_event\n3,0,20,10,0\n";
const SCHEDULES_TOML: &str = "
[[row]]
id = 1
when = 'every'
every = 10
action = 'event'
event = 10
[[row]]
id = 2
when = 'daily'
at = 3600
action = 'notice'
kind = 'info'
text = 'dock.hello'
to = 'world'
";
const SCHEDULES_CSV: &str = "id,when,every,at,action,kind,text,to,event
1,every,10,,event,,,,10
2,daily,,3600,notice,info,dock.hello,world,
";

/// Replace one table's source with another authoring format (TBL-001).
fn put_table(input: &Path, name: &str, format: &str, source: &str) {
    for other in ["toml", "csv"] {
        let _ = fs::remove_file(input.join(format!("tables/{name}.{other}")));
    }
    put(input, &format!("tables/{name}.{format}"), source);
}

/// The hash of each named asset, after checking that it is server data (SVD-006).
fn server_assets<const N: usize>(store: &Path, manifest: &str, ids: [&str; N]) -> [BlobHash; N] {
    let store = BlobStore::new(store, Limits::default());
    let manifest = PackageManifest::read(&store, manifest.trim().parse().unwrap()).unwrap();
    ids.map(|id| {
        let asset = manifest.assets().iter().find(|asset| asset.id.as_str() == id);
        assert_eq!(asset.map(|asset| asset.role), Some(Role::Server), "{id}");
        asset.unwrap().hash
    })
}

#[test]
fn t_svd_02_quest_scripts_and_schedules_compile_from_toml_and_csv() {
    let fixture = Fixture::new();
    put(&fixture.input(), QUESTS_FILE, QUESTS);
    let mut outputs = Vec::new();
    for format in ["toml", "csv"] {
        let (scripts, schedules) = match format {
            "toml" => (SCRIPTS_TOML, SCHEDULES_TOML),
            _ => (SCRIPTS_CSV, SCHEDULES_CSV),
        };
        put_table(&fixture.input(), "quest_scripts", format, scripts);
        put_table(&fixture.input(), "schedules", format, schedules);
        let store = fixture.temp.path().join(format!("store-{format}"));
        let manifest = success(&mut build(&fixture.input(), &store));
        let assets = server_assets(
            &store,
            &manifest,
            ["tables/quest_scripts.cstbl", "tables/schedules.cstbl"],
        );
        success(dated(&mut compose(&store, 1, &[BASE])));
        outputs.push(assets);
    }
    assert_eq!(
        outputs[0], outputs[1],
        "TOML and CSV sources compile to the same tables"
    );
}

#[test]
fn t_svd_02_build_refuses_broken_quest_scripts_and_schedules() {
    let fixture = Fixture::new();
    put(&fixture.input(), QUESTS_FILE, QUESTS);
    put_table(&fixture.input(), "schedules", "toml", SCHEDULES_TOML);
    for (format, source, diagnostic) in [
        (
            "toml",
            SCRIPTS_TOML.replace("quest = 3", "quest = 9"),
            &["tables/quest_scripts.toml:3:9: column \"quest\": missing key 9 in table quests"][..],
        ),
        (
            "csv",
            SCRIPTS_CSV.replace("\n3,", "\n9,"),
            &["tables/quest_scripts.csv:2:1: column \"quest\": missing key 9 in table quests"],
        ),
        (
            "toml",
            SCRIPTS_TOML.replace("start_event = 20", "start_event = -1"),
            &["tables/quest_scripts.toml:4:15: column \"start_event\": -1 is out of range"],
        ),
        (
            "csv",
            SCRIPTS_CSV.replace(",20,", ",x,"),
            &["tables/quest_scripts.csv:2:5: column \"start_event\": expected an integer (u32)"],
        ),
    ] {
        put_table(&fixture.input(), "quest_scripts", format, &source);
        failed(&mut fixture.build(), diagnostic);
    }
    put_table(&fixture.input(), "quest_scripts", "toml", SCRIPTS_TOML);
    success(&mut fixture.build());

    for (format, source, diagnostic) in [
        (
            "toml",
            SCHEDULES_TOML.replace("every = 10", "every = 5"),
            &[
                "tables/schedules.toml: tables/schedules.cstbl: key `1.every`: invalid time for this schedule kind",
            ][..],
        ),
        (
            "csv",
            SCHEDULES_CSV.replace("1,every,10,", "1,every,5,"),
            &[
                "tables/schedules.csv: tables/schedules.cstbl: key `1.every`: invalid time for this schedule kind",
            ],
        ),
        (
            "toml",
            SCHEDULES_TOML.replace("event = 10", "event = 20"),
            &["tables/schedules.cstbl: row key 1, column event: missing global event 20"],
        ),
        (
            "csv",
            SCHEDULES_CSV.replace(",,,,10", ",,,,20"),
            &["tables/schedules.cstbl: row key 1, column event: missing global event 20"],
        ),
        (
            "csv",
            SCHEDULES_CSV.replace("2,daily,", "2,hourly,"),
            &["tables/schedules.csv:3:3: column \"when\": `hourly` is not one of"],
        ),
    ] {
        put_table(&fixture.input(), "schedules", format, &source);
        failed(&mut fixture.build(), diagnostic);
    }
}

const FORTUNES_FILE: &str = "tables/fortunes.toml";
const FORTUNES: &str = "[[row]]\nid = 5\ncard = 2\nstars = 1\ntitle = 'dock.hello'\ntext = 'dock.hello'\n";
const WEIGHTS_FILE: &str = "tables/fortune_weights.toml";
const WEIGHTS: &str = "[[row]]\nfortune = 5\nweight = 1\nskill = 40\n";

fn put_fortunes(input: &Path) {
    put(input, FORTUNES_FILE, FORTUNES);
    put(input, WEIGHTS_FILE, WEIGHTS);
    put(
        input,
        "tables/fortune_cards.toml",
        "[[row]]\ncard = 2\npicture = 'textures/card.png'\n",
    );
    put(
        input,
        "textures/card.png",
        include_bytes!("../../../cs-profile/tests/fixtures/complete-profile/textures/fixture.png"),
    );
    put(
        input,
        "tables/skills.toml",
        "[[row]]\nid = 40\nname = 'dock.hello'\n",
    );
}

#[test]
fn ixs_010_svd_008_build_refuses_missing_fortune_cards_skills_and_fortunes() {
    let fixture = Fixture::new();
    put_fortunes(&fixture.input());
    success(&mut fixture.build());
    for (file, source, diagnostic) in [
        (
            FORTUNES_FILE,
            FORTUNES.replace("card = 2", "card = 3"),
            &[
                "tables/fortunes.toml: key `table fortunes, row key 5, column card`: missing key 3 in fortune_cards",
            ][..],
        ),
        (
            WEIGHTS_FILE,
            WEIGHTS.replace("skill = 40", "skill = 41"),
            &["tables/fortune_weights.toml:4:9: column \"skill\": missing key 41 in table skills"],
        ),
        (
            WEIGHTS_FILE,
            WEIGHTS.replace("fortune = 5", "fortune = 6"),
            &["tables/fortune_weights.toml:2:11: column \"fortune\": missing key 6 in table fortunes"],
        ),
    ] {
        put_fortunes(&fixture.input());
        put(&fixture.input(), file, source);
        failed(&mut fixture.build(), diagnostic);
    }
}

const ITEM_EXTRAS_SHARED: &str = "profile/item_extras.toml";
const ITEM_EXTRAS_WORLD: &str = "profile/world/item_extras.toml";
/// The `(server)` keys of IXS-080, in their PKG-034 file.
const SERVER_ITEM_EXTRAS: &str = "
[form_choice]
timeout = 31
[fortune]
per_day = 3
timeout = 61
cast_on_end = false
[char_seal]
result_state = 2
cost = 7
min_level = 11
";
const SERVER_KEYS: [&str; 7] = [
    "form_choice",
    "per_day",
    "timeout",
    "cast_on_end",
    "result_state",
    "cost",
    "min_level",
];

#[test]
fn svd_008_client_release_omits_server_item_extras_keys_and_fortune_weights() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let store = temp.path().join("store");
    // PKG-034: the profile/world/ files are role server.
    descriptor(&input, "base", "[roles]\nserver = ['profile/world/**']\n");
    put(
        &input,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = ['item_extras', 'item_extras_world']\n"),
    );
    put(&input, ITEM_EXTRAS_WORLD, SERVER_ITEM_EXTRAS);
    put(&input, "strings/en/dock.toml", "dock.hello = 'Welcome'");
    put_fortunes(&input);

    // A server key in the shared file is refused, so it cannot reach a client that way.
    put(
        &input,
        ITEM_EXTRAS_SHARED,
        "[fortune]\nenabled = true\nper_day = 3\n",
    );
    failed(
        &mut build(&input, &store),
        &[
            "profile/item_extras.toml: key `fortune.per_day`: profile key belongs in `profile/world/item_extras.toml`",
        ],
    );
    put(
        &input,
        ITEM_EXTRAS_SHARED,
        "[fortune]\nenabled = true\ncards = 12\n",
    );
    success(&mut build(&input, &store));
    success(dated(&mut compose(&store, 1, &[BASE])));

    let assets = inspect(&store, ["--release", "test"]);
    let server: Vec<_> = assets
        .iter()
        .filter(|asset| asset.role == Role::Server)
        .map(|asset| asset.id.as_str())
        .collect();
    for id in [ITEM_EXTRAS_WORLD, "tables/fortune_weights.cstbl"] {
        assert!(server.contains(&id), "{id} is not server data: {server:?}");
    }
    let exclusive = fs::read_to_string(store.join("server-only.txt")).unwrap();
    for asset in assets.iter().filter(|asset| asset.role == Role::Server) {
        assert!(exclusive.contains(&asset.hash.to_string()), "{}", asset.id);
    }
    // The client release: every asset a client may fetch (OPS-010).
    let blobs = BlobStore::new(&store, Limits::default());
    let mut shared_profile = false;
    for asset in assets.iter().filter(|asset| asset.role != Role::Server) {
        assert!(!asset.id.as_str().starts_with("profile/world/"), "{}", asset.id);
        assert_ne!(asset.id.as_str(), "tables/fortune_weights.cstbl");
        if asset.kind == AssetKind::Profile {
            shared_profile |= asset.id.as_str() == ITEM_EXTRAS_SHARED;
            let text = String::from_utf8(blobs.read_asset(asset).unwrap()).unwrap();
            for key in SERVER_KEYS {
                assert!(!text.contains(key), "{} carries {key}: {text}", asset.id);
            }
        }
    }
    assert!(shared_profile, "the client release carries {ITEM_EXTRAS_SHARED}");
}

const BOARDS_SHARED: &str = "[sale_board]\nenabled = true\npage_rows = 9\n";
const BOARDS_WORLD: &str =
    "[sale_board]\nanywhere = true\nposts = 40\nper_character = 2\nlifetime = 600\nsweep = 60\n";
const WAR_SHARED: &str = "[war]\nresults_kept = 50\n";
const WAR_WORLD: &str = "[war]\nwaves_alive_max = 512\nwaves_per_tick = 32\n";
/// The server-marked keys of BLS-050 (Q-1532).
const BOARD_SERVER_KEYS: [&str; 7] = [
    "anywhere",
    "posts",
    "per_character",
    "lifetime",
    "sweep",
    "waves_alive_max",
    "waves_per_tick",
];

/// A package with the board and war values in their PKG-034 files and no `[roles]`.
fn board_package(input: &Path, roles: &str) {
    descriptor(input, "base", roles);
    put(
        input,
        "profile/profile.toml",
        format!("{WAR_PROFILE}[parts]\nvalues = ['boards', 'war']\n"),
    );
    put(input, "profile/boards.toml", BOARDS_SHARED);
    put(input, "profile/world/boards.toml", BOARDS_WORLD);
    put(input, "profile/war.toml", WAR_SHARED);
    put(input, "profile/world/war.toml", WAR_WORLD);
}

#[test]
fn svd_008_client_release_omits_server_board_and_wave_keys() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let store = temp.path().join("store");
    // A server-marked key in a shared file is refused, naming the file it belongs in.
    for (file, text, key, expected) in [
        (
            "profile/boards.toml",
            format!("{BOARDS_SHARED}posts = 40\n"),
            "sale_board.posts",
            "profile/world/boards.toml",
        ),
        (
            "profile/boards.toml",
            format!("{BOARDS_SHARED}anywhere = true\n"),
            "sale_board.anywhere",
            "profile/world/boards.toml",
        ),
        (
            "profile/war.toml",
            format!("{WAR_SHARED}waves_per_tick = 32\n"),
            "war.waves_per_tick",
            "profile/world/war.toml",
        ),
    ] {
        board_package(&input, "");
        put(&input, file, text);
        failed(
            &mut build(&input, &store),
            &[&format!(
                "{file}: key `{key}`: profile key belongs in `{expected}`"
            )],
        );
    }
    board_package(&input, "");
    success(&mut build(&input, &store));
    success(dated(&mut compose(&store, 1, &[BASE])));

    let assets = inspect(&store, ["--release", "test"]);
    let role = |id: &str| {
        assets
            .iter()
            .find(|asset| asset.id.as_str() == id)
            .map(|asset| asset.role)
    };
    for id in ["profile/world/boards.toml", "profile/world/war.toml"] {
        assert_eq!(role(id), Some(Role::Server), "{id}");
    }
    for id in ["profile/boards.toml", "profile/war.toml"] {
        assert_eq!(role(id), Some(Role::Both), "{id}");
    }
    let blobs = BlobStore::new(&store, Limits::default());
    for asset in assets
        .iter()
        .filter(|asset| asset.role != Role::Server && asset.kind == AssetKind::Profile)
    {
        let text = String::from_utf8(blobs.read_asset(asset).unwrap()).unwrap();
        for key in BOARD_SERVER_KEYS {
            assert!(!text.contains(key), "{} carries {key}: {text}", asset.id);
        }
    }
}

#[test]
fn pkg_034_world_profile_files_are_server_whatever_the_package_declares() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let store = temp.path().join("store");
    for roles in [
        "",
        "[roles]\nserver = ['profile/world/**']\n",
        "[roles]\nboth = ['**']\nserver = ['profile/world/**']\n",
    ] {
        board_package(&input, roles);
        success(&mut build(&input, &store));
        let assets = inspect(&store, ["--package", BASE]);
        for id in ["profile/world/boards.toml", "profile/world/war.toml"] {
            let asset = assets.iter().find(|asset| asset.id.as_str() == id);
            assert_eq!(asset.map(|asset| asset.role), Some(Role::Server), "{roles}: {id}");
        }
    }
    for (roles, declared) in [
        ("[roles]\nboth = ['profile/**']\n", "both"),
        (
            "[roles]\nserver = ['profile/**']\nboth = ['profile/world/war.toml']\n",
            "both",
        ),
        ("[roles]\nclient = ['profile/world/war.toml']\n", "client"),
    ] {
        board_package(&input, roles);
        failed(
            &mut build(&input, &store),
            &[
                "profile/world/",
                &format!("files under profile/world/ have role server (PKG-034), declared {declared}"),
            ],
        );
    }

    // A package from another tool that ships a world file to clients is refused at release.
    let root = temp.path().join("prebuilt");
    let blobs = BlobStore::new(&root, Limits::default());
    let manifest = format!("{WAR_PROFILE}[parts]\nvalues = ['boards']\n");
    let sources = [
        ("profile/profile.toml", manifest.as_str()),
        ("profile/boards.toml", BOARDS_SHARED),
        ("profile/world/boards.toml", BOARDS_WORLD),
    ];
    let mut builder = PackageBuilder::new(&blobs, "other".parse().unwrap(), VERSION.parse().unwrap());
    for (id, bytes) in sources {
        let role = Role::Both;
        builder
            .add_asset(PackageAsset {
                id: id.parse().unwrap(),
                kind: AssetKind::Profile,
                format: 1,
                role,
                bytes: bytes.as_bytes(),
                already_compressed: false,
            })
            .unwrap();
    }
    let (_, hash) = builder.build().unwrap();
    put(&root, "packages/other/1.0.0.manifest", format!("{hash}\n"));
    failed(
        dated(&mut compose(&root, 1, &["other@1.0.0"])),
        &["profile/world/boards.toml: files under profile/world/ have role server (PKG-034), declared both"],
    );
}

#[test]
fn nqs_027_build_refuses_missing_table_event_ids() {
    let fixture = Fixture::new();
    put(&fixture.input(), QUESTS_FILE, QUESTS);
    // Event 11 of the global set is named only by a quest hook, event 20 of the zone set by a menu nobody opens.
    put(
        &fixture.input(),
        "tables/quest_scripts.toml",
        "[[row]]\nquest = 3\nstart_event = 11\n",
    );
    put(
        &fixture.input(),
        "tables/npc_menus.toml",
        "[[row]]\nid = 4\nchoices = [{ control = 'a', action = 'event', arg = 20 }]\n",
    );
    let output = fixture.build().output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("event 11: unreachable"), "{stderr}");

    for field in ["offer_event", "start_event", "complete_event", "abandon_event"] {
        put(
            &fixture.input(),
            "tables/quest_scripts.toml",
            format!("[[row]]\nquest = 3\n{field} = 77\n"),
        );
        failed(
            &mut fixture.build(),
            &[&format!(
                "tables/quest_scripts.cstbl: row key 3, column {field}: missing event 77"
            )],
        );
    }
    put(
        &fixture.input(),
        "tables/quest_scripts.toml",
        "[[row]]\nquest = 3\nstart_event = 11\n",
    );
    let menu = |arg| {
        format!(
            "[[row]]\nid = 4\nchoices = [{{ control = 'a', action = 'shop' }}, {{ control = 'b', action = 'event', arg = {arg} }}]\n"
        )
    };
    put(&fixture.input(), "tables/npc_menus.toml", menu(77));
    failed(
        &mut fixture.build(),
        &["tables/npc_menus.cstbl: row key 4, column choices[1].arg: missing event 77"],
    );
    // Opened by template 1, which spawns in the dock zone: its set, then the global set.
    put(
        &fixture.input(),
        COMBAT_FILE,
        "id,talk,talk_arg,menu\n1,event,20,4\n2,warp_list,8,\n",
    );
    failed(
        &mut fixture.build(),
        &["zones/dock.cszsrv: tables/npc_menus.cstbl row 4: missing event 77"],
    );
    put(&fixture.input(), "tables/npc_menus.toml", menu(20));
    success(&mut fixture.build());
}

#[test]
fn nqs_027_compose_checks_quest_script_events_deferred_to_dependencies() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let base = temp.path().join("base");
    let overlay = temp.path().join("overlay");
    descriptor(&base, "base", "");
    put(&base, "profile/profile.toml", WAR_PROFILE);
    put(&base, GLOBAL_ID, GLOBAL);
    success(&mut build(&base, &store));

    descriptor(&overlay, "overlay", "[depends]\nbase = '^1.0'\n");
    let build = || {
        let mut command = build(&overlay, &store);
        command.arg("--profile").arg(&base);
        command
    };
    put(&overlay, "strings/en/dock.toml", "dock.hello = 'Welcome'");
    put(&overlay, QUESTS_FILE, QUESTS);
    let scripts = |id| format!("[[row]]\nquest = 3\ncomplete_event = {id}\n");
    put(&overlay, "tables/quest_scripts.toml", scripts(999));
    success(&mut build());
    failed(
        dated(&mut compose(&store, 1, &[BASE, OVERLAY])),
        &["tables/quest_scripts.cstbl: row key 3, column complete_event: missing event 999"],
    );
    put(&overlay, "tables/quest_scripts.toml", scripts(10));
    success(&mut build());
    success(dated(&mut compose(&store, 1, &[BASE, OVERLAY])));
}
