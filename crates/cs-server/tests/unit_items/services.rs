//! ISV-082 to ISV-086 (and ISV-016's `no_service`, ISV-023's service cost): item services.

use cs_bot::proto::{
    ClientMessage, Interact, InventoryReason, NpcMenuChoice, NpcWindow, NpcWindowClose, ServiceAction,
    ServiceInput, ServiceRequest, ServiceResult,
};

use super::*;

const ITEMS: &str = "
[[row]]
id = 1001
name = 'item.synthetic_blade'
category = 'weapon'
model = 1
slots = [0]
durability_max = 100

[[row]]
id = 1002
name = 'item.synthetic_upgrade'
category = 'weapon'
model = 2
slots = [0]
durability_max = 150

[[row]]
id = 1003
name = 'item.synthetic_upgrade'
category = 'weapon'
model = 2
slots = [0]
durability_max = 200

[[row]]
id = 2001
name = 'item.synthetic_powder'
category = 'other'
model = 3
stack_max = 10

[[row]]
id = 2002
name = 'item.synthetic_tokens'
category = 'other'
model = 3
stack_max = 10

[[row]]
id = 3001
name = 'item.synthetic_anvil'
category = 'other'
model = 3
weight = 10000

[[row]]
id = 5001
name = 'item.synthetic_ring'
category = 'other'
model = 4

[[row]]
id = 5002
name = 'item.synthetic_ring_plus'
category = 'other'
model = 4

[[row]]
id = 5011
name = 'item.synthetic_earring'
category = 'other'
model = 4

[[row]]
id = 6001
name = 'item.synthetic_scroll'
category = 'other'
model = 5
stack_max = 10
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
size = 5
";

const DROPS: &str = "
[[row]]
id = 1
[[row]]
id = 2
mode = 'one_of'
[[row]]
id = 3
mode = 'one_of'
[[row]]
id = 4
";

const DROP_ENTRIES: &str = "
[[row]]
table = 1
index = 0
kind = 'table'
value = 2
chance = 1000000

[[row]]
table = 2
index = 0
kind = 'item'
value = 2002
count_min = 2
count_max = 3
chance = 1

[[row]]
table = 3
index = 0
kind = 'item'
value = 0
chance = 999999

[[row]]
table = 3
index = 1
kind = 'item'
value = 3001
count_min = 3
count_max = 3
chance = 1

[[row]]
table = 4
index = 0
kind = 'item'
value = 3001
chance = 1000000
";

const RULES: &str = r#"
return {
    item_check_values = function(player, item)
        return {quality = if item.id == 1001 and player.level >= 1 then 7 else 0}
    end,
    carry_capacity = function(player)
        if player.name == "Light" then return 1 end
        return 100000
    end,
    service_outcome = function(service, recipe, inputs, character, rng)
        if service.id == 1 then
            return {success = recipe.id == 1 and inputs[1].item.id == 1001 and inputs[2].item.count == 2}
        end
        return {success = rng:rand(1, 1000000) <= recipe.chance}
    end,
}
"#;

const TEXT_RULE: &str = "return {service_text_check = function(character, service, text) return service.id == 10 and text == 'fixture-word' end}";

/// The services, recipes and menus of this module:
///
/// | Service | Inputs | Recipe |
/// |---|---|---|
/// | 1 upgrade | checked target, powder ×2 | 2 (chance 1) removes, 1 (cost 5) changes to 1002 and consumes role 1 |
/// | 2 delta | weapon | text required; number + 1, durability kept |
/// | 3 recycle | weapon | removes the target, grants table 1 |
/// | 4 seal | weapon | sets state 7 |
/// | 5 break_seal | weapon; secret text; unseal state 7 | cost 10; sets state 0 |
/// | 6 missing | weapon | changes to a number not in `items` |
/// | 7 bulk, 8 heavy | none | grant tables 3 and 4 |
/// | 9 draw | none | chance one half |
/// | 10 custom_text | none; secret text | |
/// | 11 invalid_unseal | weapon; unseal state 7 | failure removes the target |
/// | 12 bounded | two weapons with the same number | |
/// | 13 currency | none; currency 1 | cost 3 |
/// | 14 compound, 15 compound_lost | target, scroll, two parts; target and parts the same kind | the scroll alone is the material; 14 changes the target to 5002, 15 always fails and removes it; both consume the scroll and the parts |
async fn service_world(rules: Option<&str>, text_rule: bool) -> World {
    service_world_with(rules, text_rule, None).await
}

/// [`service_world`], with `npc_effect` on service 13's success outcome when given.
async fn service_world_with(rules: Option<&str>, text_rule: bool, npc_effect: Option<u32>) -> World {
    let mut services = String::new();
    let target = "{role=0, key='target', slots=1, required=1, accept='category = weapon'}";
    let powder = "{role=1, key='powder', slots=2, required=1, one_per_place=false, count=2, accept='number = 2001', limit_when='count >= 2', limit_max=1, same_divisor=1000, same_modulus=10}";
    // ISV-080, ISV-082 (Q-2608): a compound's target (role 0) and its two parts (role 2) are one
    // `same` group; only the scroll (role 1) is a material: the parts set `material = false`.
    let compound = "{role=0, key='target', slots=1, required=1, accept='number in [5001, 5011]', same_divisor=10, same_modulus=1}, \
        {role=1, key='scroll', slots=1, required=1, accept='number = 6001'}, \
        {role=2, key='parts', slots=2, required=2, accept='number in [5001, 5011]', same_divisor=10, same_modulus=1, material=false}".to_owned();
    let checked_target = "{role=0, key='target', slots=1, required=1, accept='prop.quality = 7 & check.quality = 7 & check.absent = null & player.level >= 1 | prop.quality = 9'}";
    for (id, key, inputs, settings) in [
        (1, "upgrade", format!("{checked_target}, {powder}"), "preview = true"),
        (2, "delta", target.into(), "preview = true"),
        (3, "recycle", target.into(), "preview = true"),
        (4, "seal", target.into(), ""),
        (5, "break_seal", target.into(), "text = 'secret'\nunseal_state = 7\npreview = true"),
        (6, "missing", target.into(), ""),
        (7, "bulk", String::new(), ""),
        (8, "heavy", String::new(), ""),
        (9, "draw", String::new(), "preview = true"),
        (10, "custom_text", String::new(), "text = 'secret'"),
        (11, "invalid_unseal", target.into(), "unseal_state = 7"),
        (13, "currency", String::new(), "currency = 1"),
        (12, "bounded", "{role=0, key='targets', slots=2, required=2, accept='category = weapon', same_divisor=1000, same_modulus=10}".into(), ""),
        (14, "compound", compound.clone(), ""),
        (15, "compound_lost", compound.clone(), ""),
    ] {
        let effect = match npc_effect {
            Some(effect) if id == 13 => format!(", npc_effect={effect}"),
            _ => String::new(),
        };
        services.push_str(&format!(
            "[[row]]\nid={id}\nkey='{key}'\ninputs=[{inputs}]\n{settings}\n\
            outcomes=[{{id=1, key='success', animation='success'{effect}}}, {{id=2, key='failure', animation='failure'}}]\n"
        ));
    }

    let mut recipes = String::new();
    let keep = "{outcome=1, target='keep'}";
    let failure = "{outcome=2, target='keep'}";
    let any = "[{role=0, condition='true'}]";
    let sealed = "[{role=0, condition='state = 7 & flags has no_service'}]";
    let compound_match =
        "[{role=0, condition='true'}, {role=1, condition='true'}, {role=2, condition='true'}]";
    let upgrade = "[{role=0, condition='number = 1001'}, {role=1, condition='number in [2001]'}]";
    let powder_cost = "[{item=2001, count=2}]";
    for (service, id, matching, materials, cost, chance, success, failure) in [
        (
            1,
            2,
            upgrade,
            powder_cost,
            0,
            1000000,
            "{outcome=1, target='remove'}",
            failure,
        ),
        (
            1,
            1,
            upgrade,
            powder_cost,
            5,
            0,
            "{outcome=1, target='change', change_to=1002, consume=[1]}",
            failure,
        ),
        (
            2,
            1,
            any,
            "[]",
            0,
            1000000,
            "{outcome=1, target='change', change_delta=1, full_durability=false}",
            failure,
        ),
        (
            3,
            1,
            any,
            "[]",
            0,
            1000000,
            "{outcome=1, target='remove', grant_table=1}",
            failure,
        ),
        (
            4,
            1,
            any,
            "[]",
            0,
            1000000,
            "{outcome=1, target='keep', set_state=7}",
            failure,
        ),
        (
            5,
            1,
            sealed,
            "[]",
            10,
            1000000,
            "{outcome=1, target='keep', set_state=0}",
            failure,
        ),
        (
            6,
            1,
            any,
            "[]",
            0,
            1000000,
            "{outcome=1, target='change', change_to=4294967295}",
            failure,
        ),
        (
            7,
            1,
            "[]",
            "[]",
            0,
            1000000,
            "{outcome=1, target='keep', grant_table=3}",
            failure,
        ),
        (
            8,
            1,
            "[]",
            "[]",
            0,
            1000000,
            "{outcome=1, target='keep', grant_table=4}",
            failure,
        ),
        (9, 1, "[]", "[]", 0, 500000, keep, failure),
        (10, 1, "[]", "[]", 0, 1000000, keep, failure),
        (
            11,
            1,
            sealed,
            "[]",
            0,
            1000000,
            "{outcome=1, target='keep', set_state=0}",
            "{outcome=2, target='remove'}",
        ),
        (12, 1, any, "[]", 0, 1000000, keep, failure),
        (13, 1, "[]", "[]", 3, 1000000, keep, failure),
        (
            14,
            1,
            compound_match,
            "[{item=6001, count=1}]",
            0,
            1000000,
            "{outcome=1, target='change', change_to=5002, consume=[1, 2]}",
            "{outcome=2, target='remove', consume=[1, 2]}",
        ),
        (
            15,
            1,
            compound_match,
            "[{item=6001, count=1}]",
            0,
            0,
            "{outcome=1, target='change', change_to=5002, consume=[1, 2]}",
            "{outcome=2, target='remove', consume=[1, 2]}",
        ),
    ] {
        let text = if service == 2 { "required" } else { "none" };
        let with_consume = |branch: &str| {
            if branch.contains("consume=") {
                branch.to_owned()
            } else {
                format!("{}, consume=[]}}", branch.trim_end_matches('}'))
            }
        };
        let success = with_consume(success);
        let failure = with_consume(failure);
        recipes.push_str(&format!(
            "[[row]]\nservice={service}\nid={id}\nmatch={matching}\nmaterials={materials}\n\
             cost={cost}\nchance={chance}\ntext='{text}'\nsuccess={success}\nfailure={failure}\n"
        ));
    }

    let mut menus = String::new();
    for (menu, services) in [(1, 1..=7), (2, 8..=15)] {
        menus.push_str(&format!("[[row]]\nid={menu}\nchoices=[\n"));
        for service in services {
            menus.push_str(&format!(
                "{{control='service_{service}', action='service', arg={service}}},\n"
            ));
        }
        if menu == 1 {
            menus.push_str("{control='more', action='menu', arg=2},\n");
        }
        menus.push_str("]\n");
    }

    let manifest = manifest(&["looks"]);
    let mut files = vec![
        ("profile/profile.toml", manifest.as_str()),
        (
            "tables/currencies.toml",
            "[[row]]\nid=1\nkey='service_points'\nlabel='items.service_points'\nstat=45\n",
        ),
        ("tables/stats.toml", "[[row]]\nid=45\nkey='service_points'\n"),
        ("tables/items.toml", ITEMS),
        (
            "tables/item_states.toml",
            "[[row]]\nid=7\nkey='sealed'\nflags=['no_trade', 'no_destroy', 'no_service']\n",
        ),
        ("tables/item_props.toml", "[[row]]\nid=1\nkey='quality'\n"),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/item_services.toml", services.as_str()),
        ("tables/npc_menus.toml", menus.as_str()),
        ("tables/service_recipes.toml", recipes.as_str()),
        ("tables/drop_tables.toml", DROPS),
        ("tables/drop_entries.toml", DROP_ENTRIES),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid=1\nnation=2\nlevel=11\n[[row]]\nid=2\nnation=2\nlevel=11\n",
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid=1\naggression='peaceful'\nhp_max=1\nmenu=1\n[[row]]\nid=2\naggression='peaceful'\nhp_max=1\nservice=13\n",
        ),
        (
            "zones/synthetic.cszsrv",
            "format = 1\nstart = { position = [6.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n[[spawn]]\ntemplate = 2\nposition = [7.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n",
        ),
    ];
    if let Some(rules) = rules {
        files.push(("profile/rules/services.luau", rules));
    }
    if text_rule {
        files.push(("profile/rules/service_text.luau", TEXT_RULE));
    }
    World::start(&files).await
}

fn slot(index: u16, item: u32, count: u32, durability: u32, state: u8) -> InventorySlot {
    let serial = (1 << 48) | (8000 + 2 * u64::from(item) + u64::from(index));
    with_state(
        with_durability(instance(1, index, serial, item, count), durability),
        state,
    )
}

struct Customer {
    bot: Bot,
    id: CharId,
    entity: EntityId,
    npc: EntityId,
    direct_npc: EntityId,
    seq: u16,
    service: u16,
    last_stats: Option<SelfStats>,
}

impl Customer {
    async fn new(world: &World, name: &str, id: CharId) -> Self {
        let (bot, entity, entry) = world.join(name, id).await;
        world.storage_barrier().await;
        let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
        let direct_npc = entry.npcs().find(|npc| npc.template == 2).unwrap().id;
        Self {
            bot,
            id,
            entity,
            npc,
            direct_npc,
            seq: 0,
            service: 0,
            last_stats: entry.stats,
        }
    }

    /// Open a service session directly on the zone.
    async fn open(&mut self, world: &World, service: u16) {
        assert_eq!(
            world
                .server()
                .open_service_for_test(WORLD, 1, self.id, self.npc, service)
                .await,
            ItemCode::Ok
        );
        self.expect_service(service).await;
    }

    /// Interact with the NPC whose template names the service and no menu.
    async fn open_direct(&mut self, service: u16) {
        self.npc = self.direct_npc;
        self.bot
            .send(ClientMessage::Interact(Interact { target: self.npc }))
            .unwrap();
        self.expect_service(service).await;
    }

    async fn open_from_menu(&mut self, service: u16) {
        self.bot
            .send(ClientMessage::Interact(Interact { target: self.npc }))
            .unwrap();
        self.expect_menu(1).await;
        let (menu, choice) = if service <= 7 {
            (1, service - 1)
        } else {
            self.choose(1, 7);
            self.expect_menu(2).await;
            (2, service - 8)
        };
        self.choose(menu, u8::try_from(choice).unwrap());
        self.expect_service(service).await;
    }

    fn choose(&self, menu: u16, choice: u8) {
        self.bot
            .send(ClientMessage::NpcMenuChoice(NpcMenuChoice {
                npc: self.npc,
                menu,
                choice,
            }))
            .unwrap();
    }

    async fn expect_menu(&mut self, id: u16) {
        let npc = self.npc;
        message(&mut self.bot, |message| match message {
            ServerMessage::NpcMenu(menu) => {
                assert_eq!((menu.npc, menu.menu), (npc, id));
                Some(())
            }
            _ => None,
        })
        .await;
    }

    async fn expect_service(&mut self, service: u16) {
        let npc = self.npc;
        message(&mut self.bot, |message| match message {
            ServerMessage::ServiceOpen(open) if open.service == service && open.npc == npc => Some(()),
            _ => None,
        })
        .await;
        self.service = service;
    }

    /// One `ServiceRequest` and its `ServiceResult`, which must carry `code`; a refusal and a
    /// preview must not have changed the inventory.
    async fn request(
        &mut self,
        action: ServiceAction,
        inputs: &[ServiceInput],
        text: Option<&str>,
        code: ItemCode,
    ) -> (ServiceResult, Vec<InventoryUpdate>) {
        self.seq += 1;
        self.bot
            .send(ClientMessage::ServiceRequest(ServiceRequest {
                seq: self.seq,
                npc: self.npc,
                service: self.service,
                action,
                inputs: inputs.to_vec(),
                text: text.map(str::to_owned),
            }))
            .unwrap();
        let mut updates = Vec::new();
        let mut stats = None;
        let mut closed = None;
        let result = message(&mut self.bot, |message| match message {
            ServerMessage::ServiceResult(result) => Some(result),
            ServerMessage::NpcWindowClose(close) if close.window == NpcWindow::Service => {
                closed = Some(close);
                None
            }
            ServerMessage::SelfStats(update) => {
                stats = Some(update);
                None
            }
            ServerMessage::InventoryUpdate(update) => {
                assert_eq!(update.reason, InventoryReason::Service);
                updates.push(update);
                None
            }
            _ => None,
        })
        .await;
        if code == ItemCode::TooFar {
            let close = closed.expect("an out-of-range request closes the service");
            assert_eq!((close.npc, close.code), (self.npc, Some(ItemCode::TooFar)));
        }
        if stats.is_some() {
            self.last_stats = stats;
        }
        assert_eq!(
            (result.seq, result.action, result.service, result.code),
            (self.seq, action, self.service, code),
            "{result:?}"
        );
        if code != ItemCode::Ok {
            assert_eq!(result.outcome, 0);
            assert!(result.result.is_none());
        }
        if code != ItemCode::Ok || action == ServiceAction::Preview {
            assert!(updates.is_empty());
        }
        (result, updates)
    }

    async fn perform(
        &mut self,
        inputs: &[ServiceInput],
        text: Option<&str>,
        code: ItemCode,
    ) -> ServiceResult {
        self.request(ServiceAction::Perform, inputs, text, code).await.0
    }

    async fn preview(
        &mut self,
        inputs: &[ServiceInput],
        text: Option<&str>,
        code: ItemCode,
    ) -> ServiceResult {
        self.request(ServiceAction::Preview, inputs, text, code).await.0
    }
}

fn staged(slot: &InventorySlot, role: u8, count: u32) -> ServiceInput {
    ServiceInput {
        role,
        pos: pos((slot.place.area, slot.place.index)),
        serial: slot.item.serial,
        count,
    }
}

async fn account_of(world: &World, id: CharId) -> AccountId {
    world
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .account_id
        .unwrap()
}

async fn secret(world: &World, account: AccountId, key: &str) -> Option<cs_storage::EncodedPasswordHash> {
    world
        .storage()
        .load_service_secret(account, key.to_owned())
        .unwrap()
        .await
        .unwrap()
}

/// ISV-083 (the checks), ISV-082, ISV-084 and ISV-090: the common checks come first (`stale`,
/// `wrong_state` without the session, `trading`, `busy` for a locked place, `too_far`); the
/// staged list is validated as a whole (`accept`, a `one_per_place` source used once, the
/// `limit` and `same` tests, `required`): `not_allowed`; the first recipe in id order whose
/// match and materials hold decides, and the `service_outcome` rule picks the branch; a
/// preview answers the success branch's changed target without changing anything; performing
/// pays the cost, changes the target (keeping its serial), consumes the staged counts and is
/// saved before the reply.
#[tokio::test]
async fn isv_082_083_084_service_checks_recipe_choice_preview_and_perform() {
    let _timed = Timed::start("service_perform");
    let mut blade = slot(0, 1001, 1, 21, 0);
    blade
        .item
        .props
        .push(cs_storage::ItemProperty { id: 1, value: 7 });
    let powder = slot(1, 2001, 3, 0, 0);
    let spare = slot(2, 1001, 1, 30, 0);
    let sealed = slot(3, 1001, 1, 40, 7);
    let other_powder = slot(4, 2001, 2, 0, 0);
    let world = service_world(Some(RULES), false).await;
    let smith = world
        .player(
            Seed::new(
                "Smith",
                vec![
                    blade.clone(),
                    powder.clone(),
                    spare.clone(),
                    sealed.clone(),
                    other_powder.clone(),
                ],
            )
            .money(30),
        )
        .await;
    let partner = world.player(Seed::new("Partner", vec![])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    let partner = Customer::new(&world, "Partner", partner).await;
    let target = staged(&blade, 0, 1);
    let material = staged(&powder, 1, 2);
    let second_material = staged(&other_powder, 1, 2);
    let spare = staged(&spare, 0, 1);
    let sealed = staged(&sealed, 0, 1);

    smith.service = 1;
    let mut stale = target.clone();
    stale.serial += 1;
    smith
        .perform(std::slice::from_ref(&stale), None, ItemCode::Stale)
        .await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::WrongState)
        .await;
    // A trade that opens closes the service window; requests then answer `trading`.
    partner.bot.ask_trade(smith.entity).unwrap();
    message(&mut smith.bot, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    smith.open_from_menu(1).await;
    smith.bot.answer_trade(true).unwrap();
    let npc = smith.npc;
    message(&mut smith.bot, |message| match message {
        ServerMessage::NpcWindowClose(close) => {
            assert_eq!(
                (close.npc, close.window, close.code),
                (npc, NpcWindow::Service, Some(ItemCode::Trading)),
            );
            Some(())
        }
        _ => None,
    })
    .await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Trading)
        .await;
    smith.bot.cancel_trade().unwrap();
    message(&mut smith.bot, |message| match message {
        ServerMessage::TradeState(state) if state.reason.is_some() => Some(()),
        _ => None,
    })
    .await;

    smith.open_from_menu(1).await;
    let entity = smith.entity;
    let lock = |locked| CombatTestCommand::ItemRestrictions { entity, locked };
    world.applied(lock(Some(blade.place))).await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Busy)
        .await;
    world.applied(lock(None)).await;
    world
        .applied(CombatTestCommand::MoveNpc(smith.npc, [30.0, 0.0, 5.0]))
        .await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::TooFar)
        .await;
    world
        .applied(CombatTestCommand::MoveNpc(smith.npc, [6.0, 0.0, 5.0]))
        .await;
    smith.open_from_menu(1).await;

    for inputs in [
        // The role's `accept` does not hold for an item without the property.
        vec![spare.clone(), material.clone()],
        // One source staged twice in a role.
        vec![target.clone(), material.clone(), material.clone()],
        // The `limit` test: at most one staged input with count >= 2.
        vec![target.clone(), material.clone(), second_material],
        // The state flag `no_service` (ISV-016).
        vec![sealed.clone(), material.clone()],
        // A role with `required` 1 has nothing staged.
        vec![target.clone()],
        // A count that is not the role's.
        vec![target.clone(), staged(&powder, 1, 1)],
    ] {
        smith.perform(&inputs, None, ItemCode::NotAllowed).await;
    }
    let upgrade = [target.clone(), material.clone()];
    let result = smith.preview(&upgrade, None, ItemCode::Ok).await;
    let preview = result.result.unwrap();
    assert!(preview.pos.is_none());
    assert_eq!(
        (preview.inst.item, preview.inst.durability, result.outcome),
        (1002, 150, 1)
    );
    assert_eq!(world.saved(smith.id).await.money, 30, "a preview costs nothing");
    // Both recipes match; the lower id (1, cost 5) is used, and the rule makes it succeed.
    let (result, updates) = smith
        .request(ServiceAction::Perform, &upgrade, None, ItemCode::Ok)
        .await;
    let upgraded = result.result.unwrap();
    assert_eq!(upgraded.pos, Some(target.pos.clone()));
    assert_eq!(
        (
            upgraded.inst.item,
            upgraded.inst.serial,
            upgraded.inst.durability,
            result.outcome
        ),
        (1002, target.serial, 150, 1)
    );
    assert_eq!(updates[0].money, Some(25));
    let saved = world.saved(smith.id).await;
    assert_eq!(saved.money, 25);
    assert!(
        saved
            .inventory
            .iter()
            .any(|slot| slot.item.item == 2001 && slot.item.count == 1),
        "the staged count of the consumed role is gone"
    );
    // No recipe matches the changed target now.
    smith
        .perform(
            &[target.clone(), staged(&other_powder, 1, 2)],
            None,
            ItemCode::NotAllowed,
        )
        .await;

    // ISV-082 `text = required`, and `change_delta` with `full_durability` false.
    smith.open_from_menu(2).await;
    let result = smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Requirements)
        .await;
    assert_eq!(result.detail.unwrap().text, "items.service.text_missing");
    let delta = smith
        .perform(std::slice::from_ref(&target), Some("delta"), ItemCode::Ok)
        .await
        .result
        .unwrap();
    assert_eq!((delta.inst.item, delta.inst.durability), (1003, 150));

    // The `same` test: the two staged targets differ in number ÷ 1000 … mod 10.
    smith.open_from_menu(12).await;
    smith
        .perform(&[target.clone(), spare.clone()], None, ItemCode::NotAllowed)
        .await;
    world.end().await;
}

/// ISV-083 and ISV-084, the result checks: a branch whose number is not in `items` answers
/// `unavailable`; a grant table whose largest grant does not fit answers `no_space` (or
/// `too_heavy`) before anything is rolled; a recipe whose success grants from a table cannot be
/// previewed; a grant is rolled as a drop table and given by the free-place rule while the
/// removed target leaves; a service without `preview` refuses a preview.
#[tokio::test]
async fn isv_083_084_results_are_checked_before_rolling_and_grants_use_the_free_place_rule() {
    let _timed = Timed::start("service_results");
    let blade = slot(0, 1001, 1, 21, 0);
    let filler: Vec<_> = (1..4).map(|index| slot(index, 1001, 1, 30, 0)).collect();
    let world = service_world(Some(RULES), false).await;
    let mut items = vec![blade.clone()];
    items.extend(filler);
    let smith = world.player(Seed::new("Smith", items)).await;
    let light = world.player(Seed::new("Light", vec![])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    let mut light = Customer::new(&world, "Light", light).await;
    let target = staged(&blade, 0, 1);

    smith.open_from_menu(6).await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Unavailable)
        .await;
    // Table 3 may grant three single items; one place is free.
    smith.open_from_menu(7).await;
    smith.perform(&[], None, ItemCode::NoSpace).await;
    light.open_from_menu(8).await;
    light.perform(&[], None, ItemCode::TooHeavy).await;
    smith.open_from_menu(4).await;
    smith
        .preview(std::slice::from_ref(&target), None, ItemCode::Unavailable)
        .await;
    smith.open_from_menu(3).await;
    smith
        .preview(std::slice::from_ref(&target), None, ItemCode::Unavailable)
        .await;
    let (result, updates) = smith
        .request(
            ServiceAction::Perform,
            std::slice::from_ref(&target),
            None,
            ItemCode::Ok,
        )
        .await;
    let grant = result.result.unwrap();
    assert_eq!(grant.inst.item, 2002);
    assert!((2..=3).contains(&grant.inst.count));
    assert_eq!(grant.inst.serial >> 48, u64::from(WORLD));
    assert_eq!(
        grant.pos,
        Some(target.pos.clone()),
        "the first free place is the one the removed target left"
    );
    assert!(!updates.is_empty());
    assert!(
        !world
            .saved(smith.id)
            .await
            .inventory
            .iter()
            .any(|slot| slot.item.serial == target.serial)
    );
    world.end().await;
}

/// ISV-083 and ISV-084: the default `service_outcome` rolls `rng.rand(1, 1,000,000) ≤ chance`
/// from the world's seeded source, and neither a preview nor a request refused before the
/// roll draws from it: the same seed gives the same outcomes with and without them.
#[tokio::test]
async fn isv_083_084_preview_and_refused_requests_do_not_draw_from_the_seeded_rolls() {
    let _timed = Timed::start("service_rolls");
    let blade = slot(0, 1001, 1, 20, 0);
    let mut sequences = Vec::new();
    for check in [true, false] {
        let world = service_world(None, false).await;
        let smith = world.player(Seed::new("Smith", vec![blade.clone()])).await;
        let mut smith = Customer::new(&world, "Smith", smith).await;
        if check {
            smith.open(&world, 6).await;
            smith
                .perform(&[staged(&blade, 0, 1)], None, ItemCode::Unavailable)
                .await;
        }
        smith.open(&world, 9).await;
        let mut outcomes = Vec::new();
        for _ in 0..6 {
            if check {
                assert_eq!(smith.preview(&[], None, ItemCode::Ok).await.outcome, 1);
            }
            outcomes.push(smith.perform(&[], None, ItemCode::Ok).await.outcome);
        }
        sequences.push(outcomes);
        world.end().await;
    }
    assert_eq!(sequences[0], sequences[1]);
    assert!(sequences[0].contains(&1) && sequences[0].contains(&2));
}

/// ISV-085, ISV-086 and ISV-016: a sealing recipe sets a state whose `no_service` flag then
/// refuses the item everywhere except as the role-0 target of a service whose `unseal_state`
/// is that state and whose recipe keeps the target and sets state 0 on both branches' terms.
/// The secret text: a refused request (no money) stores nothing; a preview with no stored
/// secret needs a text and stores nothing; the first accepted perform enrols the text as the
/// account's secret (Argon2id) with its effects; afterwards a wrong text is `requirements`
/// with `items.service.secret_wrong` for preview and perform, and nothing changes.
#[tokio::test]
async fn isv_085_086_seals_unseal_only_by_their_service_and_the_secret_is_enrolled_once() {
    let _timed = Timed::start("service_seal");
    let spare = slot(2, 1001, 1, 30, 0);
    let sealed = slot(3, 1001, 1, 40, 7);
    let mut broke_sealed = sealed.clone();
    broke_sealed.item.serial += 100;
    let world = service_world(Some(RULES), false).await;
    let smith = world
        .player(Seed::new("Smith", vec![spare.clone(), sealed.clone()]).money(25))
        .await;
    let broke = world.player(Seed::new("Broke", vec![broke_sealed.clone()])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    let mut broke = Customer::new(&world, "Broke", broke).await;
    let smith_account = account_of(&world, smith.id).await;
    let broke_account = account_of(&world, broke.id).await;
    let spare = staged(&spare, 0, 1);
    let sealed = staged(&sealed, 0, 1);

    // Seal: the recipe sets state 7.
    smith.open_from_menu(4).await;
    let seal = smith
        .perform(std::slice::from_ref(&spare), None, ItemCode::Ok)
        .await
        .result
        .unwrap();
    assert_eq!((seal.inst.serial, seal.inst.state), (spare.serial, 7));
    // The sealed item is refused by a service that does not unseal it …
    smith
        .perform(std::slice::from_ref(&spare), None, ItemCode::NotAllowed)
        .await;
    // … and by one whose `unseal_state` matches but whose failure branch removes the target.
    smith.open_from_menu(11).await;
    smith
        .perform(std::slice::from_ref(&spare), None, ItemCode::NotAllowed)
        .await;
    assert_eq!(world.saved(smith.id).await.inventory.len(), 2);

    // A request refused for money enrols nothing.
    broke.open_from_menu(5).await;
    broke
        .perform(
            &[staged(&broke_sealed, 0, 1)],
            Some("unfunded"),
            ItemCode::NotEnoughMoney,
        )
        .await;
    assert!(secret(&world, broke_account, "break_seal").await.is_none());

    smith.open_from_menu(5).await;
    // No secret stored: a preview needs a text, and stores none.
    let missing = smith
        .preview(std::slice::from_ref(&spare), None, ItemCode::Requirements)
        .await;
    assert_eq!(missing.detail.unwrap().text, "items.service.secret_wrong");
    let pre = smith
        .preview(std::slice::from_ref(&spare), Some("preview-only"), ItemCode::Ok)
        .await
        .result
        .unwrap();
    assert_eq!(pre.inst.state, 0);
    assert!(secret(&world, smith_account, "break_seal").await.is_none());

    let result = smith
        .perform(std::slice::from_ref(&spare), Some("test-secret"), ItemCode::Ok)
        .await;
    let unsealed = result.result.unwrap();
    assert_eq!((unsealed.inst.serial, unsealed.inst.state), (spare.serial, 0));
    let hash = secret(&world, smith_account, "break_seal").await.unwrap();
    assert!(hash.as_phc().starts_with("$argon2id$"));
    assert!(cs_storage::password::verify("test-secret", &hash).unwrap());
    assert_eq!(world.saved(smith.id).await.money, 15);

    let preview = smith
        .preview(
            std::slice::from_ref(&sealed),
            Some("wrong"),
            ItemCode::Requirements,
        )
        .await;
    assert_eq!(preview.detail.unwrap().text, "items.service.secret_wrong");
    assert_eq!(
        smith
            .preview(std::slice::from_ref(&sealed), Some("test-secret"), ItemCode::Ok)
            .await
            .result
            .unwrap()
            .inst
            .state,
        0
    );
    let result = smith
        .perform(
            std::slice::from_ref(&sealed),
            Some("wrong"),
            ItemCode::Requirements,
        )
        .await;
    assert_eq!(result.detail.unwrap().text, "items.service.secret_wrong");
    let unchanged = world.saved(smith.id).await;
    assert_eq!(unchanged.money, 15);
    assert!(
        unchanged
            .inventory
            .iter()
            .any(|slot| slot.item.serial == sealed.serial && slot.item.state == 7)
    );
    let kept = secret(&world, smith_account, "break_seal").await.unwrap();
    assert!(cs_storage::password::verify("test-secret", &kept).unwrap());
    smith
        .perform(std::slice::from_ref(&sealed), Some("test-secret"), ItemCode::Ok)
        .await;
    assert_eq!(world.saved(smith.id).await.money, 5);

    // Closing the window ends the session; the dead are answered `dead`.
    smith
        .bot
        .send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc: smith.npc,
            window: NpcWindow::Service,
            code: None,
            detail: None,
        }))
        .unwrap();
    smith
        .perform(
            std::slice::from_ref(&sealed),
            Some("test-secret"),
            ItemCode::WrongState,
        )
        .await;
    world.applied(CombatTestCommand::Kill(smith.entity)).await;
    smith.perform(&[], None, ItemCode::Dead).await;
    world.end().await;
}

/// ISV-085: a profile's `service_text_check` rule decides the secret text instead of the
/// stored secret, and then nothing is stored.
#[tokio::test]
async fn isv_085_service_text_check_rule_replaces_the_stored_secret() {
    let _timed = Timed::start("service_text_rule");
    let world = service_world(None, true).await;
    let smith = world.player(Seed::new("Smith", vec![])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    smith.open(&world, 10).await;
    let wrong = smith.perform(&[], Some("wrong"), ItemCode::Requirements).await;
    assert_eq!(wrong.detail.unwrap().text, "items.service.secret_wrong");
    smith.perform(&[], Some("fixture-word"), ItemCode::Ok).await;
    let account = account_of(&world, smith.id).await;
    assert!(secret(&world, account, "custom_text").await.is_none());
    world.end().await;
}

/// ISV-023 and ISV-083: a service whose `currency` is not money takes its recipe's cost from
/// that currency's stat through the stat system: `SelfStats` arrives before the reply, money
/// is untouched, and too little of the currency answers `not_enough_money`.
#[tokio::test]
async fn isv_023_083_service_cost_in_a_currency_lowers_its_stat_before_the_reply() {
    let _timed = Timed::start("service_currency");
    let world = service_world(None, false).await;
    let smith = world
        .player(Seed {
            stats: vec![StatValue { id: 45, value: 5 }],
            ..Seed::new("Smith", vec![]).money(100)
        })
        .await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    smith.open_direct(13).await;
    smith.last_stats = None;
    smith.perform(&[], None, ItemCode::Ok).await;
    let stats = smith
        .last_stats
        .as_ref()
        .expect("SelfStats before the ServiceResult");
    assert_eq!(stats.stats.iter().find(|stat| stat.id == 45).unwrap().value, 2);
    smith.perform(&[], None, ItemCode::NotEnoughMoney).await;
    let state = world.saved(smith.id).await;
    assert_eq!(state.money, 100);
    assert_eq!(state.stats, [StatValue { id: 45, value: 2 }]);
    world.end().await;
}

/// ISV-083 (Q-1615): a performed outcome's `npc_effect` reaches every player whose interest
/// area holds the service NPC, after the requester's `ServiceResult`; a refused perform sends
/// none.
#[tokio::test]
async fn isv_083_performed_outcome_npc_effect_reaches_the_npc_interest_area() {
    let _timed = Timed::start("service_npc_effect");
    let world = service_world_with(None, false, Some(4242)).await;
    let smith = world
        .player(Seed {
            stats: vec![StatValue { id: 45, value: 5 }],
            ..Seed::new("Smith", vec![]).money(100)
        })
        .await;
    let watcher = world.player(Seed::new("Watcher", vec![])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    let mut watcher = Customer::new(&world, "Watcher", watcher).await;
    smith.open_direct(13).await;
    let npc = smith.npc;
    smith.perform(&[], None, ItemCode::Ok).await;
    for bot in [&mut smith.bot, &mut watcher.bot] {
        let effect = message(bot, |message| match message {
            ServerMessage::ServiceEffect(effect) => Some(effect),
            _ => None,
        })
        .await;
        assert_eq!((effect.npc, effect.effect), (npc, 4242));
    }
    smith.perform(&[], None, ItemCode::NotEnoughMoney).await;
    let effect = |message: &ServerMessage| matches!(message, ServerMessage::ServiceEffect(_));
    zone_barrier(&mut smith.bot, npc, effect).await;
    zone_barrier(&mut watcher.bot, npc, effect).await;
    world.end().await;
}

/// ISV-082, test hooks: `open_service_anywhere_for_test` opens a service window at an NPC out of
/// the window range, as an operator opening would, where `open_service_for_test` keeps the
/// player's `too_far`. A dead or missing NPC is still refused.
#[tokio::test]
async fn isv_082_the_anywhere_hook_opens_a_service_out_of_range_and_the_plain_one_refuses() {
    let _timed = Timed::start("service_anywhere_hook");
    let world = service_world(Some(RULES), false).await;
    let smith = world.player(Seed::new("Smith", vec![])).await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    world
        .applied(CombatTestCommand::MoveNpc(smith.npc, [30.0, 0.0, 5.0]))
        .await;
    let server = world.server();
    assert_eq!(
        server
            .open_service_for_test(WORLD, 1, smith.id, smith.npc, 1)
            .await,
        ItemCode::TooFar
    );
    assert_eq!(
        server
            .open_service_anywhere_for_test(WORLD, 1, smith.id, smith.entity, 1)
            .await,
        ItemCode::WrongState,
        "a player is not an NPC"
    );
    assert_eq!(
        server
            .open_service_anywhere_for_test(WORLD, 1, smith.id, smith.npc, 1)
            .await,
        ItemCode::Ok
    );
    smith.expect_service(1).await;
    world.end().await;
}

/// ISV-080 and ISV-082 (Q-2608): an accessory compound stages the target in role 0, the scroll
/// in role 1 and two further accessories in role 2 with `material = false`. Only the scroll is a
/// material, so a recipe that lists the scroll alone is met; the parts are judged by `match`. Service 14 succeeds and changes the target to 5002, consuming the scroll
/// and both parts; service 15 always fails and removes the target with them.
#[tokio::test]
async fn isv_080_082_q2608_an_accessory_compound_succeeds_or_fails_and_removes_all_three() {
    let _timed = Timed::start("service_compound");
    let world = service_world(None, false).await;
    for (service, name, outcome, target, serials) in
        [(14, "Winner", 1, Some(5002), 0), (15, "Loser", 2, None, 1000)]
    {
        // Each player's four items, with serials of its own.
        let set: Vec<_> = [(0, 5001), (1, 6001), (2, 5001), (3, 5001)]
            .into_iter()
            .map(|(index, item)| {
                let mut slot = slot(index, item, 1, 0, 0);
                slot.item.serial += serials;
                slot
            })
            .collect();
        let stage = [
            staged(&set[0], 0, 1),
            staged(&set[1], 1, 1),
            staged(&set[2], 2, 1),
            staged(&set[3], 2, 1),
        ];
        let player = world.player(Seed::new(name, set.clone())).await;
        let mut smith = Customer::new(&world, name, player).await;
        smith.open_from_menu(service).await;
        let result = smith.perform(&stage, None, ItemCode::Ok).await;
        assert_eq!(result.outcome, outcome, "{name}: {result:?}");
        let saved = world.saved(smith.id).await.inventory;
        let at = |slot: &InventorySlot| saved.iter().find(|held| held.item.serial == slot.item.serial);
        assert_eq!(
            at(&set[0]).map(|held| held.item.item),
            target,
            "{name}: {saved:?}"
        );
        for gone in &set[1..] {
            assert!(at(gone).is_none(), "{name}: {gone:?} in {saved:?}");
        }
    }
    world.end().await;
}

/// ISV-080 (Q-2608): roles with the same `same_divisor` and `same_modulus` are tested together,
/// so a compound's target (5011) cannot be made from parts of another kind (5001): the staged
/// list is refused with `not_allowed` and nothing changes.
#[tokio::test]
async fn isv_080_q2608_the_same_test_spans_the_target_and_the_parts() {
    let _timed = Timed::start("service_compound_same");
    let earring = slot(0, 5011, 1, 0, 0);
    let scroll = slot(1, 6001, 1, 0, 0);
    let first = slot(2, 5001, 1, 0, 0);
    let second = slot(3, 5001, 1, 0, 0);
    let world = service_world(None, false).await;
    let smith = world
        .player(Seed::new(
            "Smith",
            vec![earring.clone(), scroll.clone(), first.clone(), second.clone()],
        ))
        .await;
    let mut smith = Customer::new(&world, "Smith", smith).await;
    smith.open_from_menu(14).await;
    let mixed = [
        staged(&earring, 0, 1),
        staged(&scroll, 1, 1),
        staged(&first, 2, 1),
        staged(&second, 2, 1),
    ];
    smith.perform(&mixed, None, ItemCode::NotAllowed).await;
    let saved = world.saved(smith.id).await.inventory;
    assert_eq!(saved.len(), 4, "{saved:?}");
    world.end().await;
}
