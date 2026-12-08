use super::*;
use crate::network_support::item_storage_barrier;
use cs_bot::proto::{
    EntityId, Interact, InventoryReason, ItemCode, NpcMenuChoice, NpcWindow, NpcWindowClose, Pos,
    ServiceAction, ServiceInput, ServiceRequest, ServiceResult, TradePhase,
};

use cs_server::server::{CombatTestCommand, CombatTestReply};

use self::ground::{GroundWorld, inventory_slot, receive};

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

fn release(custom_rules: bool, text_rule: bool) -> BuiltRelease {
    release_using(custom_rules.then_some(RULES), text_rule)
}

/// [`release`] with `rules` as the service rules, when given.
fn release_using(rules: Option<&'static str>, text_rule: bool) -> BuiltRelease {
    let mut services = String::new();
    let target = "{role=0, key='target', slots=1, required=1, accept='category = weapon'}";
    let powder = "{role=1, key='powder', slots=2, required=1, one_per_place=false, count=2, accept='number = 2001', limit_when='count >= 2', limit_max=1, same_divisor=1000, same_modulus=10}";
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
    ] {
        services.push_str(&format!(
            "[[row]]\nid={id}\nkey='{key}'\ninputs=[{inputs}]\n{settings}\n\
            outcomes=[{{id=1, key='success', animation='success'}}, {{id=2, key='failure', animation='failure'}}]\n"
        ));
    }

    let mut recipes = String::new();
    let keep = "{outcome=1, target='keep'}";
    let failure = "{outcome=2, target='keep'}";
    let any = "[{role=0, condition='true'}]";
    let sealed = "[{role=0, condition='state = 7 & flags has no_service'}]";
    let upgrade = "[{role=0, condition='number = 1001'}, {role=1, condition='number in [2001]'}]";
    for (service, id, matching, materials, cost, chance, success, failure) in [
        (
            1,
            2,
            upgrade,
            "[{item=2001, count=2}]",
            0,
            1000000,
            "{outcome=1, target='remove'}",
            failure,
        ),
        (
            1,
            1,
            upgrade,
            "[{item=2001, count=2}]",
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
    for (menu, services) in [(1, 1..=7), (2, 8..=13)] {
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

    let mut files = BTreeMap::from([
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'items']\n",
        ),
        ("profile/items.toml", "log_days = 30\n"),
        (
            "tables/currencies.toml",
            "[[row]]
id=1
key='service_points'
label='items.service_points'
stat=45
",
        ),
        (
            "tables/stats.toml",
            "[[row]]
id=45
key='service_points'
",
        ),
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
    ]);
    if let Some(rules) = rules {
        files.insert("profile/rules/services.luau", rules);
    }
    if text_rule {
        files.insert("profile/rules/service_text.luau",
            "return {service_text_check = function(character, service, text) return service.id == 10 and text == 'fixture-word' end}");
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        asset_roles: BTreeMap::from([
            ("tables/service_recipes.cstbl", cs_pack_core::Role::Server),
            ("tables/drop_tables.cstbl", cs_pack_core::Role::Server),
            ("tables/drop_entries.cstbl", cs_pack_core::Role::Server),
        ]),
        ..Default::default()
    })
}

fn service_limits(config: &mut ServerConfig) {
    config.limits.rate_items_burst = 100;
}

async fn start_world(
    release: &BuiltRelease,
    players: &[(&str, &[cs_storage::InventorySlot], u64)],
) -> (GroundWorld, Vec<CharId>) {
    GroundWorld::start_with(release, players, service_limits, |_| ()).await
}

async fn apply_zone_command(world: &GroundWorld, command: CombatTestCommand) {
    let reply = timeout(WAIT, world.server.test_combat(WORLD, 1, command))
        .await
        .expect("zone did not process the item-service test command");
    assert!(matches!(reply, Some(CombatTestReply::Applied)), "{reply:?}");
}

struct Customer {
    bot: Bot,
    id: CharId,
    entity: EntityId,
    npc: EntityId,
    direct_npc: EntityId,
    seq: u16,
    service: u16,
    last_stats: Option<cs_bot::proto::SelfStats>,
}

impl Customer {
    async fn new(world: &GroundWorld, name: &str, id: CharId) -> Self {
        let (bot, entity, entry) = world.login_with_entity(name, id).await;
        item_storage_barrier(&world.server).await;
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

    async fn open(&mut self, world: &GroundWorld, service: u16) {
        assert_eq!(
            timeout(
                WAIT,
                world
                    .server
                    .open_service_for_test(WORLD, 1, self.id, self.npc, service)
            )
            .await
            .expect("zone did not process the service open"),
            ItemCode::Ok
        );
        self.expect_service(service).await;
    }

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
        receive(&mut self.bot, |message| match message {
            ServerMessage::NpcMenu(menu) => {
                assert_eq!((menu.npc, menu.menu), (self.npc, id));
                Some(())
            }
            _ => None,
        })
        .await;
    }

    async fn expect_service(&mut self, service: u16) {
        receive(&mut self.bot, |message| match message {
            ServerMessage::ServiceOpen(open) if open.service == service && open.npc == self.npc => Some(()),
            _ => None,
        })
        .await;
        self.service = service;
    }

    async fn request(
        &mut self,
        action: ServiceAction,
        inputs: &[ServiceInput],
        text: Option<&str>,
        code: ItemCode,
    ) -> (ServiceResult, Vec<cs_bot::proto::InventoryUpdate>) {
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
        let result = receive(&mut self.bot, |message| match message {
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
}

fn staged(slot: &cs_storage::InventorySlot, role: u8, count: u32) -> ServiceInput {
    ServiceInput {
        role,
        pos: Pos {
            area: slot.place.area,
            index: slot.place.index,
        },
        serial: slot.item.serial,
        count,
    }
}

/// ISV-015's rule: the seal service (4) succeeds only for an instance whose `quality`
/// property, named by the profile's `item_props`, is 7.
const PROPERTY_RULES: &str = r#"
return {
    service_outcome = function(service, recipe, inputs, character, rng)
        local props = inputs[1].item.props
        return {success = service.id == 4 and props.quality == 7 and props["1"] == nil}
    end,
}
"#;

/// ISV-015: a property the profile names (`item_props` 1 = `quality`) goes from the stored
/// instance to the client with it, reaches a server rule by its key, survives the rule's
/// change to the instance in the client's update, and is stored again unchanged.
#[tokio::test]
async fn isv_015_profile_property_round_trips_through_storage_rule_and_client() {
    use cs_bot::proto::ItemProp;
    let mut keen = inventory_slot(0, 1001, 1, 21, 0);
    keen.item.props.push(cs_storage::ItemProperty { id: 1, value: 7 });
    let mut dull = inventory_slot(1, 1001, 1, 22, 0);
    dull.item.props.push(cs_storage::ItemProperty { id: 1, value: 3 });
    let (world, ids) = start_world(
        &release_using(Some(PROPERTY_RULES), false),
        &[("Smith", &[keen.clone(), dull.clone()], 30)],
    )
    .await;

    // The client gets each stored property with its instance.
    let (bot, entity, entry) = world.login_with_entity("Smith", ids[0]).await;
    item_storage_barrier(&world.server).await;
    let props = |serial| {
        entry
            .inventory
            .as_ref()
            .unwrap()
            .slots
            .iter()
            .find(|slot| slot.inst.serial == serial)
            .map(|slot| slot.inst.props.clone())
            .unwrap()
    };
    assert_eq!(props(keen.item.serial), [ItemProp { id: 1, value: 7 }]);
    assert_eq!(props(dull.item.serial), [ItemProp { id: 1, value: 3 }]);
    let mut smith = Customer {
        bot,
        id: ids[0],
        entity,
        npc: entry.npcs().find(|npc| npc.template == 1).unwrap().id,
        direct_npc: entry.npcs().find(|npc| npc.template == 2).unwrap().id,
        seq: 0,
        service: 0,
        last_stats: entry.stats.clone(),
    };
    smith.open(&world, 4).await;

    // The rule reads the property by its key: only `keen` succeeds, and its update keeps it.
    let (result, updates) = smith
        .request(ServiceAction::Perform, &[staged(&keen, 0, 1)], None, ItemCode::Ok)
        .await;
    assert_eq!(result.outcome, 1, "{result:?}");
    let changed = updates
        .iter()
        .flat_map(|update| &update.changes)
        .find_map(|change| {
            change
                .inst
                .as_ref()
                .filter(|inst| inst.serial == keen.item.serial)
        })
        .unwrap();
    assert_eq!(
        (changed.state, changed.props.as_slice()),
        (7, &[ItemProp { id: 1, value: 7 }][..])
    );
    let (result, _) = smith
        .request(ServiceAction::Perform, &[staged(&dull, 0, 1)], None, ItemCode::Ok)
        .await;
    assert_eq!(result.outcome, 2, "{result:?}");

    // Stored again with the instance, as the client saw it.
    item_storage_barrier(&world.server).await;
    let db = SqliteStorage::open_default(&world.db_path).unwrap();
    let saved = db.load_character(smith.id).unwrap().unwrap();
    let stored = |serial| {
        saved
            .state
            .inventory
            .iter()
            .find(|slot| slot.item.serial == serial)
            .map(|slot| (slot.item.state, slot.item.props.clone()))
            .unwrap()
    };
    assert_eq!(
        stored(keen.item.serial),
        (7, vec![cs_storage::ItemProperty { id: 1, value: 7 }])
    );
    assert_eq!(
        stored(dull.item.serial),
        (0, vec![cs_storage::ItemProperty { id: 1, value: 3 }])
    );
}

#[tokio::test]
async fn t_isv_11_bot_services_commit_effects_and_secrets_atomically() {
    let mut blade = inventory_slot(0, 1001, 1, 21, 0);
    blade
        .item
        .props
        .push(cs_storage::ItemProperty { id: 1, value: 7 });
    let powder = inventory_slot(1, 2001, 3, 0, 0);
    let spare = inventory_slot(2, 1001, 1, 30, 0);
    let sealed = inventory_slot(3, 1001, 1, 40, 7);
    let mut broke_sealed = sealed.clone();
    broke_sealed.item.serial += 100;
    let other_powder = inventory_slot(4, 2001, 2, 0, 0);
    let (world, ids) = start_world(
        &release(true, false),
        &[
            (
                "Smith",
                &[
                    blade.clone(),
                    powder.clone(),
                    spare.clone(),
                    sealed.clone(),
                    other_powder.clone(),
                ],
                30,
            ),
            ("Broke", std::slice::from_ref(&broke_sealed), 0),
            ("Light", &[], 0),
        ],
    )
    .await;
    let mut smith = Customer::new(&world, "Smith", ids[0]).await;
    let mut broke = Customer::new(&world, "Broke", ids[1]).await;
    let mut light = Customer::new(&world, "Light", ids[2]).await;
    let db = SqliteStorage::open_default(&world.db_path).unwrap();
    let sql = rusqlite::Connection::open(&world.db_path).unwrap();
    let smith_account = db.load_character(smith.id).unwrap().unwrap().account_id.unwrap();
    let broke_account = db.load_character(broke.id).unwrap().unwrap().account_id.unwrap();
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
    broke.bot.ask_trade(smith.entity).unwrap();
    receive(&mut smith.bot, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    smith.open_from_menu(1).await;
    smith.bot.answer_trade(true).unwrap();
    receive(&mut smith.bot, |message| match message {
        ServerMessage::NpcWindowClose(close) => {
            assert_eq!(
                (close.npc, close.window, close.code),
                (smith.npc, NpcWindow::Service, Some(ItemCode::Trading)),
            );
            Some(())
        }
        _ => None,
    })
    .await;
    receive(&mut smith.bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    smith.perform(&[stale], None, ItemCode::Stale).await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Trading)
        .await;
    smith.bot.cancel_trade().unwrap();
    receive(&mut smith.bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == TradePhase::None => Some(()),
        _ => None,
    })
    .await;

    smith.open_from_menu(1).await;
    apply_zone_command(
        &world,
        CombatTestCommand::ItemRestrictions {
            entity: smith.entity,
            locked: Some(blade.place),
        },
    )
    .await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Busy)
        .await;
    apply_zone_command(
        &world,
        CombatTestCommand::ItemRestrictions {
            entity: smith.entity,
            locked: None,
        },
    )
    .await;
    apply_zone_command(&world, CombatTestCommand::MoveNpc(smith.npc, [30.0, 0.0, 5.0])).await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::TooFar)
        .await;
    apply_zone_command(&world, CombatTestCommand::MoveNpc(smith.npc, [6.0, 0.0, 5.0])).await;
    smith.open_from_menu(1).await;

    smith
        .perform(&[spare.clone(), material.clone()], None, ItemCode::NotAllowed)
        .await;
    smith
        .perform(
            &[target.clone(), material.clone(), material.clone()],
            None,
            ItemCode::NotAllowed,
        )
        .await;
    smith
        .perform(
            &[target.clone(), material.clone(), second_material],
            None,
            ItemCode::NotAllowed,
        )
        .await;
    smith
        .perform(&[sealed.clone(), material.clone()], None, ItemCode::NotAllowed)
        .await;
    smith
        .perform(std::slice::from_ref(&target), None, ItemCode::NotAllowed)
        .await;
    let upgrade = [target.clone(), material.clone()];
    let result = smith
        .request(ServiceAction::Preview, &upgrade, None, ItemCode::Ok)
        .await
        .0;
    let preview = result.result.unwrap();
    assert!(preview.pos.is_none());
    assert_eq!(
        (preview.inst.item, preview.inst.durability, result.outcome),
        (1002, 150, 1)
    );
    let (result, updates) = smith
        .request(ServiceAction::Perform, &upgrade, None, ItemCode::Ok)
        .await;
    let upgrade = result.result.unwrap();
    assert_eq!(upgrade.pos, Some(target.pos.clone()));
    assert_eq!(
        (upgrade.inst.item, upgrade.inst.serial, result.outcome),
        (1002, target.serial, 1)
    );
    assert_eq!(updates[0].money, Some(25));
    let saved = db.load_character(smith.id).unwrap().unwrap();
    assert_eq!(saved.state.money, 25);
    assert!(
        saved
            .state
            .inventory
            .iter()
            .any(|slot| slot.item.item == 2001 && slot.item.count == 1)
    );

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

    smith.open_from_menu(12).await;
    smith
        .perform(&[target.clone(), spare.clone()], None, ItemCode::NotAllowed)
        .await;
    smith.open_from_menu(7).await;
    smith.perform(&[], None, ItemCode::NoSpace).await;
    light.open_from_menu(8).await;
    light.perform(&[], None, ItemCode::TooHeavy).await;
    smith.open_from_menu(3).await;
    smith
        .request(
            ServiceAction::Preview,
            std::slice::from_ref(&target),
            None,
            ItemCode::Unavailable,
        )
        .await;
    let grant = smith
        .perform(std::slice::from_ref(&target), None, ItemCode::Ok)
        .await
        .result
        .unwrap();
    assert_eq!(grant.inst.item, 2002);
    assert!((2..=3).contains(&grant.inst.count));
    assert!(grant.pos.is_some());
    assert!(
        !db.load_character(smith.id)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .iter()
            .any(|slot| slot.item.serial == target.serial)
    );

    smith.open_from_menu(4).await;
    smith
        .request(
            ServiceAction::Preview,
            std::slice::from_ref(&spare),
            None,
            ItemCode::Unavailable,
        )
        .await;
    let seal = smith
        .perform(std::slice::from_ref(&spare), None, ItemCode::Ok)
        .await
        .result
        .unwrap();
    assert_eq!(seal.inst.state, 7);
    smith.open_from_menu(11).await;
    smith
        .perform(std::slice::from_ref(&spare), None, ItemCode::NotAllowed)
        .await;

    broke.open_from_menu(5).await;
    broke
        .perform(
            &[staged(&broke_sealed, 0, 1)],
            Some("unfunded"),
            ItemCode::NotEnoughMoney,
        )
        .await;
    assert!(
        db.load_service_secret(broke_account, "break_seal")
            .unwrap()
            .is_none()
    );

    smith.open_from_menu(5).await;
    let pre = smith
        .request(
            ServiceAction::Preview,
            std::slice::from_ref(&spare),
            Some("preview-only"),
            ItemCode::Ok,
        )
        .await
        .0
        .result
        .unwrap();
    assert_eq!(pre.inst.state, 0);
    assert!(
        db.load_service_secret(smith_account, "break_seal")
            .unwrap()
            .is_none()
    );

    sql.execute_batch("CREATE TRIGGER refuse_service BEFORE INSERT ON item_log BEGIN SELECT RAISE(ABORT, 'test write failure'); END;").unwrap();
    smith
        .perform(std::slice::from_ref(&spare), Some("rolled-back"), ItemCode::Other)
        .await;
    sql.execute_batch("DROP TRIGGER refuse_service;").unwrap();
    assert!(
        db.load_service_secret(smith_account, "break_seal")
            .unwrap()
            .is_none()
    );
    let unchanged = db.load_character(smith.id).unwrap().unwrap();
    assert_eq!(unchanged.state.money, 25);
    assert!(
        unchanged
            .state
            .inventory
            .iter()
            .any(|slot| slot.item.serial == spare.serial && slot.item.state == 7)
    );

    let result = smith
        .perform(std::slice::from_ref(&spare), Some("test-secret"), ItemCode::Ok)
        .await;
    let unsealed = result.result.unwrap();
    assert_eq!((unsealed.inst.serial, unsealed.inst.state), (spare.serial, 0));
    let hash = db
        .load_service_secret(smith_account, "break_seal")
        .unwrap()
        .unwrap();
    assert!(hash.as_phc().starts_with("$argon2id$"));
    assert!(cs_storage::password::verify("test-secret", &hash).unwrap());
    let preview = smith
        .request(
            ServiceAction::Preview,
            std::slice::from_ref(&sealed),
            Some("wrong"),
            ItemCode::Requirements,
        )
        .await
        .0;
    assert_eq!(preview.detail.unwrap().text, "items.service.secret_wrong");
    assert_eq!(
        smith
            .request(
                ServiceAction::Preview,
                std::slice::from_ref(&sealed),
                Some("test-secret"),
                ItemCode::Ok
            )
            .await
            .0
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
    smith
        .perform(std::slice::from_ref(&sealed), Some("test-secret"), ItemCode::Ok)
        .await;
    assert_eq!(db.load_character(smith.id).unwrap().unwrap().state.money, 5);

    let audit: i64 = sql.query_row(
        "SELECT count(*) FROM item_log WHERE kind IN ('service_in','service_out') AND (from_context = 'service:5' OR to_context = 'service:5')",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(audit, 6);
    let money: i64 = sql
        .query_row(
            "SELECT sum(money) FROM item_log WHERE kind='service_in'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(money, 25);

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
    apply_zone_command(&world, CombatTestCommand::Kill(smith.entity)).await;
    smith.perform(&[], None, ItemCode::Dead).await;
    world.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_11_bot_preview_and_invalid_result_preserve_seeded_rolls() {
    let blade = inventory_slot(0, 1001, 1, 20, 0);
    let mut sequences = Vec::new();
    for check in [true, false] {
        let (world, ids) = start_world(
            &release(false, false),
            &[("Smith", std::slice::from_ref(&blade), 0)],
        )
        .await;
        let mut smith = Customer::new(&world, "Smith", ids[0]).await;
        if check {
            smith.open(&world, 6).await;
            smith
                .perform(&[staged(&blade, 0, 1)], None, ItemCode::Unavailable)
                .await;
        }
        smith.open(&world, 9).await;
        let mut outcomes = Vec::new();
        for _ in 0..16 {
            if check {
                assert_eq!(
                    smith
                        .request(ServiceAction::Preview, &[], None, ItemCode::Ok)
                        .await
                        .0
                        .outcome,
                    1
                );
            }
            outcomes.push(smith.perform(&[], None, ItemCode::Ok).await.outcome);
        }
        sequences.push(outcomes);
        world.server.shutdown().await.unwrap();
    }
    assert_eq!(sequences[0], sequences[1]);
    assert!(sequences[0].contains(&1) && sequences[0].contains(&2));
}

#[tokio::test]
async fn t_isv_11_bot_custom_secret_policy_leaves_default_storage_unused() {
    let (world, ids) = start_world(&release(false, true), &[("Smith", &[], 0)]).await;
    let mut smith = Customer::new(&world, "Smith", ids[0]).await;
    smith.open(&world, 10).await;
    smith.perform(&[], Some("wrong"), ItemCode::Requirements).await;
    smith.perform(&[], Some("fixture-word"), ItemCode::Ok).await;
    let db = SqliteStorage::open_default(&world.db_path).unwrap();
    let account = db.load_character(smith.id).unwrap().unwrap().account_id.unwrap();
    assert!(db.load_service_secret(account, "custom_text").unwrap().is_none());
    world.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_11_bot_service_currency_updates_stats_before_reply() {
    let (world, ids) = GroundWorld::start_with(
        &release(false, false),
        &[("Smith", &[], 100)],
        service_limits,
        |character| {
            character
                .state
                .stats
                .push(cs_storage::StatValue { id: 45, value: 5 });
        },
    )
    .await;
    let mut smith = Customer::new(&world, "Smith", ids[0]).await;
    smith.open_direct(13).await;
    smith.perform(&[], None, ItemCode::Ok).await;
    let stats = smith.last_stats.as_ref().unwrap();
    assert_eq!(stats.stats.iter().find(|stat| stat.id == 45).unwrap().value, 2);
    smith.perform(&[], None, ItemCode::NotEnoughMoney).await;
    let db = SqliteStorage::open_default(&world.db_path).unwrap();
    let state = db.load_character(smith.id).unwrap().unwrap().state;
    assert_eq!(state.money, 100);
    assert_eq!(state.stats, [cs_storage::StatValue { id: 45, value: 2 }]);
    world.server.shutdown().await.unwrap();
}
