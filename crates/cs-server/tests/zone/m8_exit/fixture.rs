use std::collections::BTreeMap;

use cs_pack_core::Role;

use super::super::{BuiltRelease, ReleaseOverrides, build_synthetic_release};

pub(super) fn release() -> BuiltRelease {
    build(false)
}

pub(super) fn scripted_release() -> BuiltRelease {
    build(true)
}

pub(super) fn level_capacity_release() -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'items', 'level']",
            ),
            ("profile/items.toml", "[inventory]\ncapacity = 5000"),
            ("profile/level.toml", "max = 3"),
            (
                "tables/levels.toml",
                "[[row]]\nlevel = 1\nexperience = 10\n[[row]]\nlevel = 2\nexperience = 20",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 1\nkind = 'monster'\nnation = 2",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\nhp_max = 1\naggression = 'peaceful'",
            ),
            ("profile/rules/level_capacity.luau", LEVEL_CAPACITY_RULES),
        ]),
        ..Default::default()
    })
}

const LEVEL_CAPACITY_RULES: &str = r#"
return {
    carry_capacity = function(character) return 100 * character.level end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    experience = function(_, _, entries) return {{player = entries[1].id, amount = 20}} end,
}
"#;

fn build(scripted: bool) -> BuiltRelease {
    let mut overrides = ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'items', 'level']",
            ),
            (
                "profile/items.toml",
                "[inventory]\ncapacity = 5000\n[ground]\nbundle_max = 3\nlifetime = 3600\n[storage]\nopen_fee = 9\n[repair]\ndivisor = 3\n[shop]\nsell_divisor = 5",
            ),
            ("profile/level.toml", "max = 4"),
            ("tables/inventory_areas.toml", AREAS),
            (
                "tables/equipment_slots.toml",
                "[[row]]\nid = 0\nkey = 'right_hand'\nrole = 'right_hand'\nshown = true",
            ),
            ("tables/items.toml", ITEMS),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/shops.toml", "[[row]]\nid = 1"),
            ("tables/shop_items.toml", LISTINGS),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid = 1\nchoices = [{control='store', action='storage'}]\n[[row]]\nid = 2\nchoices = [{control='repair', action='repair'}]",
            ),
            ("tables/item_services.toml", SERVICE),
            ("tables/service_recipes.toml", RECIPE),
            (
                "tables/drop_tables.toml",
                "[[row]]\nid = 1\nrolls = 2\n[[row]]\nid = 2\nmode = 'one_of'",
            ),
            ("tables/drop_entries.toml", DROPS),
            ("tables/production.toml", PRODUCTION),
            ("zones/synthetic.cszsrv", ZONE),
        ]),
        asset_roles: [
            "tables/shops.cstbl",
            "tables/shop_items.cstbl",
            "tables/service_recipes.cstbl",
            "tables/drop_tables.cstbl",
            "tables/drop_entries.cstbl",
            "tables/production.cstbl",
        ]
        .into_iter()
        .map(|asset| (asset, Role::Server))
        .collect(),
        ..Default::default()
    };
    let npcs = format!("{NPCS}\n[[row]]\nid = 6\nkind = 'npc'\n");
    let combat = format!("{COMBAT}\n[[row]]\nid = 6\naggression = 'peaceful'\nshop = 2\n");
    if scripted {
        overrides.extra_files.extend([
            ("profile/rules/exit.luau", RULES),
            ("tables/inventory_areas.toml", RESTRICTED_AREAS),
            ("tables/npc_templates.toml", npcs.as_str()),
            ("tables/npc_combat.toml", combat.as_str()),
            ("tables/shops.toml", "[[row]]\nid = 1\n[[row]]\nid = 2"),
            ("tables/shop_items.toml", SPLIT_LISTINGS),
            (
                "tables/classes.toml",
                "[[row]]\nid = 1\nname = 'class.first'\n[[row]]\nid = 2\nname = 'class.second'",
            ),
            (
                "tables/creation_stats.toml",
                "[[row]]\nid = 1\nname = 'stats.strength'\nui_key = 'strength'\norder = 0",
            ),
            ("tables/creation.toml", CREATION),
            ("zones/synthetic.cszsrv", ZONE.rsplit_once("[[spawn]]").unwrap().0),
        ]);
    }
    build_synthetic_release(overrides)
}

const CREATION: &str = "
[[row]]
id = 1
race = 1
class = 1
base = [5]
points = 0
right_hand = 0
left_hand = 0
parts = []
[[row]]
id = 2
race = 1
class = 2
base = [8]
points = 0
right_hand = 0
left_hand = 0
parts = []
";

const SPLIT_LISTINGS: &str = "
[[row]]
shop = 1
item = 2001
page = 0
place = 0
price = 21
[[row]]
shop = 2
item = 1002
page = 0
place = 0
";

const RULES: &str = r#"
return {
    item_check_values = function(player, item) return {place_score = item.count} end,
    shop_tax = function(player, shop, tax)
        assert(player.class == 2 and player.base_stats.strength == 8)
        assert(tax.kind == "none" and tax.rate == 0)
        return shop.id * 5
    end,
    buy_price = function(player, item, listing, tax)
        return math.floor((listing.price or item.price) * (100 + tax) / 100) + 2
    end,
    sell_price = function(player, item, instance)
        assert(item.count == 2 and instance.count == 2)
        return 7
    end,
    repair_price = function(player, item, instance, percent)
        assert(item.durability == instance.durability and percent == 135)
        return item.durability_max - instance.durability
    end,
    storage_open = function(player) return {code = "ok", fee = 11} end,
    trade_allowed = function(a, b) return a.class == 2 and b.class == 1 end,
    carry_capacity = function(player) return 4230 end,
    wear_amount = function(event, player, item, amount)
        assert(event == "attack" and amount == 1)
        return 1
    end,
    hit_chance = function(a, b, action, rng)
        local roll = rng:int(1, 3)
        if roll == 1 then return "miss" end
        if roll == 2 then rng:real() end
        return "normal"
    end,
    damage = function(a, b, action, rng)
        local hit = action.grade ~= "miss"
        if hit then rng:real() end
        return {hp = hit and 1 or 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    service_outcome = function(service, recipe, inputs, player, rng)
        return {success = rng:int(1, 2) == rng:int(1, 2)}
    end,
    loot_owner = function(npc, total_damage, entries, parties)
        assert(npc.state == "dead" and total_damage == 1 and #parties == 0)
        return {kind = "character", id = entries[1].id}
    end,
    drop_rate = function(npc, owner) return 1 end,
    drop_money = function(npc, owner, rng) return rng:int(0, 2) end,
    produce_item = function(code, npc, owner, rng)
        if code == 7 and rng:int(1, 2) == 1 then return 5001 end
        if code == 7 then return 5002 end
        return nil
    end,
}
"#;

const RESTRICTED_AREAS: &str = "
[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 4
accept = 'check.place_score >= 1 & number != 5002'
place_accept = ['false', 'number = 1001']
[[row]]
id = 2
key = 'storage'
kind = 'storage'
size = 8
place_accept = ['false']
[[row]]
id = 3
key = 'pouch'
kind = 'extra'
size = 6
enabled_by = {area = 1, index = 1}
distinct = 'weight'
[[row]]
id = 4
key = 'overflow'
kind = 'extra'
size = 32
";

const AREAS: &str = "
[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 32
[[row]]
id = 2
key = 'storage'
kind = 'storage'
size = 8
";

const ITEMS: &str = "
[[row]]
id = 1001
name = 'items.spare_blade'
category = 'weapon'
slots = [0]
durability_max = 90
capacity = 2
weight = 14
[[row]]
id = 1002
name = 'items.blade'
category = 'weapon'
slots = [0]
model = 23
durability_max = 101
price = 147
weight = 19
[[row]]
id = 2001
name = 'items.rations'
stack_max = 8
price = 23
weight = 3
[[row]]
id = 3001
name = 'items.raw_crystal'
weight = 7
durability_max = 18
[[row]]
id = 3002
name = 'items.refined_crystal'
weight = 11
durability_max = 25
[[row]]
id = 3003
name = 'items.powder'
stack_max = 10
weight = 2
[[row]]
id = 4001
name = 'items.token'
weight = 6
[[row]]
id = 5001
name = 'items.claw'
stack_max = 3
weight = 4
[[row]]
id = 5002
name = 'items.feather'
stack_max = 12
weight = 1
";

const NPCS: &str = "
[[row]]
id = 1
kind = 'npc'
[[row]]
id = 2
kind = 'npc'
[[row]]
id = 3
kind = 'npc'
[[row]]
id = 4
kind = 'npc'
[[row]]
id = 5
kind = 'monster'
nation = 2
level = 4
";

const COMBAT: &str = "
[[row]]
id = 1
aggression = 'peaceful'
shop = 1
[[row]]
id = 2
aggression = 'peaceful'
menu = 2
repair_percent = 135
[[row]]
id = 3
aggression = 'peaceful'
menu = 1
[[row]]
id = 4
aggression = 'peaceful'
service = 1
[[row]]
id = 5
aggression = 'peaceful'
hp_max = 1
drop_table = 1
money_min = 0
money_max = 1
";

const LISTINGS: &str = "
[[row]]
shop = 1
item = 2001
page = 0
place = 0
price = 21
[[row]]
shop = 1
item = 1002
page = 0
place = 1
";

const SERVICE: &str = "
[[row]]
id = 1
key = 'refine'
inputs = [
  {role = 0, key = 'target', slots = 1, required = 1, accept = 'number = 3001'},
  {role = 1, key = 'powder', slots = 1, required = 1, accept = 'number = 3003', one_per_place = false, count = 2},
]
outcomes = [{id = 1, key = 'refined', animation = 'success'}, {id = 2, key = 'failed', animation = 'failure'}]
";

const RECIPE: &str = "
[[row]]
service = 1
id = 1
match = [{role = 0, condition = 'number = 3001'}, {role = 1, condition = 'true'}]
materials = [{item = 3003, count = 2}]
cost = 13
chance = 600000
success = {outcome = 1, target = 'change', change_to = 3002, consume = [1]}
failure = {outcome = 2, target = 'remove', consume = [1]}
";

const DROPS: &str = "
[[row]]
table = 1
index = 2
kind = 'table'
value = 2
chance = 450000
[[row]]
table = 1
index = 1
kind = 'produce'
value = 7
chance = 550000
count_min = 2
count_max = 8
[[row]]
table = 1
index = 3
kind = 'produce'
value = 8
chance = 700000
[[row]]
table = 2
index = 1
kind = 'item'
value = 0
chance = 2
[[row]]
table = 2
index = 2
kind = 'item'
value = 5002
chance = 5
count_min = 1
count_max = 3
";

const PRODUCTION: &str = "
[[row]]
code = 7
index = 1
item = 5001
weight = 3
level_min = 4
level_max = 4
nation = 1
[[row]]
code = 7
index = 2
item = 5002
weight = 2
[[row]]
code = 7
index = 3
item = 4001
weight = 999
level_min = 5
[[row]]
code = 7
index = 4
item = 4001
weight = 999
nation = 2
[[row]]
code = 8
index = 1
item = 4001
weight = 1
nation = 2
";

const ZONE: &str = "
format = 1
start = { position = [6.0, 0.0, 4.0], heading = 0.0 }
[[spawn]]
template = 1
position = [6.0, 0.0, 5.0]
heading = 0.0
[[spawn]]
template = 2
position = [7.0, 0.0, 4.0]
heading = 0.0
[[spawn]]
template = 3
area = {rect = [6.0, 5.0, 7.0, 6.0]}
[[spawn]]
template = 4
position = [5.0, 0.0, 4.0]
heading = 0.0
";
