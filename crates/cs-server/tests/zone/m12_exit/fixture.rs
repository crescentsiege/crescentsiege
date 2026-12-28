use super::*;
use crate::zone_network::war::scripted::fixture::{HOMES, RANKING};

const WAR: &str = r#"
commander_duty = 3

[[war]]
id = 7
kind = "nation"
name = "exit.war"
zones = [2]
nations = [1, 2]
commanders = 1
hostility = 2
victory = ["fewer_dead"]
reward_min_seconds = 3
timer = { kind = 1, slot = 0 }
notices = { opened = "exit.opened", commanders = "exit.commanders", commander_killed = "exit.fallen", closing = "exit.closing", banish = "exit.banish", won = "exit.won", lost = "exit.lost", ruler_elected = "exit.elected", royal_order = "exit.order" }

[[war]]
id = 8
kind = "siege"
name = "exit.siege"
max_minutes = 10
zones = [2]
nations = [1, 2]
hostility = 3
closing = [{ at = 0, action = "decide" }, { at = 1, action = "banish" }, { at = 2, action = "end" }]

[[castle]]
id = 1
name = "exit.castle"
war = 8
objective = 0
towns = [[3]]
fee = 30
fee_step = 10
challengers = 1

[board]
sections = [{ section = 0, source = "war_heroes:7", rows = 2 }, { section = 1, source = "war_kills:7", rows = 3 }]

[ruler]
title = 9
senator_ranking = 1
vote_min_level = 3
tax_max = 10
fund_share = 10

[duel]
zones = [1]
arenas = [4]
areas = [[4,4,4.25,4.25], [5,4,5.25,4.25]]
same_zone = true
hostility = 4
"#;

const SERVICES: &str = r#"
format=1
start={position=[4,0,4],heading=0}
[[spawn]]
template=1
position=[5,0,4]
[[spawn]]
template=2
position=[5,0,5]
[[spawn]]
template=3
position=[4,0,5]
"#;

const MONUMENT: &str = r#"
format=1
start={position=[4,0,4],heading=0}
[[spawn]]
template=4
position=[5,0,4]
war=8
objective=10
"#;

const RULES: &str = r#"
return {
    derive_stats = function()
        return {hp_max=100, mp_max=50, attack_interval=0.25, attack_reach=3,
                values={attack=10, defence=4}}
    end,
    hit_chance = function() return "normal" end,
    damage = function()
        return {hp=1000, mp=0, attacker_hp=0, attacker_mp=0, stun=0}
    end,
    kill_points = function(ctx)
        local amount = ctx.party and 15 or 10
        return {{player=ctx.killer.character_id, amount=amount},
                {player=ctx.victim.character_id, amount=-5}}
    end,
    kill_money = function(ctx)
        return {{player=ctx.killer.character_id, amount=7},
                {player=ctx.victim.character_id, amount=-3}}
    end,
    war_reward = function(war, character, outcome, decided_by, tally)
        assert(war.id == 7 and decided_by == "fewer_dead" and tally.seconds >= 3)
        assert(character.zone == (character.nation == 1 and 1 or 3))
        if outcome == "won" then return {points=11, money=1000, items={}} end
        return {points=2, money=100, items={}}
    end,
    siege_assault = function() return true end,
    shop_tax = function(_, _, tax)
        if tax.kind == "castle" then return tax.rate - 1 end
        return tax.rate
    end,
}
"#;

pub(super) fn synthetic() -> BuiltRelease {
    release(WAR, false)
}

/// As [`synthetic`], with duels that only move (`duel.mode = move`, Q-2490). The duel zone 4 has
/// its own zone asset: its middle (area 31, around both `duel.areas`) is a safe area, and its ring
/// (area 32, about (12, 4)) lets everyone strike everyone (`hostility_areas`).
pub(super) fn synthetic_move() -> BuiltRelease {
    let war = WAR.replace(
        "same_zone = true\nhostility = 4\n",
        "same_zone = true\nmode = \"move\"\n",
    );
    assert_ne!(war, WAR, "the duel section moved");
    release(&war, true)
}

fn duel_zone() -> Vec<u8> {
    use cs_formats::zone::{Area, AreaAction, AreaShape, Rect};
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    let area = |code, shape| Area {
        code,
        shape,
        action: AreaAction::None,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    };
    zone.areas = vec![
        area(
            31,
            AreaShape::Rectangle(Rect {
                min: [3.0, 3.0],
                max: [6.0, 5.0],
            }),
        ),
        area(
            32,
            AreaShape::Circle {
                center: [12.0, 4.0],
                radius: 1.5,
            },
        ),
    ];
    zone.to_bytes().unwrap()
}

fn release(war: &str, moving: bool) -> BuiltRelease {
    let homes = HOMES.replace("20, 4, 20, 4", "20, 4, 21, 5");
    let zones = zone_rows().replacen("id = 1", "id = 1\nhome_nation = 1\ntax_nation = 1", 1)
        + r#"
[[row]]
id = 3
home_nation = 2
tax_castle = 1
tax_town = 0
name = "zone.synthetic.name"
label = "zone.synthetic.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/town.cszsrv"
[[row]]
id = 4
name = "zone.synthetic.name"
label = "zone.synthetic.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/duel.cszsrv"
"#;
    let zones = if moving {
        // The last row is the duel zone's.
        let (head, duel) = zones.rsplit_once("[[row]]").unwrap();
        format!(
            "{head}[[row]]{}",
            duel.replace("zones/synthetic.cszone", "zones/duel.cszone")
        )
    } else {
        zones
    };
    let mut extra_files = BTreeMap::from([
        (
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','war','npc','items']",
        ),
        ("profile/war.toml", war),
        ("profile/npc.toml", "corpse_time = 0.0"),
        (
            "profile/items.toml",
            "[inventory]\nmoney_max=100000\n[npc]\nwindow_range=5",
        ),
        ("profile/rules/exit.luau", RULES),
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/nation_homes.toml", homes.as_str()),
        // The names of the creation tables below (GST-110).
        ("strings/en/exit.toml", "'exit.one' = 'One'\n'exit.two' = 'Two'\n"),
        (
            "tables/nations.toml",
            "[[row]]\nid=1\nname='exit.one'\n[[row]]\nid=2\nname='exit.two'",
        ),
        (
            "tables/hostility.toml",
            "[[row]]\nid=2\nplayers='other_nation'\n[[row]]\nid=3\nplayers='not_alliance'\n[[row]]\nid=4\nplayers='all'\nnpcs='never'",
        ),
        (
            "tables/timer_kinds.toml",
            "[[row]]\nid=1\nformat='minutes_seconds'",
        ),
        (
            "tables/clan_duties.toml",
            "[[row]]\nid=1\nchief=true\n[[row]]\nid=2\n[[row]]\nid=3\nexternal=true",
        ),
        ("tables/rankings.toml", RANKING),
        (
            "tables/levels.toml",
            "[[row]]\nlevel=1\nexperience=10\n[[row]]\nlevel=2\nexperience=20",
        ),
        (
            "tables/npc_templates.csv",
            "id,kind,nation,attackable\n1,npc,0,false\n2,npc,0,false\n3,npc,0,false\n4,monster,2,true\n5,npc,0,false\n",
        ),
        (
            "tables/npc_combat.csv",
            "id,hp_max,aggression,menu,feature,shop\n1,10,peaceful,1,board,\n2,10,peaceful,,treasury,\n3,10,peaceful,,,1\n4,20,peaceful,,,\n5,10,peaceful,,arenas,\n",
        ),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='board',action='board'},{control='election',action='election'},{control='guard',action='castle_guard',arg=1},{control='more',action='menu',arg=2}]\n[[row]]\nid=2\nchoices=[{control='admin',action='castle_admin',arg=1}]",
        ),
        (
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,link,nation\n1,8,0,monument,2,10,2",
        ),
        (
            "tables/items.toml",
            "[[row]]\nid=2001\nname='exit.supply'\ncategory='other'\nstack_max=100",
        ),
        (
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
        ),
        ("tables/shops.toml", "[[row]]\nid=1"),
        (
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
        ),
        ("zones/synthetic.cszsrv", SERVICES),
        ("zones/town.cszsrv", SERVICES),
        ("zones/synthetic-second.cszsrv", MONUMENT),
        (
            "zones/duel.cszsrv",
            "format=1\nstart={position=[4,0,4],heading=0}",
        ),
    ]);
    let mut extra_assets = BTreeMap::new();
    if moving {
        extra_files.insert(
            "tables/hostility_areas.toml",
            "[[row]]\ncode=31\nplayers='never'\nnpcs='never'\n[[row]]\ncode=32\nplayers='all'\nnpcs='never'",
        );
        extra_assets.insert("zones/duel.cszone", (AssetKind::Zone, Role::Both, duel_zone()));
    }
    build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(zones),
        extra_files,
        extra_assets,
        ..Default::default()
    })
}
