use std::{collections::BTreeMap, env, path::PathBuf, str::FromStr};

use cs_storage::{CharacterState, NewCharacter, SqliteStorage, Storage};

use super::{A, B, WORLD};
use crate::{BuiltRelease, ReleaseOverrides, build_synthetic_release, zone_network::clans::seed_clan};

pub(super) const RIVAL: &str = "OtherClan";

pub(super) struct Scenario {
    pub seed: u64,
    pub zone: u16,
    pub nation: u8,
    pub level: Option<u16>,
    pub npc: Option<u32>,
    pub position: Option<[f32; 3]>,
    pub choice: Option<usize>,
    pub item: u32,
    pub letter_money: u64,
    pub postage_budget: u64,
    pub points: Option<i32>,
    pub clan: String,
    pub synthetic: bool,
}

impl Scenario {
    pub fn synthetic(npc: bool) -> Self {
        Self {
            seed: 111020,
            zone: 1,
            nation: 1,
            level: Some(6),
            npc: npc.then_some(7),
            position: None,
            choice: None,
            item: 501,
            letter_money: 19,
            postage_budget: 100,
            points: Some(80),
            clan: "ExitClan".into(),
            synthetic: true,
        }
    }

    pub fn external() -> Option<(PathBuf, Self)> {
        let root = env::var_os("CS_M11_EXIT_RELEASE")?;
        let position = var::<String>("XYZ").map(|text| {
            let values: Vec<f32> = text.split(',').map(|part| part.trim().parse().unwrap()).collect();
            let point: [f32; 3] = values.try_into().expect("CS_M11_EXIT_XYZ must be x,y,z");
            assert!(
                point.iter().all(|&axis| axis.is_finite()),
                "invalid CS_M11_EXIT_XYZ"
            );
            point
        });
        Some((
            root.into(),
            Self {
                seed: var("SEED").unwrap_or(111020),
                zone: var("ZONE").expect("CS_M11_EXIT_ZONE is required"),
                nation: var("NATION").unwrap_or(1),
                level: var("LEVEL"),
                npc: var("NPC"),
                position,
                choice: var("NPC_CHOICE"),
                item: var("ITEM").expect("CS_M11_EXIT_ITEM is required"),
                letter_money: var("LETTER_MONEY").unwrap_or(19),
                postage_budget: var("POSTAGE_BUDGET").unwrap_or(100),
                points: var("POINTS"),
                clan: var("CLAN").unwrap_or_else(|| "ExitClan".into()),
                synthetic: false,
            },
        ))
    }
}

fn var<T: FromStr>(suffix: &str) -> Option<T> {
    let key = format!("CS_M11_EXIT_{suffix}");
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

pub(super) fn release(npc: bool) -> BuiltRelease {
    let social = format!(
        r#"
[clans]
create_npc = {npc}
create_zones = [1]
action_zones = [1]
create_level = 4
create_cost = 31
points_counter = "national_points"
donate_min_counter = 12

[clans.symbol]
size = [8, 9]
pixel_format = "{}"
cost = 17

[mail.postage]
letter = 2
money = 3
item = 5

[rankings]
request_interval = 0
marks = [
    {{ ranking = 2, nation = 1, from = 2, to = 2, mark = 72 }},
    {{ ranking = 1, nation = 1, from = 1, to = 1, mark = 61 }},
]
"#,
        if npc { "a1r5g5b5" } else { "rgba8" }
    );
    let beginner_features = if npc { "['donate', 'symbol']" } else { "['donate']" };
    let donated_features = if npc { "['symbol']" } else { "[]" };
    let tiers = format!(
        "
[[row]]
id=1
features={beginner_features}
[[row]]
id=2
features=['donate']
[[row]]
id=3
features=['donate']
[[row]]
id=4
features=['donate', 'symbol']
[[row]]
id=5
features={donated_features}
"
    );
    let levels = (1..=6)
        .map(|level| format!("[[row]]\nlevel={level}\nexperience={}\n", level * 100))
        .collect::<String>();
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", &social)),
        asset_roles: BTreeMap::from([("profile/rules/m11_postage.luau", cs_pack_core::Role::Both)]),
        extra_files: BTreeMap::from([
            ("tables/clan_tiers.toml", tiers.as_str()),
            ("tables/levels.toml", levels.as_str()),
            ("tables/rankings.toml", RANKINGS),
            ("profile/rules/m11_exit.luau", RULES),
            (
                "profile/rules/m11_postage.luau",
                "return {mail_postage = function(_, money, item) return math.floor(money / 4) + (if item then 7 else 0) end}",
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=501\nname='exit.item'\nweight=0\nstack_max=99",
            ),
            (
                "tables/stats.toml",
                "[[row]]\nid=31\nkey='national_points'\n[[row]]\nid=32\nkey='national_points_month'",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=7\nkind='npc'\nnation=1\nrun_speed=0.0",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=7\naggression='peaceful'\nsearch_range=0.0\ntalk='auto'\nmenu=1",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='clan_create',action='clan_create'}]",
            ),
            (
                "zones/synthetic.cszsrv",
                "format=1\nstart={position=[4.0,0.0,4.0],heading=0.0}\n[[spawn]]\ntemplate=7\nposition=[4.0,0.0,4.0]\nheading=0.0",
            ),
        ]),
        ..Default::default()
    })
}

const RULES: &str = r#"
return {
    clan_donation = function(character, clan, amount)
        return {take = amount - 1, add = amount * 2 + clan.members}
    end,
    clan_grade = function(clan)
        return if clan.ranking == 1 then 2 elseif clan.ranking == 2 then 3 else 5
    end,
    clan_tier = function(clan)
        return if clan.grade == 2 then 2 elseif clan.grade == 3 then 3 elseif clan.points > 0 then 5 else 1
    end,
}
"#;

const RANKINGS: &str = r#"
[[row]]
id = 1
subject = "clan"
score = "points"
partition = "nation"
every = 300
sets_clan_ranking = true

[[row]]
id = 2
subject = "clan"
score = "members"
at_midnight = true
sets_clan_ranking = true

[[row]]
id = 3
subject = "character"
score = "counter.national_points"
min_score = 1
every = 300
"#;

pub(super) fn add_rival(db: &SqliteStorage) {
    // The older clan id wins the tie when A and B reach two members.
    let password = cs_storage::password::hash(
        crate::login_network::PASSWORD,
        &cs_storage::password::PasswordHashConfig::default(),
    )
    .unwrap();
    let members = [A, B].map(|name| {
        let name = format!("Rival{name}");
        let account = db.create_account(&name, &password).unwrap();
        db.create_character(&NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name,
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                level: 1,
                ..Default::default()
            },
        })
        .unwrap()
        .id
    });
    seed_clan(db, &members, RIVAL);
}
