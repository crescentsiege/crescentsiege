use std::{collections::BTreeMap, env, num::NonZeroU32, path::PathBuf, str::FromStr};

use cs_pack_core::{AssetKind, Role};
use cs_storage::ZoneId;

use super::super::{BuiltRelease, ReleaseOverrides, build_synthetic_release};

#[derive(Clone, Copy)]
pub(super) struct Npc {
    pub template: u32,
    pub position: Option<[f32; 3]>,
}

pub(super) struct Scenario {
    pub seed: u64,
    pub nation: u8,
    pub level: u16,
    pub zone: ZoneId,
    pub giver: Npc,
    pub kill_handin: Npc,
    pub item_handin: Npc,
    pub storyteller: Option<Npc>,
    pub kill_quest: u32,
    pub item_quest: u32,
    pub monster: u32,
    pub kills: u32,
    pub weapon: Option<u32>,
    pub item: u32,
    pub item_count: u32,
    pub dialogue: Option<u32>,
    pub scene_event: Option<u32>,
    pub scene: Option<u32>,
    pub tip: Option<u32>,
    pub share_range: Option<f64>,
    pub field: ZoneId,
    pub town: ZoneId,
    pub town_area: [f32; 4],
    pub contracts_label: String,
    pub scene_label: String,
}

impl Scenario {
    pub fn synthetic() -> Self {
        let npc = |template| Npc {
            template,
            position: None,
        };
        Self {
            seed: 104018,
            nation: 1,
            level: 6,
            zone: 1,
            giver: npc(1),
            kill_handin: npc(2),
            item_handin: npc(3),
            storyteller: Some(npc(2)),
            kill_quest: 41,
            item_quest: 42,
            monster: 4,
            kills: 2,
            weapon: None,
            item: 501,
            item_count: 3,
            dialogue: Some(2),
            scene_event: Some(4),
            scene: Some(1),
            tip: Some(1),
            share_range: Some(24.0),
            field: 2,
            town: 1,
            town_area: [24.0, 48.0, 26.0, 50.0],
            contracts_label: "exit.contracts".into(),
            scene_label: "exit.scene".into(),
        }
    }

    pub fn external() -> Option<(PathBuf, Self)> {
        let root = env::var_os("CS_M10_EXIT_RELEASE")?;
        assert_eq!(var::<u8>("PLAYER_COUNT").unwrap_or(2), 2);
        assert_eq!(var::<u8>("HELPER_GM").unwrap_or(3), 3);
        let zone = required("ZONE");
        let giver = npc("GIVER", "GIVER_XYZ");
        let kill_handin = npc("KILL_HANDIN", "KILL_HANDIN_XYZ");
        let item_handin = npc("ITEM_HANDIN", "ITEM_HANDIN_XYZ");
        let storyteller = var("STORY_NPC").map(|template| Npc {
            template,
            position: coordinates("STORY_NPC_XYZ"),
        });
        Some((
            root.into(),
            Self {
                seed: var("SEED").unwrap_or(104018),
                nation: var("NATION").unwrap_or(1),
                level: var("LEVEL").unwrap_or(6),
                zone,
                giver,
                kill_handin,
                item_handin,
                storyteller,
                kill_quest: required("KILL_QUEST"),
                item_quest: required("ITEM_QUEST"),
                monster: required("KILL_TEMPLATE"),
                kills: required("KILL_COUNT"),
                weapon: var::<NonZeroU32>("WEAPON").map(NonZeroU32::get),
                item: required("ITEM"),
                item_count: required("ITEM_COUNT"),
                dialogue: var("DIALOGUE"),
                scene_event: var("SCENE_EVENT"),
                scene: var("SCENE"),
                tip: var("TIP"),
                share_range: var("PARTY_RANGE_M"),
                field: required("FIELD_ZONE"),
                town: var("TOWN_ZONE").unwrap_or(zone),
                town_area: coordinates("TOWN_AREA").expect("CS_M10_EXIT_TOWN_AREA is required"),
                contracts_label: var("CONTRACTS_LABEL").unwrap_or_else(|| "exit.contracts".into()),
                scene_label: var("SCENE_LABEL").unwrap_or_else(|| "exit.scene".into()),
            },
        ))
    }
}

fn var<T: FromStr>(key: &str) -> Option<T> {
    let key = format!("CS_M10_EXIT_{key}");
    match env::var(&key) {
        Ok(value) => Some(
            value
                .parse()
                .unwrap_or_else(|_| panic!("invalid {key}: {value:?}")),
        ),
        Err(env::VarError::NotPresent) => None,
        Err(error) => panic!("{key}: {error}"),
    }
}

fn required<T: FromStr>(key: &str) -> T {
    var(key).unwrap_or_else(|| panic!("CS_M10_EXIT_{key} is required"))
}

fn coordinates<const N: usize>(key: &str) -> Option<[f32; N]> {
    let value = var::<String>(key)?;
    let numbers: Vec<_> = value
        .split(',')
        .map(|number| {
            let number: f32 = number
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("invalid CS_M10_EXIT_{key}: {value:?}"));
            assert!(number.is_finite(), "invalid CS_M10_EXIT_{key}: {value:?}");
            number
        })
        .collect();
    Some(
        numbers
            .try_into()
            .unwrap_or_else(|_| panic!("CS_M10_EXIT_{key} requires {N} coordinates")),
    )
}

fn npc(template: &str, position: &str) -> Npc {
    Npc {
        template: required(template),
        position: coordinates(position),
    }
}

pub(super) fn release() -> BuiltRelease {
    build_release(false, ITEMS)
}

pub(super) fn release_with_experience_override() -> BuiltRelease {
    build_release(true, ITEMS)
}

pub(super) fn release_with_weapons() -> BuiltRelease {
    build_release(false, &format!("{ITEMS}{WEAPONS}"))
}

fn build_release(override_experience: bool, items: &str) -> BuiltRelease {
    const PROFILE: &str = "name='synthetic'\nversion='1.0.0'\nprofile_api='1.20'\n[parts]\nvalues=['looks','items','level','quests_party','helper_world']";
    let strings = cs_formats::strings::parse_source(
        "en",
        "exit",
        br#"
exit.kill = "Cull the marsh rats"
exit.item = "Supplies for the ferry"
exit.tip = "The ferry is open"
exit.contracts = "Show me the contracts"
exit.scene = "Tell me about the ferry"
exit.story = "The ferry keeper"
exit.caption = "The old crossing"
"#,
    )
    .unwrap();
    let combat = if override_experience {
        COMBAT.replace("talk='event'\ntalk_arg=2", "talk='quests'")
    } else {
        COMBAT.to_owned()
    };
    let rules = if override_experience {
        RULES.replace("return {\n", &format!("return {{\n{EXPERIENCE_RULE}"))
    } else {
        RULES.to_owned()
    };
    let level = if override_experience {
        "max=7\nexperience_mode='per_level'"
    } else {
        "max=7"
    };
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/profile.toml", PROFILE),
            (cs_profile::engine::helper_server::FILE, TOWN_POINT),
            ("profile/level.toml", level),
            ("profile/items.toml", "[inventory]\ncapacity=5000"),
            ("profile/rules/m10_exit.luau", rules.as_str()),
            (
                "profile/world/quests_party.toml",
                "[quests]\nkill_credit='party'\nnpc_first='never'\n[party]\nshare_range=24.0",
            ),
            ("tables/levels.toml", LEVELS),
            ("tables/items.toml", items),
            ("tables/npc_templates.toml", templates()),
            ("tables/npc_combat.toml", combat.as_str()),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='quests',action='quests'}]",
            ),
            ("tables/quests.toml", QUESTS),
            ("tables/quest_steps.toml", STEPS),
            (
                "tables/tips.toml",
                "[[row]]\nid=1\ntitle='exit.tip'\nlevels=[6,7]\nexperience=[0,1000]\nquest={quest=41,status='done'}",
            ),
            (
                "tables/story_scenes.toml",
                "[[row]]\nid=1\ncaptions=[{text='exit.caption',start=0.0,end=1.0}]",
            ),
            ("zones/synthetic.cszsrv", TOWN_ZONE),
        ]),
        extra_assets: BTreeMap::from([
            (
                "events/global.csevt",
                (AssetKind::Events, Role::Server, EVENTS.as_bytes().to_vec()),
            ),
            (
                "strings/en/exit.csstr",
                (
                    AssetKind::Strings,
                    Role::Client,
                    cs_formats::strings::write(&strings).unwrap(),
                ),
            ),
        ]),
        asset_roles: BTreeMap::from([
            (cs_profile::engine::helper_server::FILE, Role::Server),
            ("tables/tips.cstbl", Role::Client),
            ("tables/story_scenes.cstbl", Role::Client),
        ]),
        omit_assets: if override_experience {
            vec!["tables/tips.cstbl"]
        } else {
            Vec::new()
        },
        ..Default::default()
    })
}

const ITEMS: &str = "[[row]]\nid=501\nname='exit.item'\nweight=0\nstack_max=99";

const WEAPONS: &str = "
[[row]]
id=502
name='exit.item'
category='weapon'
slots=[0]
durability_max=20
lifetime=60
[[row]]
id=503
name='exit.item'
category='weapon'
slots=[0]
level_min=7
";

fn templates() -> &'static str {
    "
[[row]]
id=1
kind='npc'
attackable=false
[[row]]
id=2
kind='npc'
attackable=false
[[row]]
id=3
kind='npc'
attackable=false
[[row]]
id=4
kind='monster'
nation=2
"
}

const TOWN_POINT: &str = "
[town]
sources=['table']
points=[{zone=2,nation=1,to_zone=1,area=[24,48,26,50],whole_metres=false}]
";

const TOWN_ZONE: &str = "
format=1
start={position=[12.0,0.0,10.0],heading=0.0}
[[spawn]]
template=1
position=[12.0,0.0,10.0]
heading=0.0
[[spawn]]
template=2
position=[20.0,0.0,10.0]
heading=0.0
[[spawn]]
template=3
position=[28.0,0.0,10.0]
heading=0.0
";

const COMBAT: &str = "
[[row]]
id=1
talk='quests'
talk_arg=1
[[row]]
id=2
talk='event'
talk_arg=2
[[row]]
id=3
menu=1
[[row]]
id=4
talk='none'
aggression='peaceful'
hp_max=6
experience=21
";

const LEVELS: &str = "
[[row]]
level=1
experience=10
[[row]]
level=2
experience=30
[[row]]
level=3
experience=60
[[row]]
level=4
experience=100
[[row]]
level=5
experience=200
[[row]]
level=6
experience=400
[[row]]
level=7
experience=1000
";

const QUESTS: &str = "
[[row]]
id=41
title='exit.kill'
summary='exit.kill'
giver=[{template=1}]
level_min=6
[[row]]
id=42
title='exit.item'
summary='exit.item'
giver=[{template=1}]
level_min=6
";

const STEPS: &str = "
[[row]]
quest=41
step=1
variant=0
npc=2
kills=[{templates=[4],count=2}]
rewards=[{kind='experience',count=56},{kind='money',count=18}]
[[row]]
quest=42
step=1
variant=0
npc=3
needs=[{kind='item',item=501,count=3,consume=true}]
rewards=[{kind='experience',count=54},{kind='money',count=17}]
";

const EVENTS: &str = "
format=1
[[event]]
id=1
[[event]]
id=2
do=[{op='menu',text='exit.story',choices=[{label='exit.contracts',event=3},{label='exit.scene',event=4}]}]
[[event]]
id=3
do=[{op='open',window='quests',arg=0}]
[[event]]
id=4
do=[{op='story_scene',scene=1,to='self'}]
";

const RULES: &str = r#"
return {
    regen = function() return {hp = 0, mp = 0} end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 2, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#;

const EXPERIENCE_RULE: &str = r#"
    experience = function(victim, total_damage, damage_list, parties)
        local awards = {}
        for index, member in ipairs(parties[1].members) do
            local bonus = if index == 1 then 0 else 160
            awards[index] = {player = member.id, amount = victim.template.experience + 45 * member.level + bonus}
        end
        return awards
    end,
"#;
