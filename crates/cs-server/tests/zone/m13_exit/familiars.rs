use cs_profile::items::condition::{Condition, Context, FieldKind, Value as Field};
use cs_script::Value as Script;
use cs_server::data::skills::Aim;

use super::*;
use crate::m8_exit::rules::Rules;

const TEST: &str = "T-FMS-12";
const ATTEMPTS: u16 = 20;
const LOOT_RULE: &str = "familiar_loot_wanted";
const EXPERIENCE_RULE: &str = "familiar_experience";
const KILL_EXPERIENCE_RULE: &str = "experience";

struct Setup {
    zone: ZoneId,
    keeper: u32,
    spawn_keeper: bool,
    service: u16,
    recipe: u32,
    egg: u32,
    hatch_outcome: u8,
    hatch_cost: u64,
    materials: Vec<(u32, u32)>,
    familiar: Kind,
    harness: u32,
    worn: Pos,
    area: u8,
    feed: u32,
    feed_gain: u16,
    supply: u32,
    supply_place: u16,
    supply_count: u32,
    summon: Cast,
    dismiss: Cast,
    guard: Kind,
    call_guard: Cast,
    duration: u32,
    level: u16,
    monster: u32,
    loot_item: Option<u32>,
    start_satiety: u16,
    inputs: Inputs,
}

struct Kind {
    id: u16,
    template: u32,
    stances: Vec<Stance>,
}

struct Cast {
    id: u32,
    aim: Aim,
    required: u16,
    item: Option<(u32, u32)>,
    required_item: Option<u32>,
}

fn key<'a>(value: &Cell<'a>, name: &str) -> Option<Cell<'a>> {
    value
        .record_fields()?
        .find_map(|(field, value)| (field == name).then(|| value.clone()))
}

fn uint(value: Option<Cell<'_>>) -> Option<u64> {
    match value {
        Some(Cell::UInt(value)) => Some(value),
        _ => None,
    }
}

fn text(value: Option<Cell<'_>>) -> Option<&str> {
    match value {
        Some(Cell::Str(value) | Cell::Enum { name: value, .. }) => Some(value),
        _ => None,
    }
}

fn list(value: Option<Cell<'_>>) -> Vec<Cell<'_>> {
    match value {
        Some(Cell::List(values)) => values,
        _ => Vec::new(),
    }
}

fn stance(name: &str) -> Option<Stance> {
    Some(match name {
        "assist" => Stance::Assist,
        "protect" => Stance::Protect,
        "loot" => Stance::Loot,
        "hide" => Stance::Hide,
        "guard" => Stance::Guard,
        "hold" => Stance::Hold,
        "watch" => Stance::Watch,
        "rest" => Stance::Rest,
        "formation" => Stance::Formation,
        _ => return None,
    })
}

fn stances(value: &str) -> Vec<Stance> {
    value
        .split(',')
        .map(|value| stance(value).expect("invalid scenario stance"))
        .collect()
}

fn kind(content: &ContentBundle, kind: u32) -> Option<Kind> {
    let row = content.tables.get("companion_kinds")?.get(kind)?;
    Some(Kind {
        id: kind.try_into().ok()?,
        template: id(row, "template")?,
        stances: list(row.get("stances"))
            .into_iter()
            .filter_map(|value| stance(text(Some(value))?))
            .collect(),
    })
}

struct Item<'a> {
    row: RowRef<'a>,
    count: u32,
}

impl Context for Item<'_> {
    fn value(&self, field: &str) -> Option<Field<'_>> {
        let value = match field {
            "number" | "base" => self.row.get("id")?,
            "count" => return Some(Field::Int(self.count.into())),
            "variant" | "state" => return Some(Field::Int(0)),
            "durability" => self.row.get("durability")?,
            _ => self.row.get(field)?,
        };
        Field::from_column(value)
    }
}

fn accepts(predicate: &str, item: RowRef<'_>, count: u32) -> bool {
    let item = Item { row: item, count };
    Condition::parse(predicate, |field| {
        if field == "flags" {
            return Some(FieldKind::Flags);
        }
        // As the server's parse_condition: a name is a field only if the item has it, so `familiar = egg` compares
        // against the literal `egg` rather than an absent field named `egg`.
        let known = matches!(
            field,
            "number" | "base" | "count" | "variant" | "state" | "durability"
        ) || item.row.table().schema().column(field).is_some();
        if !known {
            return None;
        }
        Some(match item.value(field) {
            Some(Field::Int(_) | Field::Float(_)) => FieldKind::Number,
            Some(Field::Name(_)) => FieldKind::Name,
            Some(Field::Bool(_)) => FieldKind::Bool,
            Some(Field::List(_)) => FieldKind::List,
            _ => FieldKind::Value,
        })
    })
    .is_ok_and(|condition| condition.evaluate(&item))
}

fn menu_service(content: &ContentBundle, menu: u16, service: u16, seen: &mut BTreeSet<u16>) -> Option<u8> {
    if !seen.insert(menu) {
        return None;
    }
    let menu = content.tables.get("npc_menus")?.get(u32::from(menu))?;
    list(menu.get("choices"))
        .iter()
        .enumerate()
        .find_map(|(index, choice)| {
            if key(choice, "shown") != Some(Cell::Bool(true))
                || key(choice, "enabled") != Some(Cell::Bool(true))
            {
                return None;
            }
            let arg = uint(key(choice, "arg"))?.try_into().ok()?;
            let reaches = match text(key(choice, "action"))? {
                "service" => arg == service,
                "menu" => menu_service(content, arg, service, seen).is_some(),
                _ => false,
            };
            reaches.then(|| index.try_into().unwrap())
        })
}

fn keeper_recipe<'a>(
    content: &'a ContentBundle,
    keeper: u32,
    recipes: &[(u16, RowRef<'a>)],
) -> Option<(u16, RowRef<'a>, &'static str)> {
    let template = content.tables.get("npc_templates")?.get(keeper)?;
    let combat = content.tables.get("npc_combat")?.get(keeper)?;
    if text(template.get("kind")) != Some("npc") || text(combat.get("talk")) != Some("auto") {
        return None;
    }
    // Match the interaction order for automatic NPCs.
    if let Some(menu) = id(combat, "menu") {
        let menu = menu.try_into().ok()?;
        return recipes.iter().find_map(|&(service, recipe)| {
            menu_service(content, menu, service, &mut BTreeSet::new())?;
            Some((service, recipe, "menu"))
        });
    }
    if text(combat.get("feature")) == Some("board") || id(combat, "shop").is_some() {
        return None;
    }
    let service = id(combat, "service")?.try_into().ok()?;
    recipes
        .iter()
        .find_map(|&(candidate, recipe)| (candidate == service).then_some((service, recipe, "direct")))
}

fn hatch_egg(content: &ContentBundle, service: u16, recipe: RowRef<'_>) -> Option<(u32, Kind, u32)> {
    let service = content.tables.get("item_services")?.get(u32::from(service))?;
    let target = list(service.get("inputs"))
        .into_iter()
        .find(|input| uint(key(input, "role")) == Some(0))?;
    let accept = text(key(&target, "accept"))?;
    let condition = list(recipe.get("match"))
        .iter()
        .find(|entry| uint(key(entry, "role")) == Some(0))
        .and_then(|entry| text(key(entry, "condition")));
    let kinds = content.tables.get("companion_kinds")?;
    // Item rows are in numerical ID order.
    rows(content, "items").find_map(|row| {
        if text(row.get("familiar")) != Some("egg") {
            return None;
        }
        let kind_id = id(row, "familiar_kind")?;
        let harness = id(kinds.get(kind_id)?, "item")?;
        if !accepts(accept, row, 1) || condition.is_some_and(|condition| !accepts(condition, row, 1)) {
            return None;
        }
        Some((id(row, "id")?, kind(content, kind_id)?, harness))
    })
}

fn cast(
    content: &ContentBundle,
    suffix: &str,
    inputs: Inputs,
    effect_kind: &str,
    action: Option<&str>,
) -> Option<(Cast, Option<u32>, u32)> {
    let chosen: Option<u32> = inputs.get(suffix);
    let effects = &content.server_data.skills.effects.as_ref()?;
    let skill = content.server_data.skills.skills.as_ref()?.iter().find(|skill| {
        chosen.is_none_or(|chosen| skill.id == chosen)
            && effects.for_skill(skill.id).any(|effect| {
                text(effect.columns().get("kind")) == Some(effect_kind)
                    && action
                        .is_none_or(|action| text(effect.columns().get("familiar_action")) == Some(action))
            })
    })?;
    let effect = effects.for_skill(skill.id).find(|effect| {
        text(effect.columns().get("kind")) == Some(effect_kind)
            && action.is_none_or(|action| text(effect.columns().get("familiar_action")) == Some(action))
    })?;
    Some((
        Cast {
            id: skill.id,
            aim: skill.aim,
            required: skill.required,
            item: id(skill.columns(), "item")
                .map(|item| (item, id(skill.columns(), "item_count").unwrap_or(1).max(1))),
            required_item: id(skill.columns(), "require_item"),
        },
        id(effect.columns(), "companion"),
        effect.duration.ceil() as u32,
    ))
}

fn prepare(
    content: &ContentBundle,
    nation: u8,
    inputs: Inputs,
    overlay: &mut Overlay,
) -> Result<Setup, String> {
    let worn_slot = content
        .profile
        .int("familiars.slot")
        .ok_or("no familiar equipment slot")?;
    let worn_area = rows(content, "inventory_areas")
        .find(|row| text(row.get("kind")) == Some("worn"))
        .and_then(|row| id(row, "id"))
        .unwrap_or(0);
    let area = rows(content, "inventory_areas")
        .find(|row| text(row.get("kind")) == Some("companion"))
        .and_then(|row| id(row, "id"))
        .ok_or("no companion inventory area")?;
    let allowed_zones = content.profile.list("familiars.zones").unwrap_or_default();
    let chosen_keeper = inputs.get::<u32>("KEEPER");
    let chosen_service = inputs.get::<u16>("SERVICE");
    let chosen_recipe = inputs.get::<u32>("RECIPE");
    let recipes: Vec<_> = rows(content, "service_recipes")
        .filter_map(|recipe| {
            let service = id(recipe, "service")?.try_into().ok()?;
            if chosen_service.is_some_and(|chosen| service != chosen)
                || chosen_recipe.is_some_and(|chosen| id(recipe, "id") != Some(chosen))
                || text(key(&recipe.get("success")?, "familiar")) != Some("hatch")
            {
                return None;
            }
            Some((service, recipe))
        })
        .collect();
    let matching_keeper = |keeper| {
        if chosen_keeper.is_some_and(|chosen| keeper != chosen) {
            return None;
        }
        Some((keeper, keeper_recipe(content, keeper, &recipes)?))
    };
    let mut zones = inputs.zone(content, nation).filter(|zone| {
        allowed_zones.is_empty() || allowed_zones.contains(&cs_profile::ProfileValue::Int((*zone).into()))
    });
    let first_zone = zones.next();
    let placed = first_zone.into_iter().chain(zones).find_map(|zone| {
        content.hosted_zones[&zone]
            .data
            .spawns
            .iter()
            .find_map(|spawn| matching_keeper(spawn.template))
            .map(|keeper| (zone, keeper))
    });
    let (zone, (keeper, (service, recipe, binding)), spawn_keeper) = if let Some((zone, keeper)) = placed {
        (zone, keeper, false)
    } else {
        // Table rows are in key order and hosted zones are in zone ID order.
        let keeper = rows(content, "npc_templates")
            .filter_map(|row| id(row, "id"))
            .find_map(matching_keeper)
            .ok_or_else(|| {
                let mut reason = String::from("no NPC template opens an item service with a hatch recipe");
                for (kind, filter) in [
                    ("NPC template", chosen_keeper),
                    ("item service", chosen_service.map(u32::from)),
                    ("hatch recipe", chosen_recipe),
                ] {
                    if let Some(filter) = filter {
                        reason.push_str(&format!(", {kind} ID {filter}"));
                    }
                }
                reason
            })?;
        let zone = first_zone.expect("T-FMS-12 has no entry zone allowed by familiars.zones");
        (zone, keeper, true)
    };
    let recipe_id = id(recipe, "id").unwrap();
    let (egg, familiar, harness) = hatch_egg(content, service, recipe).ok_or_else(|| {
        format!("service ID {service} recipe ID {recipe_id} accepts no egg with an item-bearing kind")
    })?;
    inputs.check("EGG", egg);
    let placement = if spawn_keeper { "gm_spawn" } else { "placed" };
    println!(
        "{TEST} keeper_path={placement} binding={binding} zone={zone} keeper={keeper} service={service} recipe={recipe_id} egg={egg}"
    );
    let hatch_outcome = uint(key(&recipe.get("success").unwrap(), "outcome"))
        .unwrap()
        .try_into()
        .unwrap();
    let hatch_cost = number(recipe, "cost").unwrap();
    let materials = list(recipe.get("materials"))
        .iter()
        .map(|record| {
            (
                uint(key(record, "item")).unwrap().try_into().unwrap(),
                uint(key(record, "count")).unwrap().try_into().unwrap(),
            )
        })
        .collect();
    let (summon, _, _) =
        cast(content, "SUMMON", inputs, "familiar", Some("summon")).ok_or("no familiar summon skill")?;
    let (dismiss, _, _) =
        cast(content, "DISMISS", inputs, "familiar", Some("dismiss")).ok_or("no familiar dismissal skill")?;
    let (call_guard, guard, duration) =
        cast(content, "GUARD_SKILL", inputs, "summon", None).ok_or("no guard summon skill")?;
    let guard = guard
        .and_then(|guard| kind(content, guard))
        .ok_or("no guard kind for the summon skill")?;
    if guard
        .stances
        .iter()
        .all(|stance| matches!(stance, Stance::Hide | Stance::Rest))
    {
        return Err("the guard kind has no stance for a directed attack".into());
    }
    let level = summon
        .required
        .max(dismiss.required)
        .max(call_guard.required)
        .max(1);
    let chosen_feed = inputs.get::<u32>("FEED");
    let (feed, food) = rows(content, "items")
        .filter_map(|row| Some((id(row, "id")?, id(row, "familiar_food")?)))
        .find(|&(id, food)| food > 0 && chosen_feed.is_none_or(|chosen| chosen == id))
        .ok_or("no familiar food")?;
    let predicate = content.profile.str("familiars.loot_supply").unwrap_or_default();
    let supply_count = content
        .profile
        .int("familiars.loot_consumes")
        .unwrap_or_default()
        .max(1) as u32;
    let chosen_supply = inputs.get::<u32>("PANNIER");
    let companion_places = content.tables["inventory_areas"].get(area).unwrap();
    let area_accept = text(companion_places.get("accept")).unwrap_or_default();
    // FMS-090: place i also needs `place_accept` entry i when present; places past the list take any accepted item.
    let place_accept: Vec<String> = list(companion_places.get("place_accept"))
        .into_iter()
        .map(|value| text(Some(value)).unwrap_or_default().to_owned())
        .collect();
    let places = id(companion_places, "size").unwrap_or(1).max(1);
    let (supply, supply_place) = rows(content, "items")
        .filter(|row| id(*row, "stack_max").unwrap_or(1) >= supply_count)
        .find_map(|row| {
            let item = id(row, "id")?;
            if !(chosen_supply.is_none_or(|chosen| chosen == item)
                && (predicate.is_empty() || accepts(predicate, row, supply_count))
                && (area_accept.is_empty() || accepts(area_accept, row, supply_count)))
            {
                return None;
            }
            let place = (0..places).find(|&index| {
                place_accept
                    .get(index as usize)
                    .is_none_or(|condition| condition.is_empty() || accepts(condition, row, supply_count))
            })?;
            Some((item, u16::try_from(place).ok()?))
        })
        .ok_or("no item meets the familiar loot supply and placement conditions")?;
    let chosen_monster = inputs.get::<u32>("MONSTER");
    let loot_item = inputs.get::<u32>("LOOT_ITEM");
    let mut qualifying_tables = BTreeMap::new();
    for row in rows(content, "drop_entries") {
        if let (Some(table), Some(chance @ 500_000..)) = (id(row, "table"), id(row, "chance"))
            && loot_item
                .is_none_or(|item| text(row.get("kind")) == Some("item") && id(row, "value") == Some(item))
        {
            qualifying_tables.entry(table).or_insert(chance);
        }
    }
    let (monster, chance) = rows(content, "npc_templates")
        .filter(|row| text(row.get("kind")) == Some("monster"))
        .find_map(|row| {
            let monster = id(row, "id")?;
            if chosen_monster.is_some_and(|chosen| chosen != monster) {
                return None;
            }
            let npc = content.tables.get("npc_combat")?.get(monster)?;
            let drop_table = id(npc, "drop_table")?;
            Some((monster, *qualifying_tables.get(&drop_table)?))
        })
        .ok_or_else(|| match (chosen_monster, loot_item) {
            (Some(monster), Some(item)) => {
                format!("monster ID {monster} has no qualifying drop for item ID {item}")
            }
            (Some(monster), None) => format!("monster ID {monster} has no qualifying drop entry"),
            (None, Some(item)) => format!("no monster has a qualifying drop for item ID {item}"),
            (None, None) => "no monster has a qualifying drop entry".into(),
        })?;
    if predicate.is_empty() {
        overlay.values(
            content,
            "companions",
            PackRole::Both,
            &[(
                "familiars.loot_supply",
                toml::Value::String(format!("number = {supply}")),
            )],
        );
    }
    let start_satiety = content
        .profile
        .int("familiars.satiety_start")
        .unwrap()
        .try_into()
        .unwrap();
    for (suffix, value) in [
        ("HARNESS", harness),
        ("WORN_SLOT", worn_slot.try_into().unwrap()),
        ("FAMILIAR_KIND", familiar.id.into()),
        ("FAMILIAR_TEMPLATE", familiar.template),
        ("COMPANION_AREA", area),
        ("LOOT_CHANCE", chance),
        ("GUARD_KIND", guard.id.into()),
        ("GUARD_TEMPLATE", guard.template),
        ("GUARD_DURATION_S", duration),
        ("START_SATIETY", u32::from(start_satiety)),
        ("FEED_GAIN", food),
    ] {
        inputs.check(suffix, value);
    }
    inputs.check("HATCH_COPPER", hatch_cost);
    if let Some(expected) = inputs.get::<String>("GUARD_STANCES") {
        assert!(
            stances(&expected) == guard.stances,
            "unexpected guard stance cycle"
        );
    }
    let level = inputs
        .get("LEVEL")
        .inspect(|&configured| assert!(configured >= level))
        .unwrap_or(level);
    println!(
        "{TEST} familiar={} harness={harness} feed={feed} supply={supply} supply_place={supply_place} summon={} dismiss={} guard={} guard_skill={} monster={monster} loot_item_filter={loot_item:?}",
        familiar.id, summon.id, dismiss.id, guard.id, call_guard.id,
    );
    Ok(Setup {
        zone,
        keeper,
        spawn_keeper,
        service,
        recipe: recipe_id,
        egg,
        hatch_outcome,
        hatch_cost,
        materials,
        familiar,
        harness,
        worn: Pos {
            area: worn_area.try_into().unwrap(),
            index: worn_slot.try_into().unwrap(),
        },
        area: area.try_into().unwrap(),
        feed,
        feed_gain: food.try_into().unwrap(),
        supply,
        supply_place,
        supply_count,
        summon,
        dismiss,
        guard,
        call_guard,
        duration,
        level,
        monster,
        loot_item,
        start_satiety,
        inputs,
    })
}

fn synthetic(place_keeper: bool, binding: &str) -> BuiltRelease {
    let profile = "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'companions_world', 'level']";
    let combat = format!(
        "[[row]]\nid=1\n{binding}=1\naggression='peaceful'\n[[row]]\nid=2\nhp_max=1\nexperience=20\ndrop_table=1\nmoney_min=7\nmoney_max=7\naggression='peaceful'\n[[row]]\nid=3\n{binding}=1\naggression='peaceful'"
    );
    let items = "
[[row]]
id=599
name='item.hound_egg'
familiar='egg'
familiar_kind=2
[[row]]
id=600
name='item.hare'
slots=[1]
familiar='familiar'
familiar_kind=1
[[row]]
id=601
name='item.hound'
slots=[1]
familiar='familiar'
familiar_kind=2
[[row]]
id=602
name='item.hare_egg'
familiar='egg'
familiar_kind=1
[[row]]
id=603
name='item.feed'
stack_max=10
familiar_food=50
[[row]]
id=604
name='item.supply'
stack_max=10
[[row]]
id=605
name='item.charm'
category='accessory'
attack=3
";
    let service = "
[[row]]
id=1
key='caretaker'
text='optional'
inputs=[{role=0, key='egg', slots=1, required=1, accept='number in [599, 602]'}]
outcomes=[{id=1, key='hatched', animation='success'}, {id=2, key='no_change', animation='failure'}]
";
    // The lower egg is accepted only by the later recipe.
    let recipes: String = [(1, 602), (2, 599)]
        .into_iter()
        .map(|(recipe, egg)| {
            format!(
                "
[[row]]
service=1
id={recipe}
text='required'
match=[{{role=0, condition='number = {egg}'}}]
materials=[]
cost=0
chance=1000000
success={{outcome=1, target='keep', consume=[], familiar='hatch'}}
failure={{outcome=2, target='keep', consume=[]}}
"
            )
        })
        .collect();
    let direct_rules = if binding == "service" {
        ",
        familiar_loot_wanted=function(owner, item) return item.id == 604 end,
        skill_timing=function() return {cast_time=0.25,cooldown=0} end"
    } else {
        ""
    };
    let rules = format!(
        "return {{ hit_chance=function() return 'normal' end, damage=function() return {{hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0}} end {direct_rules} }}"
    );
    let level = if binding == "service" {
        "experience_mode='per_level'"
    } else {
        "experience_mode='cumulative'"
    };
    let drop_entries = if binding == "service" {
        "[[row]]\ntable=1\nindex=0\nkind='produce'\nvalue=1\nchance=1000000\n[[row]]\ntable=1\nindex=1\nkind='produce'\nvalue=2\nchance=1000000"
    } else {
        "[[row]]\ntable=1\nindex=0\nkind='item'\nvalue=604\nchance=1000000\n[[row]]\ntable=1\nindex=1\nkind='item'\nvalue=605\nchance=1000000"
    };
    let mut zone = "format=1\nstart={position=[12.0,0.0,12.0],heading=0.0}".to_owned();
    if place_keeper {
        zone.push_str("\n[[spawn]]\ntemplate=3\nposition=[12.0,0.0,12.0]");
    }
    super::super::familiars::release_with(
        BTreeMap::from([
            ("profile/profile.toml", profile),
            ("profile/companions.toml", "[familiars]\nslot=1"),
            ("profile/level.toml", level),
            (
                "tables/levels.toml",
                "[[row]]\nlevel=1\nexperience=10\n[[row]]\nlevel=2\nexperience=100",
            ),
            (
                "profile/world/companions.toml",
                "[familiars]\nexperience_percent=10\nloot_interval=0.2",
            ),
            ("profile/rules/exit_familiar.luau", rules.as_str()),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=1\nkind='npc'\nnation=1\n[[row]]\nid=2\nkind='monster'\nnation=2\n[[row]]\nid=3\nkind='npc'\nnation=1",
            ),
            ("tables/npc_combat.toml", combat.as_str()),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='hatch',action='service',arg=1}]",
            ),
            ("tables/drop_tables.toml", "[[row]]\nid=1"),
            ("tables/drop_entries.toml", drop_entries),
            (
                "tables/production.toml",
                "[[row]]\ncode=1\nindex=0\nitem=604\nweight=1\n[[row]]\ncode=2\nindex=0\nitem=605\nweight=1",
            ),
            ("tables/items.toml", items),
            ("tables/item_services.toml", service),
            ("tables/service_recipes.toml", recipes.as_str()),
            ("zones/synthetic.cszsrv", zone.as_str()),
        ]),
        None,
    )
}

async fn service(realm: &Realm, a: &mut Peer, keeper: EntityId, service: u16) {
    a.bot.interact(keeper).unwrap();
    loop {
        let next = a
            .receive(realm, "hatch service", |msg| match msg {
                ServerMessage::ServiceOpen(open) => {
                    assert_eq!((open.npc, open.service), (keeper, service));
                    Some(None)
                }
                ServerMessage::NpcQuestList(_) => Some(Some((0, 0))),
                ServerMessage::NpcMenu(menu) => {
                    let choice =
                        menu_service(realm.server.content(), menu.menu, service, &mut BTreeSet::new())
                            .expect("keeper's menu does not reach the hatch service");
                    Some(Some((menu.menu, choice)))
                }
                _ => None,
            })
            .await;
        match next {
            None => break,
            Some((0, _)) => a
                .bot
                .send(ClientMessage::NpcQuestChoose(NpcQuestChoose {
                    npc: keeper,
                    quest: 0,
                }))
                .unwrap(),
            Some((menu, choice)) => a.bot.npc_menu_choice(keeper, menu, choice).unwrap(),
        }
    }
}

async fn hatch(realm: &Realm, setup: &Setup, a: &mut Peer, gm: &mut Peer, keeper: EntityId) -> ItemSlot {
    let name = setup
        .inputs
        .get::<String>("NAME")
        .unwrap_or_else(|| "ExitHare".into());
    for seq in 1..=ATTEMPTS {
        let (pos, egg) = gm.give(realm, a, setup.egg, 1).await;
        for &(item, count) in &setup.materials {
            gm.give(realm, a, item, count).await;
        }
        gm.money(realm, a, setup.hatch_cost).await;
        service(realm, a, keeper, setup.service).await;
        let start = a.trace.len();
        a.bot
            .send(ClientMessage::ServiceRequest(ServiceRequest {
                seq,
                npc: keeper,
                service: setup.service,
                action: ServiceAction::Perform,
                inputs: vec![ServiceInput {
                    role: 0,
                    pos,
                    serial: egg.serial,
                    count: 1,
                }],
                text: Some(name.clone()),
            }))
            .unwrap();
        let result = a
            .receive(realm, "hatch result", |msg| match msg {
                ServerMessage::ServiceResult(result) => Some(result.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            (result.seq, result.code),
            (seq, ItemCode::Ok),
            "hatch request for recipe {}",
            setup.recipe
        );
        let record = a.trace[start..].iter().find_map(|msg| match msg {
            ServerMessage::FamiliarRecords(records) => {
                assert!(!records.full);
                records.records.first()
            }
            _ => None,
        });
        if let Some(record) = record {
            assert_eq!(
                (record.kind, record.level, record.satiety),
                (setup.familiar.id, 1, setup.start_satiety)
            );
            assert!(record.name == name, "hatch did not keep the requested name");
            let harness = result.result.expect("hatch did not return an item");
            assert_eq!(
                (harness.inst.item, harness.inst.serial),
                (setup.harness, record.serial)
            );
            return ItemSlot {
                pos: harness.pos.expect("hatched item needs an inventory place"),
                inst: harness.inst,
            };
        }
        assert!(
            result.result.is_none_or(|item| item.inst.item != setup.harness)
                || result.outcome != setup.hatch_outcome,
            "hatch returned a familiar without its record before the result"
        );
    }
    panic!("the seeded hatch did not succeed in {ATTEMPTS} attempts");
}

async fn move_item(realm: &Realm, a: &mut Peer, seq: u16, slot: ItemSlot, to: Pos) {
    a.bot
        .move_item(ItemMove {
            seq,
            from: slot.pos,
            to,
            serial: slot.inst.serial,
            count: 0,
        })
        .unwrap();
    a.inventory(realm, InventoryReason::Move, seq).await;
    a.ok(realm, seq).await;
}

fn send_cast(a: &Peer, seq: u16, cast: &Cast) {
    let (target, point) = match cast.aim {
        Aim::SelfOnly | Aim::AroundSelf => (None, None),
        Aim::Ground => (None, Some(a.position)),
        _ => (Some(a.entity), None),
    };
    a.bot
        .skill_cast(SkillCast {
            seq,
            skill: cast.id,
            target,
            point,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
}

async fn cast_done(realm: &Realm, a: &mut Peer, seq: u16, cast: &Cast) -> usize {
    let start = a.trace.len();
    send_cast(a, seq, cast);
    let caster = a.entity;
    let step = format!("companion skill {} to fire (seq {seq})", cast.id);
    let mut cast_id = None;
    a.receive(realm, &step, |msg| match msg {
        ServerMessage::SkillCastStart(event) if event.caster == caster && event.seq == Some(seq) => {
            assert_eq!(event.skill, cast.id);
            assert!(
                cast_id.replace(event.cast).is_none(),
                "duplicate companion cast start"
            );
            None
        }
        // Timed casts echo the request sequence at start and use the cast ID at fire.
        ServerMessage::SkillFire(fire)
            if fire.caster == caster && (fire.seq == Some(seq) || cast_id == Some(fire.cast)) =>
        {
            assert_eq!(
                (fire.skill, fire.seq),
                (cast.id, cast_id.is_none().then_some(seq))
            );
            Some(())
        }
        ServerMessage::SkillFailed(fail)
            if fail.seq == Some(seq) || cast_id.is_some_and(|id| fail.cast == Some(id)) =>
        {
            panic!("companion skill {} failed ({:?})", cast.id, fail.code)
        }
        ServerMessage::SkillInterrupted(event) if event.caster == caster && cast_id == Some(event.cast) => {
            panic!("companion skill {} interrupted ({:?})", cast.id, event.reason)
        }
        _ => None,
    })
    .await;
    start
}

async fn summon(
    realm: &Realm,
    a: &mut Peer,
    seq: u16,
    cast: &Cast,
    kind: &Kind,
    serial: Option<u64>,
) -> CompanionInfo {
    let start = cast_done(realm, a, seq, cast).await;
    let info = a
        .receive(realm, "CompanionInfo", |msg| match msg {
            ServerMessage::CompanionInfo(info) => Some(info.clone()),
            _ => None,
        })
        .await;
    let spawn = a.trace[start..].iter().position(|msg| {
        matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.id == info.id
            && spawn.template == kind.template && spawn.companion.as_ref().is_some_and(|c| c.owner == a.entity))
    }).expect("companion spawn must precede CompanionInfo");
    assert_eq!((info.kind, info.serial), (kind.id, serial));
    if serial.is_some() {
        assert!(a.trace[start + spawn + 1..a.trace.len() - 1].iter().any(|msg| {
            matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion
                && update.areas.as_ref().is_some_and(|areas| areas.iter().any(|area| area.size > 0)))
        }), "familiar inventory must follow its spawn and precede CompanionInfo");
    }
    info
}

async fn feed(realm: &Realm, setup: &Setup, a: &mut Peer, gm: &mut Peer, id: EntityId, food: ItemSlot) {
    let percent: u16 = setup.inputs.get("SET_SATIETY_PERCENT").unwrap_or(50);
    let satiety = percent.checked_mul(100).expect("invalid scenario satiety");
    let gain = setup.feed_gain.min(10_000 - satiety);
    let after = satiety + gain;
    setup.inputs.check("AFTER_FEED", after);
    let name = a.name;
    gm.gm(
        realm,
        "set familiar satiety",
        &format!("familiarfeed {percent} {name}"),
    )
    .await;
    a.receive(realm, "GM familiar satiety", |msg| {
        matches!(msg, ServerMessage::CompanionVitals(vitals) if vitals.id == id && vitals.satiety == Some(satiety)).then_some(())
    }).await;
    a.bot
        .familiar_feed(FamiliarFeed {
            seq: 40,
            at: food.pos,
            serial: food.inst.serial,
        })
        .unwrap();
    a.receive(realm, "vitals after familiar feed", |msg| match msg {
        ServerMessage::CompanionVitals(vitals) if vitals.id == id && vitals.satiety == Some(after) => {
            Some(())
        }
        ServerMessage::FamiliarFeedResult(_) => {
            panic!("feed result arrived before the matching CompanionVitals")
        }
        _ => None,
    })
    .await;
    a.receive(realm, "familiar feed result", |msg| match msg {
        ServerMessage::FamiliarFeedResult(result) => {
            assert_eq!(
                (result.seq, result.code, result.gain, result.satiety),
                (40, ItemCode::Ok, gain, after)
            );
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn command(
    realm: &Realm,
    a: &mut Peer,
    seq: u16,
    id: EntityId,
    command: CompanionCommandKind,
    stance: Option<Stance>,
    target: Option<EntityId>,
) -> usize {
    let start = a.trace.len();
    a.bot
        .companion_command(CompanionCommand {
            seq,
            companion: id,
            command,
            stance,
            target,
            status: None,
        })
        .unwrap();
    a.receive(realm, "companion command result", |msg| match msg {
        ServerMessage::CompanionCommandResult(result) => {
            assert_eq!(
                (result.seq, result.command, result.code),
                (seq, command, CompanionCode::Ok)
            );
            if let Some(stance) = stance {
                assert_eq!((result.companion, result.stance), (Some(id), Some(stance)));
            }
            Some(())
        }
        _ => None,
    })
    .await;
    start
}

async fn dismiss_familiar(realm: &Realm, a: &mut Peer, setup: &Setup, id: EntityId, serial: u64) {
    let start = cast_done(realm, a, 50, &setup.dismiss).await;
    a.receive(realm, "familiar despawn", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(gone) if gone.id == id && gone.reason == EntityDespawnReason::Left).then_some(())
    }).await;
    let trace = &a.trace[start..];
    let gone = trace
        .iter()
        .position(|msg| {
            matches!(msg, ServerMessage::CompanionGone(gone) if gone.id == id
            && gone.serial == Some(serial) && gone.reason == CompanionGoneReason::Dismissed)
        })
        .expect("CompanionGone must precede familiar despawn");
    assert!(trace[gone + 1..].iter().any(|msg| {
        matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion
            && update.areas.as_ref().is_some_and(|areas| areas.iter().any(|area| area.area == setup.area && area.size == 0)))
    }), "familiar inventory must close between CompanionGone and EntityDespawn");
}

async fn spawn(
    realm: &Realm,
    template: u32,
    kind: EntityKind,
    a: &mut Peer,
    gm: &mut Peer,
) -> (EntityId, [f32; 3]) {
    let step = format!("GM spawn of template {template}");
    gm.gm(realm, &step, &format!("spawn {template}")).await;
    a.receive(realm, &step, |msg| match msg {
        ServerMessage::EntitySpawn(spawn) if spawn.template == template && spawn.kind == kind => {
            Some((spawn.id, spawn.position))
        }
        _ => None,
    })
    .await
}

async fn approach(realm: &Realm, a: &mut Peer, target: [f32; 3]) {
    let [x, y, z] = a.position;
    let [tx, _, tz] = target;
    let distance = (tx - x).hypot(tz - z);
    if distance <= 1.0 {
        return;
    }
    let dx = (tx - x) / distance;
    let dz = (tz - z) / distance;
    let steps = ((distance - 1.0) / 0.5).ceil() as u16;
    for seq in 1..=steps {
        let move_by = (f32::from(seq) * 0.5).min(distance - 1.0);
        let Reply::GroundPoint(position) = realm
            .command(
                a.zone,
                Command::GroundPoint([x + dx * move_by, y, z + dz * move_by]),
            )
            .await
        else {
            panic!("no walkable point on the familiar owner's approach");
        };
        a.bot
            .move_input(MoveInput {
                seq,
                tick: u32::MAX,
                position,
                heading: dx.atan2(dz),
                mode: MoveMode::Run,
                speed: None,
            })
            .unwrap();
        a.sync(realm).await;
        realm.command(a.zone, Command::AdvanceTicks(4)).await;
        a.position = position;
    }
}

async fn location(realm: &Realm, zone: ZoneId, entity: EntityId) -> [f32; 3] {
    let Reply::Brain { position, .. } = realm.command(zone, Command::InspectBrain(entity)).await else {
        panic!("NPC position unavailable");
    };
    position
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        .sqrt()
}

fn script_u64(value: &Script) -> Option<u64> {
    match value {
        Script::Int(value) => (*value).try_into().ok(),
        Script::Str(value) => value.parse().ok(),
        _ => None,
    }
}

async fn check_bundle(
    realm: &Realm,
    a: &mut Peer,
    familiar: EntityId,
    bundle: EntityId,
    bundle_at: [f32; 3],
    rules: &Rules,
    inventory_start: usize,
) -> LootContents {
    a.bot.open_loot(bundle).unwrap();
    let contents = a
        .receive_with_ticks(realm, "initial loot contents", false, |msg| match msg {
            ServerMessage::LootContents(items) if items.bundle == bundle => Some(items.clone()),
            ServerMessage::LootClosed(closed) if closed.bundle == bundle => {
                panic!("bundle was closed before inspection ({:?})", closed.reason)
            }
            _ => None,
        })
        .await;

    let start = a.trace.len();
    let scripted = rules.is_scripted(LOOT_RULE);
    let ticks_per_second = u64::from(realm.server.config().worlds[0].tick_rate_hz);
    // The familiar scans at most every 10 seconds and the GM spawns the monster near its owner.
    for _ in 0..15 * ticks_per_second {
        let tick_start = a.trace.len();
        realm.tick().await;
        a.sync_with_ticks(realm, false).await;
        let remaining = a.trace[tick_start..].iter().rev().find_map(|msg| match msg {
            ServerMessage::LootContents(items) if items.bundle == bundle => Some(Some(items)),
            ServerMessage::LootClosed(closed) if closed.bundle == bundle => {
                assert_eq!(
                    closed.reason,
                    LootCloseReason::Empty,
                    "bundle closed during pickup"
                );
                Some(None)
            }
            _ => None,
        });
        let calls = if scripted {
            let Reply::RuleInputs(mut calls) = realm.command(a.zone, Command::TakeRuleInputs).await else {
                panic!("missing familiar loot rule inputs");
            };
            calls.remove(LOOT_RULE)
        } else {
            None
        };
        let attempted = remaining.is_some() || calls.is_some();
        if attempted
            || a.trace[tick_start..].iter().any(|msg| {
                matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::PickUp)
            })
        {
            assert!(
                distance(location(realm, a.zone, familiar).await, bundle_at) < 2.0,
                "familiar looted outside the two-metre radius"
            );
        }
        if !attempted {
            continue;
        }

        let remaining = remaining.unwrap_or(Some(&contents));
        assert!(
            remaining.is_none_or(|left| left.money == 0),
            "familiar left money in the bundle"
        );
        let ServerMessage::Inventory(before) = &a.trace[inventory_start] else {
            panic!("missing inventory snapshot before the loot step");
        };
        let mut places: BTreeMap<_, _> = before
            .slots
            .iter()
            .map(|slot| ((slot.pos.area, slot.pos.index), (slot.inst.item, slot.inst.count)))
            .collect();
        let mut money = before.money;
        let mut picked_up_money = 0;
        let mut picked_up = BTreeMap::new();
        for (index, msg) in a.trace.iter().enumerate().skip(inventory_start + 1) {
            let ServerMessage::InventoryUpdate(update) = msg else {
                continue;
            };
            let pickup = index >= start && update.reason == InventoryReason::PickUp;
            if let Some(carried) = update.money {
                if pickup {
                    picked_up_money += carried.checked_sub(money).expect("pickup debited carried money");
                }
                money = carried;
            }
            for change in &update.changes {
                let place = (change.pos.area, change.pos.index);
                let Some(item) = &change.inst else {
                    places.remove(&place);
                    continue;
                };
                let old = places.insert(place, (item.item, item.count));
                if pickup {
                    let old_count = old
                        .filter(|(id, _)| *id == item.item)
                        .map_or(0, |(_, count)| count);
                    let added = item
                        .count
                        .checked_sub(old_count)
                        .expect("pickup reduced an item stack");
                    if added != 0 {
                        *picked_up.entry(item.item).or_insert(0) += added;
                    }
                }
            }
        }
        assert!(
            picked_up_money == contents.money,
            "familiar did not deliver the bundle's money"
        );

        // The live rule sees each entry in index order. With min_value zero the default
        // accepts every resolved item.
        let wanted = match calls {
            Some(calls) => {
                assert!(
                    calls.len() == contents.entries.len(),
                    "missing familiar loot rule calls"
                );
                Some(
                    contents
                        .entries
                        .iter()
                        .zip(calls)
                        .map(|(entry, args)| {
                            assert!(
                                args[1].field("id").as_ref().and_then(script_u64) == Some(entry.item.into())
                                    && script_u64(&args[2]) == Some(entry.count.into()),
                                "familiar loot rule input differs from the bundle entry"
                            );
                            assert!(
                                args[3].field("stackable").and_then(|value| value.as_bool()) == Some(true)
                                    && args[3].field("min_value").as_ref().and_then(script_u64) == Some(0)
                                    && args[3].field("enabled").and_then(|value| value.as_bool())
                                        == Some(true),
                                "familiar loot rule received the wrong filter"
                            );
                            rules
                                .try_override(LOOT_RULE, &args)
                                .and_then(|value| value.field("wanted"))
                                .and_then(|value| value.as_bool())
                        })
                        .collect::<Vec<_>>(),
                )
            }
            None if !scripted => Some(vec![Some(true); contents.entries.len()]),
            None => None,
        };
        let mut delivered = BTreeMap::new();
        let mut left = Vec::new();
        for (index, entry) in contents.entries.iter().enumerate() {
            // When a live call cannot be replayed here, verify the server's result against the bundle.
            let wanted = wanted
                .as_ref()
                .and_then(|wanted| wanted[index])
                .unwrap_or_else(|| {
                    !remaining.is_some_and(|items| items.entries.iter().any(|item| item.index == entry.index))
                });
            if wanted {
                *delivered.entry(entry.item).or_insert(0) += entry.count;
            } else {
                left.push(entry.clone());
            }
        }
        assert!(
            remaining.map_or(&[][..], |items| &items.entries) == left,
            "bundle did not retain exactly the rejected entries"
        );
        assert!(
            picked_up == delivered,
            "pickup did not deliver exactly the wanted bundle entries"
        );
        return contents;
    }
    panic!("familiar did not take loot from bundle ID {bundle} within 15 simulated seconds");
}

async fn loot(realm: &Realm, setup: &Setup, a: &mut Peer, gm: &mut Peer, familiar: EntityId) {
    let stance = setup
        .inputs
        .get::<String>("LOOT_STANCE")
        .map_or(Stance::Loot, |name| stance(&name).expect("invalid loot stance"));
    assert_eq!(stance, Stance::Loot);
    a.bot
        .familiar_loot_filter(FamiliarLootFilter {
            stackable: true,
            min_value: 0,
            enabled: true,
        })
        .unwrap();
    command(
        realm,
        a,
        41,
        familiar,
        CompanionCommandKind::Stance,
        Some(stance),
        None,
    )
    .await;
    // InventoryRequest is throttled by wall time. Use one snapshot and apply the
    // subsequent updates, including when the optional item filter needs several kills.
    a.bot.request_inventory().unwrap();
    a.receive_with_ticks(realm, "inventory before loot kills", false, |msg| {
        matches!(msg, ServerMessage::Inventory(_)).then_some(())
    })
    .await;
    let inventory_start = a.trace.len() - 1;

    let content = realm.server.content();
    let rules = Rules::load(content);
    let watch = [EXPERIENCE_RULE, LOOT_RULE]
        .into_iter()
        .filter(|rule| rules.is_scripted(rule))
        .chain([KILL_EXPERIENCE_RULE])
        .map(str::to_owned)
        .collect();
    realm.command(setup.zone, Command::WatchRuleInputs(watch)).await;
    let owner = a.entity;
    for _ in 0..ATTEMPTS {
        let (target, target_at) = spawn(realm, setup.monster, EntityKind::Monster, a, gm).await;
        approach(realm, a, target_at).await;
        a.bot.attack_start(target).unwrap();
        let start = a.trace.len();
        a.receive(realm, "owner's fatal attack", |msg| match msg {
            ServerMessage::AttackResult(hit)
                if hit.attacker == owner && hit.target == target && hit.target_hp_pct == 0 =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
        a.bot.attack_stop().unwrap();
        a.receive_with_ticks(realm, "familiar experience", false, |msg| match msg {
            ServerMessage::FamiliarProgress(progress) if progress.id == familiar => Some(()),
            _ => None,
        })
        .await;
        a.sync_with_ticks(realm, false).await;

        let trace = &a.trace[start..];
        assert!(
            trace.iter().any(|msg| matches!(msg, ServerMessage::SelfStats(_))),
            "no experience update for the owner"
        );
        let gain = trace
            .iter()
            .find_map(|msg| match msg {
                ServerMessage::FamiliarProgress(progress) if progress.id == familiar => Some(progress.change),
                _ => None,
            })
            .unwrap();
        setup.inputs.check("COMPANION_XP", gain);

        let Reply::RuleInputs(mut calls) = realm.command(setup.zone, Command::TakeRuleInputs).await else {
            panic!("missing familiar rule inputs");
        };
        // FMS-060 uses the kill award. SelfStats carries the balance after level thresholds.
        let xp_inputs = calls
            .remove(KILL_EXPERIENCE_RULE)
            .and_then(|calls| {
                calls
                    .into_iter()
                    .find(|args| args[0].field("id").as_ref().and_then(script_u64) == Some(target.into()))
            })
            .expect("no experience rule call for the killed monster");
        let Script::List(awards) = rules.evaluate(KILL_EXPERIENCE_RULE, &xp_inputs) else {
            panic!("experience rule did not return a list of awards");
        };
        let gained = awards
            .iter()
            .find(|award| award.field("player").as_ref().and_then(script_u64) == Some(a.id.0))
            .and_then(|award| award.field("amount").as_ref().and_then(script_u64))
            .expect("experience rule did not award the owner");
        setup.inputs.check("OWNER_XP", gained);
        let expected_xp = if rules.is_scripted(EXPERIENCE_RULE) {
            let args = calls
                .remove(EXPERIENCE_RULE)
                .and_then(|mut calls| calls.pop())
                .expect("no familiar experience rule call");
            assert_eq!(script_u64(&args[1]), Some(gained));
            rules
                .evaluate(EXPERIENCE_RULE, &args)
                .field("experience")
                .as_ref()
                .and_then(script_u64)
                .unwrap()
        } else {
            gained * realm.int("familiars.experience_percent") / 100
        };
        assert!(
            u64::try_from(gain).ok() == Some(expected_xp),
            "wrong familiar experience gain"
        );

        let Some(bundle) = trace.iter().find_map(|msg| match msg {
            ServerMessage::LootAvailable(loot) if loot.corpse == Some(target) => Some(loot.bundle),
            _ => None,
        }) else {
            continue;
        };
        let bundle_at = trace
            .iter()
            .find_map(|msg| match msg {
                ServerMessage::EntitySpawn(spawn) if spawn.id == bundle => Some(spawn.position),
                _ => None,
            })
            .expect("loot bundle has no position in its EntitySpawn");
        let contents = check_bundle(realm, a, familiar, bundle, bundle_at, &rules, inventory_start).await;
        if setup
            .loot_item
            .is_none_or(|item| contents.entries.iter().any(|drop| drop.item == item))
        {
            return;
        }
    }
    let monster = setup.monster;
    if let Some(item) = setup.loot_item {
        panic!("monster ID {monster} left no bundle containing item ID {item} after {ATTEMPTS} kills");
    }
    panic!("monster ID {monster} left no loot bundle after {ATTEMPTS} kills");
}

async fn run(realm: &Realm, setup: &Setup) -> [Peer; 1] {
    let (placed, [x, y, z]) = if setup.spawn_keeper {
        (None, realm.anchor(setup.zone))
    } else {
        let (id, at) = realm
            .npc(setup.zone, setup.keeper, setup.inputs.coordinates("KEEPER_XYZ"))
            .await;
        (Some(id), at)
    };
    let default_a = if setup.spawn_keeper { [x, z] } else { [x - 0.25, z] };
    let [ax, az] = setup.inputs.coordinates("A_XZ").unwrap_or(default_a);
    let [mx, mz] = setup.inputs.coordinates("MONSTER_XZ").unwrap_or([ax + 3.0, az]);
    let mut gm = realm.join(GM, setup.zone, [mx, y, mz]).await;
    let mut a = realm.join(A, setup.zone, [ax, y, az]).await;
    let keeper = if let Some(id) = placed {
        id
    } else {
        gm.gm(realm, "goto familiar owner", &format!("goto {A}")).await;
        let (id, position) = spawn(realm, setup.keeper, EntityKind::Npc, &mut a, &mut gm).await;
        assert_eq!(position, a.position, "GM-spawned keeper position");
        gm.gm(
            realm,
            "goto monster spawn",
            &format!("goto {} {mx} {mz}", setup.zone),
        )
        .await;
        id
    };
    gm.level(realm, &mut a, setup.level).await;
    let harness = hatch(realm, setup, &mut a, &mut gm, keeper).await;
    let serial = harness.inst.serial;
    for skill in [&setup.summon, &setup.dismiss, &setup.call_guard] {
        if let Some((item, count)) = skill.item {
            gm.give(realm, &mut a, item, count).await;
        }
        if let Some(item) = skill.required_item {
            gm.give(realm, &mut a, item, 1).await;
        }
    }
    let (pos, inst) = gm.give(realm, &mut a, setup.feed, 1).await;
    let food = ItemSlot { pos, inst };
    let (pos, inst) = gm.give(realm, &mut a, setup.supply, setup.supply_count).await;
    let supply = ItemSlot { pos, inst };
    move_item(realm, &mut a, 30, harness, setup.worn.clone()).await;
    let pet = summon(realm, &mut a, 31, &setup.summon, &setup.familiar, Some(serial)).await;
    assert_eq!(
        (pet.role, pet.satiety),
        (CompanionRole::Familiar, Some(setup.start_satiety))
    );
    if let Some(expected) = setup.inputs.get::<String>("START_STANCE") {
        assert_eq!(Some(pet.stance), stance(&expected));
    }
    feed(realm, setup, &mut a, &mut gm, pet.id, food).await;
    move_item(
        realm,
        &mut a,
        32,
        supply,
        Pos {
            area: setup.area,
            index: setup.supply_place,
        },
    )
    .await;
    loot(realm, setup, &mut a, &mut gm, pet.id).await;
    dismiss_familiar(realm, &mut a, setup, pet.id, serial).await;

    let guard = summon(realm, &mut a, 51, &setup.call_guard, &setup.guard, None).await;
    assert_eq!(
        (guard.role, guard.expires),
        (CompanionRole::Guard, Some(setup.duration))
    );
    assert_eq!(guard.stances, setup.guard.stances);
    let attack_stance = guard
        .stances
        .iter()
        .copied()
        .find(|stance| !matches!(stance, Stance::Hide | Stance::Rest))
        .unwrap();
    if let Some(expected) = setup.inputs.get::<String>("ATTACK_STANCE") {
        assert_eq!(Some(attack_stance), stance(&expected));
    }
    let mut seq = 60;
    for stance in guard.stances.into_iter().chain([attack_stance]) {
        command(
            realm,
            &mut a,
            seq,
            guard.id,
            CompanionCommandKind::Stance,
            Some(stance),
            None,
        )
        .await;
        seq += 1;
    }
    let (target, _) = spawn(realm, setup.monster, EntityKind::Monster, &mut a, &mut gm).await;
    let start = command(
        realm,
        &mut a,
        seq,
        guard.id,
        CompanionCommandKind::Attack,
        None,
        Some(target),
    )
    .await;
    assert!(a.trace[start..].iter().any(|msg| {
        matches!(msg, ServerMessage::CompanionTarget(order) if order.id == guard.id && order.target == Some(target))
    }), "companion must target the directed monster before the attack reply");
    let start = command(
        realm,
        &mut a,
        seq + 1,
        guard.id,
        CompanionCommandKind::Dismiss,
        None,
        None,
    )
    .await;
    assert!(a.trace[start..].iter().any(|msg| {
        matches!(msg, ServerMessage::CompanionGone(gone) if gone.id == guard.id && gone.reason == CompanionGoneReason::Dismissed)
    }), "guard dismissal must send CompanionGone");
    [a]
}

#[tokio::test]
async fn t_fms_12_m13_exit_bot_session() {
    exercise_with(
        TEST,
        130_012,
        &[
            ("synthetic placed menu keeper", synthetic(true, "menu")),
            ("synthetic spawned menu keeper", synthetic(false, "menu")),
            ("synthetic placed direct keeper", synthetic(true, "service")),
            ("synthetic spawned direct keeper", synthetic(false, "service")),
        ],
        prepare,
        async |realm, setup| {
            if !setup.inputs.packaged {
                let placed = !realm.server.content().hosted_zones[&setup.zone]
                    .data
                    .spawns
                    .is_empty();
                assert_eq!(
                    (setup.spawn_keeper, setup.keeper),
                    (!placed, if placed { 3 } else { 1 })
                );
                assert_eq!((setup.service, setup.recipe, setup.egg), (1, 1, 602));
            }
            run(realm, setup).await
        },
    )
    .await;
}
