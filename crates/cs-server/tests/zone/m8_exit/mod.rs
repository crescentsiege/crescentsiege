//! T-ISV-16. The M8 exit session over the login and world TLS sockets.

#![allow(
    clippy::panic,
    reason = "identify invalid scenario inputs and unexpected replies"
)]

mod combat;
pub(super) mod drops;
mod fixture;
mod ledger;
mod placement;
pub(super) mod rules;
mod service;

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::{Path, PathBuf},
};

use cs_bot::proto::*;
use cs_formats::table::{RowRef, Value};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_script::{Rng, Side, Value as Arg, profile::RuleLoader};
use cs_server::{
    content::{ContentBundle, ServerProfileSource},
    data::NpcKind,
    server::{CombatTestCommand as Command, CombatTestReply as Reply, Server},
};
use cs_storage::{GmLevel, SqliteStorage, Storage, StorageOwner};
use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile, ItemValue, ItemView};
use tokio::time::timeout;

use super::{
    BuiltRelease, WAIT, login_network,
    m6_exit::{JoinCharacter, join_as, profile_release},
};
use drops::{Draws, DropTables, draw};
use ledger::{Audit, Balance, Item, Peer, Place, check_slots, pos};
use placement::{Layout, Placement};
use rules::Rules;

const WORLD: u16 = 1;
const SEED: u64 = 836_019;
const A: &str = "ExitBuyer";
const B: &str = "ExitTrader";
const HELPER: &str = "ExitGuide";
const DEATHS: usize = 200;
const BUNDLES_TAKEN: usize = 5;

type Replay = Vec<Option<Vec<u8>>>;

#[derive(Clone)]
struct Scenario {
    zone: u16,
    nation: u8,
    class: Option<u16>,
    shop: u32,
    single_shop: Option<u32>,
    repair: u32,
    storage: u32,
    service_npc: u32,
    monster: u32,
    equipment: u32,
    stack: u32,
    single: u32,
    trade: u32,
    target: u32,
    materials: Vec<(u8, u32, u32)>,
    recipe: Option<u32>,
    text: Option<String>,
    level: Option<u16>,
    strike_draws: Option<usize>,
    drop_rate: f64,
}

impl Scenario {
    fn synthetic() -> Self {
        Self {
            zone: 1,
            nation: 1,
            class: None,
            shop: 1,
            single_shop: None,
            repair: 2,
            storage: 3,
            service_npc: 4,
            monster: 5,
            equipment: 1001,
            single: 1002,
            stack: 2001,
            target: 3001,
            trade: 4001,
            materials: vec![(1, 3003, 2)],
            recipe: None,
            text: None,
            level: None,
            strike_draws: None,
            drop_rate: 1.0,
        }
    }

    fn external() -> Self {
        let materials = env::var("CS_M8_EXIT_MATERIALS").unwrap_or_default();
        Self {
            zone: input("CS_M8_EXIT_ZONE"),
            nation: optional("CS_M8_EXIT_NATION").unwrap_or(1),
            class: optional("CS_M8_EXIT_CLASS"),
            shop: input("CS_M8_EXIT_SHOP_NPC"),
            single_shop: optional("CS_M8_EXIT_SINGLE_SHOP_NPC"),
            repair: input("CS_M8_EXIT_REPAIR_NPC"),
            storage: input("CS_M8_EXIT_STORAGE_NPC"),
            service_npc: input("CS_M8_EXIT_SERVICE_NPC"),
            monster: input("CS_M8_EXIT_MONSTER"),
            equipment: input("CS_M8_EXIT_EQUIPMENT"),
            stack: input("CS_M8_EXIT_SHOP_STACK"),
            single: input("CS_M8_EXIT_SHOP_SINGLE"),
            trade: input("CS_M8_EXIT_TRADE_ITEM"),
            target: input("CS_M8_EXIT_SERVICE_ITEM"),
            materials: materials
                .split(',')
                .filter(|row| !row.is_empty())
                .map(|row| {
                    let [role, item, count] = row
                        .split(':')
                        .collect::<Vec<_>>()
                        .try_into()
                        .expect("CS_M8_EXIT_MATERIALS entries must be role:item:count");
                    (
                        role.parse().unwrap(),
                        item.parse().unwrap(),
                        count.parse().unwrap(),
                    )
                })
                .collect(),
            recipe: optional("CS_M8_EXIT_RECIPE"),
            text: env::var("CS_M8_EXIT_SERVICE_TEXT").ok(),
            level: optional("CS_M8_EXIT_LEVEL"),
            strike_draws: optional("CS_M8_EXIT_STRIKE_DRAWS"),
            drop_rate: f64::from(optional::<f32>("CS_M8_EXIT_DROP_RATE").unwrap_or(1.0)),
        }
    }
}

fn optional<T: std::str::FromStr>(key: &str) -> Option<T> {
    env::var_os(key).map(|value| {
        value
            .to_str()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("{key} must be numeric"))
    })
}

fn input<T: std::str::FromStr>(key: &str) -> T {
    optional(key).unwrap_or_else(|| panic!("{key} must be set"))
}

fn rows<'a>(content: &'a ContentBundle, table: &str) -> impl Iterator<Item = RowRef<'a>> {
    content
        .tables
        .get(table)
        .into_iter()
        .flat_map(|table| table.rows())
}

fn number(value: Option<Value<'_>>) -> u32 {
    u32::try_from(uint(value).expect("expected an unsigned profile column")).unwrap()
}

fn uint(value: Option<Value<'_>>) -> Option<u64> {
    match value {
        Some(Value::UInt(value)) => Some(value),
        _ => None,
    }
}

fn name(value: Option<Value<'_>>) -> &str {
    match value {
        Some(Value::Enum { name, .. } | Value::Str(name)) => name,
        _ => panic!("expected a profile enum or string, got {value:?}"),
    }
}

fn records(value: Option<Value<'_>>) -> Vec<Value<'_>> {
    let Some(Value::List(items)) = value else {
        panic!("expected a profile list")
    };
    items
}

fn field<'a>(value: &Value<'a>, key: &str) -> Option<Value<'a>> {
    value
        .record_fields()?
        .find_map(|(name, value)| (name == key).then(|| value.clone()))
}

fn column(item: ItemView<'_>, key: &str) -> u32 {
    item.get(key).and_then(|value| value.as_u32()).unwrap_or_default()
}

fn price(item: ItemView<'_>) -> u64 {
    match item.get("price") {
        Some(ItemValue::UInt(value)) => value,
        other => panic!("expected a combined item price, got {other:?}"),
    }
}

async fn receive<T>(bot: &mut Peer, mut accept: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            let message = bot.read().await;
            match &message {
                ServerMessage::ItemResult(result) => assert_eq!(result.code, ItemCode::Ok, "{result:?}"),
                ServerMessage::ServiceResult(result) => assert_eq!(result.code, ItemCode::Ok, "{result:?}"),
                ServerMessage::NpcWindowClose(close) => assert!(
                    matches!(close.code, None | Some(ItemCode::Ok) | Some(ItemCode::Trading)),
                    "{close:?}"
                ),
                _ => (),
            }
            if let Some(value) = accept(message) {
                return value;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {}", std::any::type_name::<T>()))
}

async fn gm(bot: &mut Peer, command: &str) {
    bot.gm_command(command).unwrap();
    let result = receive(bot, |reply| match reply {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{command}: {result:?}");
}

async fn item_ok(bot: &mut Peer, seq: u16) {
    let result = receive(bot, |reply| match reply {
        ServerMessage::ItemResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((result.seq, result.code), (seq, ItemCode::Ok));
}

async fn window<T>(
    bot: &mut Peer,
    content: &ContentBundle,
    npc: &Npc,
    action: &str,
    mut open: impl FnMut(ServerMessage) -> Option<T>,
) -> T {
    enum Opening<T> {
        Window(T),
        Menu(NpcMenu),
        QuestList(NpcQuestList),
    }

    bot.send(ClientMessage::Interact(Interact { target: npc.id }))
        .unwrap();
    let mut seen = BTreeSet::new();
    let mut continued_quests = false;
    loop {
        let reply = receive(bot, |reply| match reply {
            ServerMessage::NpcMenu(menu) => Some(Opening::Menu(menu)),
            ServerMessage::NpcQuestList(list) => Some(Opening::QuestList(list)),
            reply => open(reply).map(Opening::Window),
        })
        .await;
        match reply {
            Opening::Window(opened) => return opened,
            Opening::Menu(menu) => {
                assert_eq!(menu.npc, npc.id);
                let menu = menu.menu;
                assert!(seen.insert(menu), "NPC menu cycle for {action}");
                let route = menu_route(content, menu, action, &mut BTreeSet::new())
                    .unwrap_or_else(|| panic!("NPC {} menu {menu} has no {action} choice", npc.template));
                bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice {
                    npc: npc.id,
                    menu,
                    choice: route,
                }))
                .unwrap();
            }
            Opening::QuestList(list) => {
                assert_eq!(list.npc, npc.id);
                assert!(
                    list.more,
                    "NPC {} quest list has no {action} continuation",
                    npc.template
                );
                assert!(!continued_quests, "NPC {} repeated the quest list", npc.template);
                continued_quests = true;
                bot.send(ClientMessage::NpcQuestChoose(NpcQuestChoose {
                    npc: npc.id,
                    quest: 0,
                }))
                .unwrap();
            }
        }
    }
}

fn menu_route(content: &ContentBundle, menu: u16, target: &str, seen: &mut BTreeSet<u16>) -> Option<u8> {
    if !seen.insert(menu) {
        return None;
    }
    let row = content.tables.get("npc_menus")?.get(u32::from(menu))?;
    for (index, choice) in records(row.get("choices")).iter().enumerate() {
        if field(choice, "shown") != Some(Value::Bool(true))
            || field(choice, "enabled") != Some(Value::Bool(true))
        {
            continue;
        }
        let action = field(choice, "action");
        let action = name(action);
        let reaches_target = action == target
            || (action == "menu"
                && menu_route(
                    content,
                    u16::try_from(number(field(choice, "arg"))).unwrap(),
                    target,
                    seen,
                )
                .is_some());
        if reaches_target {
            return u8::try_from(index).ok();
        }
    }
    None
}

#[derive(Clone, Copy)]
struct Npc {
    id: EntityId,
    template: u32,
    position: [f32; 3],
}

impl Npc {
    async fn find(server: &Server, zone: u16, template: u32) -> Option<Self> {
        match server
            .test_combat(WORLD, zone, Command::SpawnedNpc(template))
            .await
        {
            Some(Reply::NpcSpawn {
                id,
                kind: NpcKind::Npc,
                position,
                ..
            }) => Some(Self {
                id,
                template,
                position,
            }),
            None => None,
            other => panic!("expected an NPC spawn for template {template}, got {other:?}"),
        }
    }
}

struct Session<'a> {
    server: &'a Server,
    content: &'a ContentBundle,
    catalog: ItemCatalog,
    layout: Layout,
    scenario: &'a Scenario,
    helper: Peer,
    a: Peer,
    b: Peer,
    a_balance: Balance,
    b_balance: Balance,
    storage_owner: StorageOwner,
    storage_balance: Balance,
    audit: Audit,
    rules: Rules,
    spawned_headings: Vec<f32>,
    seq: u16,
    external: bool,
}

impl Session<'_> {
    async fn prepare_npc(&mut self, prepared: &mut BTreeMap<u32, Npc>, template: u32) -> Npc {
        if let Some(&npc) = prepared.get(&template) {
            return npc;
        }
        let npc = if let Some(npc) = Npc::find(self.server, self.scenario.zone, template).await {
            npc
        } else {
            assert!(self.external, "synthetic NPC {template} must be present");
            gm(&mut self.helper, &format!("spawn {template}")).await;
            let spawn = receive(&mut self.a, |message| match message {
                ServerMessage::EntitySpawn(spawn)
                    if spawn.kind == EntityKind::Npc && spawn.template == template =>
                {
                    Some(spawn)
                }
                _ => None,
            })
            .await;
            assert_eq!(spawn.position, self.a.position, "helper-spawned NPC position");
            self.spawned_headings.push(spawn.heading);
            Npc {
                id: spawn.id,
                template,
                position: spawn.position,
            }
        };
        prepared.insert(template, npc);
        npc
    }

    async fn entity(&self, id: EntityId) -> Arg {
        let Some(Reply::RuleEntity(entity)) = self
            .server
            .test_combat(WORLD, self.scenario.zone, Command::RuleEntity(id))
            .await
        else {
            panic!("missing rule view for entity {id}");
        };
        entity
    }

    async fn buyer(&self, rule: &str) -> Arg {
        if self.rules.is_scripted(rule) {
            self.entity(self.a.id).await
        } else {
            Arg::Nil
        }
    }

    fn seq(&mut self) -> u16 {
        self.seq += 1;
        self.seq
    }

    fn config(&self, key: &str, default: u64) -> u64 {
        self.content
            .profile
            .int(key)
            .map_or(default, |value| u64::try_from(value).unwrap())
    }

    async fn check(&mut self, step: &str) {
        self.a_balance
            .check(&mut self.a, &self.catalog, &self.layout, step)
            .await;
        self.b_balance
            .check(&mut self.b, &self.catalog, &self.layout, step)
            .await;
        if self.rules.is_scripted("carry_capacity") {
            for peer in [&self.a, &self.b] {
                let expected = self
                    .rules
                    .evaluate("carry_capacity", &[self.entity(peer.id).await]);
                assert_eq!(
                    u64::from(peer.capacity()),
                    rules::unsigned(expected),
                    "{step}: capacity for {}",
                    peer.state.name
                );
            }
        }
    }

    async fn raise_level(&mut self, level: u16) {
        if level > self.a.level {
            gm(&mut self.helper, &format!("level {level} {A}")).await;
            self.check("GM level").await;
            assert_eq!(self.a.level, level, "GM level notification");
        }
    }

    fn placement<'a>(&'a self, player: &'a Arg) -> Placement<'a> {
        Placement {
            layout: &self.layout,
            catalog: &self.catalog,
            content: self.content,
            rules: &self.rules,
            player,
        }
    }

    async fn give(&mut self, name: &str, number: u32, count: u32) -> Place {
        let (id, before) = if name == A {
            (self.a.id, &self.a_balance.carried)
        } else {
            (self.b.id, &self.b_balance.carried)
        };
        let player = self.entity(id).await;
        let item = Item::new(&self.catalog, number, count);
        let (planned, added) = self
            .placement(&player)
            .put(before, item)
            .expect("GM give needs bag space");
        let [(place, added)] = added[..] else {
            panic!("choose GM inputs that fit a single stack");
        };
        assert_eq!(added, count);
        gm(&mut self.helper, &format!("give {number} {count} {name}")).await;
        if name == A {
            self.a_balance.carried = planned;
        } else {
            self.b_balance.carried = planned;
        }
        self.check("GM give").await;
        let acquired = if name == A {
            self.a_balance.carried[&place]
        } else {
            self.b_balance.carried[&place]
        };
        self.audit
            .transfer("gm", "", name, Some(Item { count, ..acquired }), 0);
        place
    }

    async fn fund(&mut self) {
        let cap = self.config("inventory.money_max", cs_storage::MAX_ITEM_MONEY);
        let budget = (cap / 3).min(1_000_000);
        for (name, amount) in [(A, budget), (B, budget / 2)] {
            gm(&mut self.helper, &format!("money {amount} {name}")).await;
            if name == A {
                self.a_balance.money = amount;
            } else {
                self.b_balance.money = amount;
            }
            self.audit.transfer("gm", "", name, None, amount);
            self.check("GM money").await;
        }
    }

    async fn relocate(&mut self, position: [f32; 3]) {
        if self.external {
            let [x, _, z] = position;
            gm(&mut self.helper, &format!("goto {} {x} {z}", self.scenario.zone)).await;
            gm(&mut self.helper, &format!("summon {A}")).await;
            receive(&mut self.a, |message| {
                matches!(message, ServerMessage::Teleport(_)).then_some(())
            })
            .await;
        }
    }

    async fn summon_trader(&mut self) {
        gm(&mut self.helper, &format!("summon {B}")).await;
        receive(&mut self.b, |message| {
            matches!(message, ServerMessage::Teleport(_)).then_some(())
        })
        .await;
        self.b.sync().await;
    }

    async fn shop_tax(&self, shop: &ShopOpen) -> i16 {
        let character = self.buyer("shop_tax").await;
        let nation = rows(self.content, "zones")
            .find(|row| number(row.get("id")) == u32::from(self.scenario.zone))
            .map_or(0, |row| number(row.get("tax_nation")));
        let (kind, rate) =
            if nation != 0 && rows(self.content, "nations").any(|row| number(row.get("id")) == nation) {
                let maximum = self.content.profile.int("ruler.tax_max").unwrap_or(10);
                let rate = self.content.profile.int("ruler.tax_default").unwrap_or(0);
                ("nation", rate.min(maximum) as i16)
            } else {
                ("none", 0)
            };
        self.rules
            .call("shop_tax", || {
                let row = rows(self.content, "shops")
                    .find(|row| number(row.get("id")) == shop.shop)
                    .unwrap();
                let tax = Arg::record([("kind", Arg::enum_name(kind)), ("rate", Arg::Int(rate.into()))]);
                vec![character, rules::shop_view(row), tax]
            })
            .map_or(rate, |value| i16::try_from(value.as_int().unwrap()).unwrap())
    }

    async fn buy_price(&self, item: u32, listing: RowRef<'_>, shop: &ShopOpen, tax: i16) -> u64 {
        let view = self.catalog.resolve(item).unwrap();
        let character = self.buyer("buy_price").await;
        self.rules
            .call("buy_price", || {
                vec![
                    character,
                    rules::item_view(self.content, view, Item::new(&self.catalog, item, 1)),
                    rules::listing(listing, shop.currency),
                    Arg::Int(tax.into()),
                ]
            })
            .map_or_else(
                || {
                    let base = uint(listing.get("price")).unwrap_or_else(|| price(view));
                    let tax_factor = u128::try_from(100 + i32::from(tax)).unwrap();
                    u64::try_from(u128::from(base) * tax_factor / 100).unwrap()
                },
                rules::unsigned,
            )
    }

    fn shop_listing(&self, shop: u32, entry: &ShopEntry) -> RowRef<'_> {
        let row = rows(self.content, "shop_items")
            .find(|row| {
                number(row.get("shop")) == shop
                    && number(row.get("page")) == u32::from(entry.page)
                    && number(row.get("place")) == u32::from(entry.place)
            })
            .expect("shop listing");
        assert_eq!(number(row.get("item")), entry.item);
        row
    }

    async fn open_shop(&mut self, npc: &Npc, purchases: &[u32]) -> ShopOpen {
        let opened = window(&mut self.a, self.content, npc, "shop", |message| match message {
            ServerMessage::ShopOpen(open) => Some(open),
            _ => None,
        })
        .await;
        assert_eq!((opened.npc, opened.currency), (npc.id, 0));
        self.check("shop open").await;
        let tax = self.shop_tax(&opened).await;
        assert_eq!(opened.tax_percent, tax, "shop tax for {}", opened.shop);
        for &item in purchases {
            let entry = shop_entry(&opened, item);
            let listing = self.shop_listing(opened.shop, entry);
            assert_eq!(
                entry.price,
                self.buy_price(item, listing, &opened, tax).await,
                "shop quote for {item}"
            );
        }
        opened
    }

    async fn buy(&mut self, npc: &Npc, opened: &ShopOpen, item: u32, count: u32) -> Place {
        let entry = shop_entry(opened, item);
        let listing = self.shop_listing(opened.shop, entry);
        let unit = self
            .buy_price(item, listing, opened, self.shop_tax(opened).await)
            .await;
        let mut instance = Item::new(&self.catalog, item, count);
        if let Some(grant) = &opened.grant {
            assert_eq!(grant.lifetime, 0, "select a shop with permanent items");
            instance.state = grant.state;
        }
        let player = self.entity(self.a.id).await;
        let place = self
            .placement(&player)
            .empty_in_bags(instance, &self.a_balance.carried)
            .expect("shop purchase needs an accepting empty bag place");
        let seq = self.seq();
        self.a
            .send(ClientMessage::ShopBuy(ShopBuy {
                seq,
                npc: npc.id,
                shop: opened.shop,
                item,
                count,
                to: Some(pos(place)),
                price: unit,
                page: entry.page,
                place: entry.place,
            }))
            .unwrap();
        item_ok(&mut self.a, seq).await;
        assert!(self.a_balance.carried.insert(place, instance).is_none());
        let total = unit * u64::from(count);
        self.a_balance.money -= total;
        self.check("shop buy").await;
        self.audit.transfer(
            "buy",
            &format!("npc:{}", npc.template),
            A,
            Some(self.a_balance.carried[&place]),
            total,
        );
        place
    }

    async fn shop_and_repair(&mut self, shop: &Npc, single_shop: &Npc, repair: &Npc) -> Place {
        let stack_number = self.scenario.stack;
        let single_number = self.scenario.single;
        let (stack, single) = if shop.id == single_shop.id {
            let opened = self.open_shop(shop, &[stack_number, single_number]).await;
            let stack = self.buy(shop, &opened, stack_number, 2).await;
            let single = self.buy(shop, &opened, single_number, 1).await;
            (stack, single)
        } else {
            let opened = self.open_shop(shop, &[stack_number]).await;
            let stack = self.buy(shop, &opened, stack_number, 2).await;
            self.close_window(shop.id, NpcWindow::Shop);
            self.relocate(single_shop.position).await;
            let opened = self.open_shop(single_shop, &[single_number]).await;
            let single = self.buy(single_shop, &opened, single_number, 1).await;
            self.summon_trader().await;
            (stack, single)
        };
        let single_view = self.catalog.resolve(self.scenario.single).unwrap();
        let Some(ItemValue::List(slots)) = single_view.get("slots") else {
            panic!("the shop single needs an equipment slot")
        };
        let slot = u8::try_from(number(slots.first().cloned())).unwrap();
        let shown = self.catalog.slots().get(slot).unwrap().shown;
        let worn = (self.layout.worn, u16::from(slot));
        let instance = self.a_balance.carried.remove(&single).unwrap();
        self.send_move(single, worn, instance).await;
        assert!(self.a_balance.carried.insert(worn, instance).is_none());
        if shown {
            let entity = self.a.id;
            let looks = receive(&mut self.b, |message| match message {
                ServerMessage::EntityLooks(looks) if looks.id == entity => Some(looks),
                _ => None,
            })
            .await;
            assert!(
                looks
                    .equipment
                    .iter()
                    .any(|entry| entry.slot == slot && entry.item == self.scenario.single),
                "{looks:?}"
            );
        }

        self.check("equip bought item").await;
        if shop.id != single_shop.id {
            self.close_window(single_shop.id, NpcWindow::Shop);
            self.relocate(shop.position).await;
            self.summon_trader().await;
            self.open_shop(shop, &[]).await;
        }

        let character = self.buyer("sell_price").await;
        let original = self.a_balance.carried[&stack];
        let view = self.catalog.resolve(original.number).unwrap();
        let base = price(view);
        let refund = self
            .rules
            .call("sell_price", || {
                vec![
                    character,
                    rules::item_view(self.content, view, original),
                    rules::instance_view(original),
                ]
            })
            .map_or_else(
                || (base / self.config("shop.sell_divisor", 4)).max(u64::from(base != 0)),
                rules::unsigned,
            );
        let sold = Item { count: 1, ..original };
        let seq = self.seq();
        self.a
            .send(ClientMessage::ShopSell(ShopSell {
                seq,
                npc: shop.id,
                at: pos(stack),
                serial: sold.serial,
                count: 1,
                price: refund,
            }))
            .unwrap();
        item_ok(&mut self.a, seq).await;
        self.a_balance.carried.get_mut(&stack).unwrap().count -= 1;
        self.a_balance.money += refund;
        self.audit
            .transfer("sell", A, &format!("npc:{}", shop.template), Some(sold), refund);
        self.check("shop sell").await;
        self.close_window(shop.id, NpcWindow::Shop);

        let max = self.a_balance.carried[&worn].durability;
        assert!(max > 1);
        gm(&mut self.helper, &format!("durability {slot} {} {A}", max / 2)).await;
        self.a_balance.carried.get_mut(&worn).unwrap().durability = max / 2;
        self.check("GM durability").await;

        self.relocate(repair.position).await;
        let opened = window(
            &mut self.a,
            self.content,
            repair,
            "repair",
            |message| match message {
                ServerMessage::RepairOpen(open) => Some(open),
                _ => None,
            },
        )
        .await;
        let percent = self
            .content
            .server_data
            .npc(repair.template)
            .unwrap()
            .combat
            .repair_percent;
        assert_eq!((opened.npc, opened.price_percent), (repair.id, percent));
        self.check("repair open").await;
        let character = self.buyer("repair_price").await;
        let view = self.catalog.resolve(self.scenario.single).unwrap();
        let instance = self.a_balance.carried[&worn];
        let charge = self
            .rules
            .call("repair_price", || {
                vec![
                    character,
                    rules::item_view(self.content, view, instance),
                    rules::instance_view(instance),
                    cs_script::Value::Int(percent.into()),
                ]
            })
            .map_or_else(
                || {
                    u64::try_from(
                        (u128::from(price(view))
                            * u128::from(max - instance.durability)
                            * u128::from(percent))
                        .div_ceil(u128::from(max) * 100 * u128::from(self.config("repair.divisor", 2))),
                    )
                    .unwrap()
                },
                rules::unsigned,
            );
        let seq = self.seq();
        let item = self.a_balance.carried.get_mut(&worn).unwrap();
        self.a
            .send(ClientMessage::Repair(Repair {
                seq,
                npc: repair.id,
                at: pos(worn),
                serial: item.serial,
                price: charge,
            }))
            .unwrap();
        item_ok(&mut self.a, seq).await;
        self.a_balance.money -= charge;
        item.durability = max;
        self.audit.transfer(
            "repair",
            A,
            &format!("npc:{}", repair.template),
            Some(*item),
            charge,
        );
        self.check("repair").await;
        self.close_window(repair.id, NpcWindow::Repair);
        stack
    }

    fn close_window(&self, npc: EntityId, window: NpcWindow) {
        self.a
            .send(ClientMessage::NpcWindowClose(NpcWindowClose {
                npc,
                window,
                code: None,
                detail: None,
            }))
            .unwrap();
    }

    async fn send_move(&mut self, from: Place, to: Place, item: Item) {
        let seq = self.seq();
        self.a
            .move_item(ItemMove {
                seq,
                from: pos(from),
                to: pos(to),
                serial: item.serial,
                count: 0,
            })
            .unwrap();
        item_ok(&mut self.a, seq).await;
    }

    async fn check_storage(&mut self, step: &str) {
        self.check(step).await;
        let opened = self.a.storage.take().expect("expected a storage snapshot");
        assert_eq!(opened.money, self.storage_balance.money, "{step}: storage money");
        check_slots(&mut self.storage_balance.carried, &opened.slots, step);
    }

    async fn storage(&mut self, npc: &Npc, at: Place) -> (u8, Place) {
        self.relocate(npc.position).await;
        let character = self.buyer("storage_open").await;
        let fee = self.rules.call("storage_open", || vec![character]).map_or_else(
            || self.config("storage.open_fee", 0),
            |outcome| {
                assert_eq!(
                    outcome.field("code").as_ref().and_then(Arg::as_str),
                    Some("ok"),
                    "storage rule"
                );
                rules::unsigned(outcome.field("fee").unwrap())
            },
        );
        let opened = window(
            &mut self.a,
            self.content,
            npc,
            "storage",
            |message| match message {
                ServerMessage::StorageOpen(open) => Some(open),
                _ => None,
            },
        )
        .await;
        assert_eq!((opened.npc, opened.money), (npc.id, 0));
        assert!(opened.slots.is_empty());
        let context = match self.storage_owner {
            StorageOwner::Account(world, account) => format!("storage:account:{world}:{}", account.0),
            StorageOwner::Character(_) => "storage:character".into(),
        };

        self.a_balance.money -= fee;
        if fee != 0 {
            self.audit
                .transfer("fee", A, &format!("npc:{}", npc.template), None, fee);
        }
        self.check_storage("storage open").await;
        let item = self.a_balance.carried[&at];
        let player = self.entity(self.a.id).await;
        let storage = self
            .placement(&player)
            .empty_in_area(opened.area, item, &self.storage_balance.carried)
            .expect("storage needs an accepting empty place");
        self.send_move(at, storage, item).await;
        self.a_balance.carried.remove(&at);
        self.storage_balance.carried.insert(storage, item);
        self.audit.transfer("store", A, &context, Some(item), 0);
        self.check_storage("store item").await;
        let player = self.entity(self.a.id).await;
        let placement = self.placement(&player);
        let bags = &self.a_balance.carried;
        let returned = if self.layout.exists(at, &self.catalog, bags) && placement.accepts(at, item, bags) {
            at
        } else {
            placement
                .empty_in_bags(item, bags)
                .expect("storage withdrawal needs an accepting bag place")
        };
        self.send_move(storage, returned, item).await;
        self.storage_balance.carried.remove(&storage);
        self.a_balance.carried.insert(returned, item);
        self.audit.transfer("withdraw", &context, A, Some(item), 0);
        self.check_storage("withdraw item").await;

        let amount = 17;
        let seq = self.seq();
        self.a
            .move_money(MoneyMove {
                seq,
                from: MoneyPlace::Carried,
                to: MoneyPlace::Storage,
                amount,
            })
            .unwrap();
        item_ok(&mut self.a, seq).await;
        self.a_balance.money -= amount;
        self.storage_balance.money += amount;
        self.audit.transfer("store", A, &context, None, amount);
        self.check_storage("deposit money").await;
        self.close_window(npc.id, NpcWindow::Storage);
        self.check("storage close").await;
        (storage.0, returned)
    }
}

fn shop_entry(shop: &ShopOpen, item: u32) -> &ShopEntry {
    shop.entries
        .iter()
        .find(|entry| entry.item == item)
        .expect("configured shop item must be offered")
}

async fn trade_state(bot: &mut Peer, phase: TradePhase, reason: Option<TradeReason>) -> TradeState {
    let state = receive(bot, |message| match message {
        ServerMessage::TradeState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!((state.state, state.reason), (phase, reason), "{state:?}");
    state
}

async fn offer(bot: &mut Peer, side: TradeSide, expected: Item, money: u64) {
    let offer = receive(bot, |message| match message {
        ServerMessage::TradeOffers(offer) => Some(offer),
        _ => None,
    })
    .await;
    assert_eq!((offer.side, offer.money), (side, money));
    let [entry] = offer.items.as_slice() else {
        panic!("expected one offered item: {offer:?}")
    };
    assert_eq!(
        (entry.index, entry.inst.serial, entry.inst.item, entry.inst.count),
        (0, expected.serial, expected.number, expected.count)
    );
}

impl Session<'_> {
    async fn trade(&mut self, shop: &Npc, left: Place, right: Place) {
        self.relocate(shop.position).await;
        if self.rules.is_scripted("trade_allowed") {
            let allowed = self.rules.evaluate(
                "trade_allowed",
                &[self.entity(self.a.id).await, self.entity(self.b.id).await],
            );
            assert!(
                allowed
                    .as_bool()
                    .or_else(|| allowed.field("allowed")?.as_bool())
                    .unwrap_or(false),
                "trade rule"
            );
        }
        self.a.ask_trade(self.b.id).unwrap();
        assert_eq!(
            trade_state(&mut self.a, TradePhase::Waiting, None)
                .await
                .partner
                .unwrap()
                .id,
            self.b.id
        );
        // specs/32: the target's asked state comes before `TradeAsked`.
        assert_eq!(
            trade_state(&mut self.b, TradePhase::Asked, None)
                .await
                .partner
                .unwrap()
                .id,
            self.a.id
        );
        let asked = receive(&mut self.b, |message| match message {
            ServerMessage::TradeAsked(asked) => Some(asked),
            _ => None,
        })
        .await;
        assert_eq!((asked.from, asked.name.as_str()), (self.a.id, A));
        self.check("trade invitation").await;

        self.b.answer_trade(true).unwrap();
        trade_state(&mut self.a, TradePhase::Open, None).await;
        trade_state(&mut self.b, TradePhase::Open, None).await;
        self.check("trade open").await;
        let a_item = self.a_balance.carried[&left];
        let b_item = self.b_balance.carried[&right];
        assert_eq!((a_item.count, b_item.count), (1, 1));
        let a_money = 11;
        let b_money = 7;
        for (is_a, place, item, amount) in [(true, left, a_item, a_money), (false, right, b_item, b_money)] {
            let item_seq = self.seq();
            let money_seq = self.seq();
            let (own, partner) = if is_a {
                (&mut self.a, &mut self.b)
            } else {
                (&mut self.b, &mut self.a)
            };
            own.offer_trade(TradeOffer {
                seq: item_seq,
                at: pos(place),
                serial: item.serial,
                count: 1,
            })
            .unwrap();
            offer(own, TradeSide::Own, item, 0).await;
            item_ok(own, item_seq).await;
            offer(partner, TradeSide::Partner, item, 0).await;
            self.check("trade item offer").await;

            let (own, partner) = if is_a {
                (&mut self.a, &mut self.b)
            } else {
                (&mut self.b, &mut self.a)
            };
            own.move_money(MoneyMove {
                seq: money_seq,
                from: MoneyPlace::Carried,
                to: MoneyPlace::Trade,
                amount,
            })
            .unwrap();
            offer(own, TradeSide::Own, item, amount).await;
            item_ok(own, money_seq).await;
            offer(partner, TradeSide::Partner, item, amount).await;
            self.check("trade money offer").await;
        }
        self.a.decide_trade().unwrap();
        let own = trade_state(&mut self.a, TradePhase::Open, None).await;
        let partner = trade_state(&mut self.b, TradePhase::Open, None).await;
        assert!(own.decided_self && !own.decided_partner && !partner.decided_self && partner.decided_partner);
        self.check("first trade decision").await;
        let a_player = self.entity(self.a.id).await;
        let b_player = self.entity(self.b.id).await;
        self.b.decide_trade().unwrap();
        trade_state(&mut self.a, TradePhase::None, Some(TradeReason::Done)).await;
        trade_state(&mut self.b, TradePhase::None, Some(TradeReason::Done)).await;

        self.a_balance.carried.remove(&left);
        self.b_balance.carried.remove(&right);
        self.a_balance.carried = self
            .placement(&a_player)
            .put(&self.a_balance.carried, b_item)
            .expect("A needs space for the trade")
            .0;
        self.b_balance.carried = self
            .placement(&b_player)
            .put(&self.b_balance.carried, a_item)
            .expect("B needs space for the trade")
            .0;
        self.a_balance.money = self.a_balance.money - a_money + b_money;
        self.b_balance.money = self.b_balance.money - b_money + a_money;
        // ISV-110 (Q-1700): `trade_out` for the giver and `trade_in` for the receiver of each.
        for (from, to, item, amount) in [(A, B, a_item, a_money), (B, A, b_item, b_money)] {
            for kind in ["trade_out", "trade_in"] {
                self.audit.transfer(kind, from, to, Some(item), 0);
                self.audit.transfer(kind, from, to, None, amount);
            }
        }
        self.check("trade commit").await;
    }

    async fn service(
        &mut self,
        npc: &Npc,
        target: Place,
        materials: &[(u8, Place, u32)],
        plan: service::Plan<'_>,
    ) {
        let row = plan.service;
        let recipe = plan.recipe;
        let service = u16::try_from(number(row.get("id"))).unwrap();
        assert_eq!(number(row.get("currency")), 0, "select a service paid with money");
        self.relocate(npc.position).await;
        let opened = window(
            &mut self.a,
            self.content,
            npc,
            "service",
            |message| match message {
                ServerMessage::ServiceOpen(open) => Some(open),
                _ => None,
            },
        )
        .await;
        assert_eq!((opened.npc, opened.service), (npc.id, service));
        self.check("service open").await;

        let staged: Vec<_> = std::iter::once((0, target, 1))
            .chain(materials.iter().copied())
            .collect();
        // ISV-082 charges the selected recipe's fixed fee.
        let cost = uint(recipe.get("cost")).unwrap();
        let rng = Rng::seeded(zone_seed(self.scenario.zone));
        let player = self.entity(self.a.id).await;
        let success = self
            .rules
            .call("service_outcome", || {
                let inputs = staged
                    .iter()
                    .map(|&(role, place, count)| {
                        let item = Item {
                            count,
                            ..self.a_balance.carried[&place]
                        };
                        let view = self.catalog.resolve(item.number).unwrap();
                        cs_script::Value::record([
                            ("role", cs_script::Value::Int(role.into())),
                            ("item", rules::item_view(self.content, view, item)),
                        ])
                    })
                    .collect();
                vec![
                    rules::row_view(row),
                    rules::row_view(recipe),
                    cs_script::Value::List(inputs),
                    player.clone(),
                    cs_script::Value::Rng(rng.clone()),
                ]
            })
            .map_or_else(
                || draw(&rng, 1, 1_000_000) <= u64::from(number(recipe.get("chance"))),
                |output| output.field("success") == Some(cs_script::Value::Bool(true)),
            );
        let branch = recipe.get(if success { "success" } else { "failure" }).unwrap();
        let outcome = u8::try_from(number(field(&branch, "outcome"))).unwrap();
        let action = name(field(&branch, "target"));
        let consumes: Vec<_> = records(field(&branch, "consume"))
            .into_iter()
            .map(|value| number(Some(value)))
            .collect();
        let new_state = uint(field(&branch, "set_state")).map(|value| u8::try_from(value).unwrap());
        let modifies = action != "keep" || new_state.is_some();
        let original = self.a_balance.carried[&target];
        let inputs = staged
            .iter()
            .map(|&(role, place, count)| ServiceInput {
                role,
                pos: pos(place),
                serial: self.a_balance.carried[&place].serial,
                count,
            })
            .collect();

        let seq = self.seq();
        self.a
            .send(ClientMessage::ServiceRequest(ServiceRequest {
                seq,
                npc: npc.id,
                service,
                action: ServiceAction::Perform,
                inputs,
                text: self.scenario.text.clone(),
            }))
            .unwrap();
        let result = receive(&mut self.a, |message| match message {
            ServerMessage::ServiceResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(
            (
                result.seq,
                result.action,
                result.service,
                result.code,
                result.outcome
            ),
            (seq, ServiceAction::Perform, service, ItemCode::Ok, outcome)
        );
        let context = format!("service:{service}");
        let mut audit_rows = 0;
        for (role, place, count) in staged {
            if (role == 0 && modifies) || consumes.contains(&u32::from(role)) {
                let item = self.a_balance.carried.get_mut(&place).unwrap();
                self.audit
                    .transfer("service_in", A, &context, Some(Item { count, ..*item }), 0);
                item.count -= count;
                if item.count == 0 {
                    self.a_balance.carried.remove(&place);
                }
                audit_rows += 1;
            }
        }
        let mut result_place = None;
        if modifies && action != "remove" {
            assert_eq!(original.count, 1, "service target must be a single item");
            let mut changed = original;
            if action == "change" {
                changed.number = uint(field(&branch, "change_to")).map_or_else(
                    || {
                        let Some(Value::Int(delta)) = field(&branch, "change_delta") else {
                            unreachable!()
                        };
                        original
                            .number
                            .checked_add_signed(i32::try_from(delta).unwrap())
                            .unwrap()
                    },
                    |number| u32::try_from(number).unwrap(),
                );
                let max = column(self.catalog.resolve(changed.number).unwrap(), "durability_max");
                changed.durability = if field(&branch, "full_durability") == Some(Value::Bool(true)) {
                    max
                } else {
                    original.durability.min(max)
                };
            }
            if let Some(state) = new_state {
                changed.state = state;
            }
            assert!(
                self.placement(&player)
                    .accepts(target, changed, &self.a_balance.carried),
                "service replacement must fit the target place"
            );
            assert!(self.a_balance.carried.insert(target, changed).is_none());
            result_place = Some(target);
            self.audit.transfer("service_out", &context, A, Some(changed), 0);
            audit_rows += 1;
        }
        let mut grants = Vec::new();
        if let Some(table) = uint(field(&branch, "grant_table")) {
            let tables = DropTables::read(self.content);
            let definition = self.content.server_data.npc(npc.template).unwrap();
            let mut draws = Draws::new(
                &rng,
                1.0,
                definition.template.level,
                self.scenario.nation,
                &self.rules,
            );
            if self.rules.is_scripted("produce_item") {
                draws.source = Some((
                    self.entity(npc.id).await,
                    rules::owner(self.a.character, self.scenario.nation),
                ));
            }
            for (item, count) in tables.roll(&mut draws, u32::try_from(table).unwrap()) {
                if item == 0 || count == 0 {
                    continue;
                }
                let template = Item::new(&self.catalog, item, count);
                let (planned, added) = self
                    .placement(&player)
                    .put(&self.a_balance.carried, template)
                    .expect("service grant needs bag space");
                self.a_balance.carried = planned;
                for (place, delta) in added {
                    result_place.get_or_insert(place);
                    grants.push((place, delta));
                    audit_rows += 1;
                }
            }
        }
        if cost != 0 || audit_rows == 0 {
            self.audit.transfer("service_in", A, &context, None, cost);
        }
        self.a_balance.money -= cost;
        self.check("perform item service").await;
        for (place, count) in grants {
            self.audit.transfer(
                "service_out",
                &context,
                A,
                Some(Item {
                    count,
                    ..self.a_balance.carried[&place]
                }),
                0,
            );
        }
        match (result.result, result_place) {
            (None, None) => (),
            (Some(reply), Some(place)) => {
                let item = self.a_balance.carried[&place];
                assert_eq!(reply.pos, Some(pos(place)));
                assert_eq!(
                    (
                        reply.inst.serial,
                        reply.inst.item,
                        reply.inst.count,
                        reply.inst.durability,
                        reply.inst.state
                    ),
                    (item.serial, item.number, item.count, item.durability, item.state)
                );
            }
            other => panic!("unexpected service result: {other:?}"),
        }
        self.close_window(npc.id, NpcWindow::Service);
        self.a.sync().await;
    }

    async fn loot(&mut self, contents: &LootContents) {
        let context = format!("bundle:{}", contents.bundle);
        for entry in &contents.entries {
            let player = self.entity(self.a.id).await;
            let item = Item::new(&self.catalog, entry.item, entry.count);
            let (planned, added) = self
                .placement(&player)
                .put(&self.a_balance.carried, item)
                .expect("loot entry needs bag space");
            let seq = self.seq();
            self.a.take_loot(seq, contents.bundle, Some(entry.index)).unwrap();
            item_ok(&mut self.a, seq).await;
            self.a_balance.carried = planned;
            self.check("take loot entry").await;
            for (place, count) in added {
                let placed = self.a_balance.carried[&place];
                self.audit
                    .transfer("pick_up", &context, A, Some(Item { count, ..placed }), 0);
            }
        }
        let seq = self.seq();
        self.a.take_loot(seq, contents.bundle, None).unwrap();
        let closed = receive(&mut self.a, |message| match message {
            ServerMessage::LootClosed(closed) => Some(closed),
            _ => None,
        })
        .await;
        assert_eq!(
            (closed.bundle, closed.reason),
            (contents.bundle, LootCloseReason::Empty)
        );
        item_ok(&mut self.a, seq).await;
        self.a_balance.money += contents.money;
        self.audit
            .transfer("loot_money", &context, A, None, contents.money);
        self.check("take loot money").await;
    }
}

fn zone_seed(zone: u16) -> u64 {
    SEED ^ (u64::from(WORLD) << 16) ^ u64::from(zone)
}

fn spawn_heading(rng: &Rng) -> f32 {
    ((rng.real() * std::f64::consts::TAU) as f32).min(std::f32::consts::TAU.next_down())
}

async fn drops(session: &mut Session<'_>, shop: &Npc) -> Replay {
    session.relocate(shop.position).await;
    let scenario = session.scenario;
    let npc = session.content.server_data.npc(scenario.monster).unwrap();
    assert_eq!(npc.template.kind, NpcKind::Monster);
    let level = scenario.level.unwrap_or_default().max(npc.template.level);
    session.raise_level(level).await;
    let tables = DropTables::read(session.content);
    let rng = Rng::seeded(zone_seed(scenario.zone));
    drops::initial_placement(session.server, scenario.zone, &rng).await;
    for &heading in &session.spawned_headings {
        assert_eq!(spawn_heading(&rng), heading, "helper-spawned NPC heading");
    }
    if session.external {
        combat::watch(session).await;
    }
    assert!((0.0..=100.0).contains(&scenario.drop_rate));
    let rules = session.rules.clone();
    let mut draws = Draws::new(
        &rng,
        scenario.drop_rate,
        npc.template.level,
        scenario.nation,
        &rules,
    );
    let max = usize::try_from(session.config("ground.bundle_max", 8)).unwrap();
    let table = npc.combat.drop_table.expect("the monster needs a drop table");
    let mut replay = Vec::with_capacity(DEATHS);
    let mut taken = 0;
    let mut rolled = 0;
    let npc_context = format!("npc:{}", scenario.monster);
    for death in 0..DEATHS {
        gm(&mut session.helper, &format!("spawn {}", scenario.monster)).await;
        let heading = spawn_heading(&rng);
        let enemy = receive(&mut session.a, |message| match message {
            ServerMessage::EntitySpawn(spawn)
                if spawn.kind == EntityKind::Monster && spawn.template == scenario.monster =>
            {
                assert_eq!(spawn.heading, heading, "death {death}: spawned heading");
                Some(spawn)
            }
            _ => None,
        })
        .await;
        let combat::Death { bundles, source } = combat::kill(session, enemy.id, &rng).await;
        draws.source = source;
        let (money, entries) = if !session.external || draws.source.is_some() {
            rolled += 1;
            draws.death(&tables, npc, &session.catalog, max)
        } else {
            (0, Vec::new())
        };
        if money == 0 && entries.is_empty() {
            assert!(
                bundles.is_empty(),
                "death {death}: expected no bundle, got {bundles:?}"
            );
            replay.push(None);
        } else {
            let [available] = bundles.as_slice() else {
                panic!("death {death}: expected one bundle, got {bundles:?}");
            };
            assert_eq!(available.corpse, Some(enemy.id), "death {death}: bundle corpse");
            session.a.open_loot(available.bundle).unwrap();
            let contents = receive(&mut session.a, |message| match message {
                ServerMessage::LootContents(contents) => Some(contents),
                ServerMessage::LootClosed(closed) => {
                    panic!("could not open death {death}'s bundle: {closed:?}")
                }
                _ => None,
            })
            .await;
            assert_eq!(
                (contents.bundle, contents.money, &contents.entries),
                (available.bundle, money, &entries),
                "death {death}: bundle contents"
            );
            let context = format!("bundle:{}", available.bundle);
            for entry in &entries {
                let item = Item::new(&session.catalog, entry.item, entry.count);
                session
                    .audit
                    .transfer("drop", &npc_context, &context, Some(item), 0);
            }
            if money != 0 {
                session
                    .audit
                    .transfer("drop", &npc_context, &context, None, money);
            }
            replay.push(Some(
                ServerMessage::LootContents(contents.clone())
                    .encode(PROTOCOL_VERSION.minor)
                    .unwrap(),
            ));
            if taken < BUNDLES_TAKEN && money != 0 && !entries.is_empty() {
                session.loot(&contents).await;
                taken += 1;
            }
        }
        session.check("monster death").await;
    }
    assert_eq!(taken, BUNDLES_TAKEN);
    if !session.external {
        assert!(
            replay.iter().any(Option::is_none),
            "synthetic replay must exercise absent bundles"
        );
    }
    tables.check_trials(table, &draws, rolled);
    replay
}

fn character_setup<'a>(
    content: &ContentBundle,
    scenario: &Scenario,
    name: &'a str,
    gm: GmLevel,
    position: [f32; 3],
) -> JoinCharacter<'a> {
    let mut setup = JoinCharacter {
        name,
        gm,
        nation: scenario.nation,
        zone: scenario.zone,
        position,
        class: 1,
        race: 1,
        stats: Vec::new(),
        standing: Default::default(),
    };
    let Some(buyer_class) = scenario.class else {
        return setup;
    };
    let creation = &content.profile.front_data().creation;
    let nation = u64::from(scenario.nation);
    let (race, class, row) = creation
        .race_ids()
        .into_iter()
        .find_map(|race| {
            let race_nation = creation
                .table("races")
                .and_then(|table| table.get(race))
                .and_then(|row| uint(row.get("nation")));
            if race_nation.is_some_and(|id| id != nation) {
                return None;
            }
            let class = if name == A {
                u32::from(buyer_class)
            } else {
                creation.default_class(race)?
            };
            let class_nation = creation
                .table("classes")
                .and_then(|table| table.get(class))
                .and_then(|row| uint(row.get("nation")));
            if class_nation.is_some_and(|id| id != nation) {
                return None;
            }
            Some((race, class, creation.creation(race, class)?))
        })
        .expect("the nation needs a starting race and creation row for the requested class");
    setup.race = race.try_into().unwrap();
    setup.class = class.try_into().unwrap();
    let mut stats: Vec<_> = creation
        .table("creation_stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .map(|row| (number(row.get("order")), number(row.get("id"))))
        .collect();
    stats.sort_unstable();
    assert_eq!(stats.len(), row.base.len(), "creation stat count");
    setup.stats = stats
        .into_iter()
        .zip(row.base)
        .map(|((_, id), value)| cs_storage::StatValue {
            id: id.try_into().unwrap(),
            value,
        })
        .collect();
    setup
}

async fn run(release: &BuiltRelease, external: Option<&Path>, scenario: &Scenario) -> Replay {
    let (_work, _, mut config, tls) = login_network::fixture(release);
    if let Some(root) = external {
        profile_release(&mut config.content, root);
    }
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(SEED);
    config.worlds[0].outbound_capacity = 4096;
    config.limits.rate_gm_burst = 2048;
    config.limits.rate_items_burst = 4096;
    config.limits.rate_combat_burst = 4096;
    let database = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let content = server.content();
    let mut prepared = BTreeMap::new();
    let start = if let Some(shop) = Npc::find(&server, scenario.zone, scenario.shop).await {
        prepared.insert(shop.template, shop);
        shop.position
    } else {
        content.hosted_zones[&scenario.zone].data.start.position
    };
    let a = Peer::join(
        &server,
        &tls,
        character_setup(content, scenario, A, GmLevel::Player, start),
    )
    .await;
    let b = Peer::join(
        &server,
        &tls,
        character_setup(content, scenario, B, GmLevel::Player, start),
    )
    .await;
    let helper = Peer::join(
        &server,
        &tls,
        character_setup(content, scenario, HELPER, GmLevel::GameMaster, start),
    )
    .await;
    let db = SqliteStorage::open_default(&database).unwrap();
    let account = db.get_account_by_name(A).unwrap().unwrap();
    let storage_owner = if content.profile.str("storage.scope") == Some("character") {
        StorageOwner::Character(cs_storage::CharId(a.character))
    } else {
        StorageOwner::Account(WORLD, account.id)
    };
    // Load the item profile exactly as the server does (content.rs): the structured `items` and `looks`
    // entries such as `combine` come only through the rule-export loader.
    let profile_source = ServerProfileSource(&content.resolver);
    let mut rule_loader = RuleLoader::new(Side::Server).with_table_source(&profile_source);
    let item_profile = ItemProfile::load_with_rule_exports(
        &profile_source,
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
        |profile, file, bytes| rule_loader.exports(profile, file, bytes),
    )
    .unwrap();
    let catalog = ItemCatalog::open(
        item_profile,
        &ServerProfileSource(&content.resolver),
        ItemAudience::Server,
    )
    .unwrap();
    let layout = Layout::read(content);
    let equipment = catalog.resolve(scenario.equipment).unwrap();
    assert!(
        column(equipment, "durability_max") > 0
            && matches!(equipment.get("slots"), Some(ItemValue::List(slots)) if !slots.is_empty())
    );
    let mut session = Session {
        server: &server,
        content,
        catalog,
        layout,
        scenario,
        helper,
        a,
        b,
        a_balance: Balance::default(),
        b_balance: Balance::default(),
        storage_balance: Balance::default(),
        storage_owner,
        audit: Audit::new(scenario.zone),
        rules: Rules::load(content),
        spawned_headings: Vec::new(),
        seq: 0,
        external: external.is_some(),
    };
    session.check("login").await;
    let shop = session.prepare_npc(&mut prepared, scenario.shop).await;
    let single_shop = session
        .prepare_npc(&mut prepared, scenario.single_shop.unwrap_or(scenario.shop))
        .await;
    let repair = session.prepare_npc(&mut prepared, scenario.repair).await;
    let storage = session.prepare_npc(&mut prepared, scenario.storage).await;
    let service_npc = session.prepare_npc(&mut prepared, scenario.service_npc).await;
    session.give(A, scenario.equipment, 1).await;
    let target = session.give(A, scenario.target, 1).await;
    let mut materials = Vec::new();
    for &(role, item, count) in &scenario.materials {
        assert_ne!(role, 0, "role 0 is reserved for the target");
        let place = session.give(A, item, count).await;
        materials.push((role, place, count));
    }
    let trade = session.give(B, scenario.trade, 1).await;
    session.fund().await;

    let service = service::Plan::select(&session, target, &materials);
    if session.external {
        session.raise_level(service.level).await;
    }
    let stack = session.shop_and_repair(&shop, &single_shop, &repair).await;
    let (storage_area, stack) = session.storage(&storage, stack).await;
    session.trade(&shop, stack, trade).await;
    session.service(&service_npc, target, &materials, service).await;
    let bundles = drops(&mut session, &shop).await;
    let saved = db.load_item_storage(storage_owner, storage_area).unwrap();
    assert_eq!(saved.money, session.storage_balance.money);
    assert!(saved.slots.is_empty());
    let Session {
        audit, a, b, helper, ..
    } = session;
    drop((a, b, helper));
    server.shutdown().await.unwrap();
    audit.check(&database);
    bundles
}

#[tokio::test]
#[ignore = "requires CS_M8_EXIT_RELEASE, CS_M8_EXIT_ZONE, and CS_M8_EXIT_SHOP_NPC"]
async fn isv_060_external_merchant_opens_shop() {
    let release = fixture::release();
    let root = PathBuf::from(env::var_os("CS_M8_EXIT_RELEASE").expect("set CS_M8_EXIT_RELEASE"));
    let (_work, _, mut config, tls) = login_network::fixture(&release);
    profile_release(&mut config.content, &root);
    config.manual_zone_ticks_for_test = true;
    let server = Server::start(config).await.unwrap();
    let zone = input("CS_M8_EXIT_ZONE");
    let merchant = Npc::find(&server, zone, input("CS_M8_EXIT_SHOP_NPC"))
        .await
        .expect("the shop NPC has a spawn in the zone");
    let [x, y, z] = merchant.position;
    let (mut bot, entered, _) = join_as(
        &server,
        &tls,
        JoinCharacter {
            name: A,
            gm: GmLevel::Player,
            nation: optional("CS_M8_EXIT_NATION").unwrap_or(1),
            zone,
            position: [x + 1.0, y, z],
            class: 1,
            race: 1,
            stats: Vec::new(),
            standing: Default::default(),
        },
    )
    .await;
    let [at_x, at_y, at_z] = entered.position;
    let distance = (at_x - x).hypot(at_y - y).hypot(at_z - z);
    assert!((distance - 1.0).abs() < 0.25, "merchant is {distance} m away");
    bot.send(ClientMessage::Interact(Interact { target: merchant.id }))
        .unwrap();
    let opened = timeout(WAIT, async {
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::ShopOpen(opened) => break opened,
                ServerMessage::NpcMenu(menu) => panic!("expected a direct shop, got {menu:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(opened.npc, merchant.id);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_16_m8_exit_bot_session() {
    let release = fixture::release();
    let external = env::var_os("CS_M8_EXIT_RELEASE").map(PathBuf::from);
    let scenario = if external.is_some() {
        Scenario::external()
    } else {
        eprintln!("T-ISV-16 external release skipped (CS_M8_EXIT_RELEASE is unset)");
        Scenario::synthetic()
    };
    let first = run(&release, external.as_deref(), &scenario).await;
    let second = run(&release, external.as_deref(), &scenario).await;
    compare_replays(&first, &second);
    if external.is_some() {
        let bundles = first.iter().flatten().count();
        eprintln!(
            "T-ISV-16 matched {DEATHS} deaths at seed {SEED}: {bundles} bundles and {} absent",
            DEATHS - bundles
        );
    }
}

#[tokio::test]
async fn isv_021_level_changes_publish_capacity_without_another_tick() {
    let release = fixture::level_capacity_release();
    let (_work, _, mut config, tls) = login_network::fixture(&release);
    config.manual_zone_ticks_for_test = true;
    let server = Server::start(config).await.unwrap();
    let scenario = Scenario::synthetic();
    let start = [6.0, 0.0, 4.0];
    let content = server.content();
    let mut player = Peer::join(
        &server,
        &tls,
        character_setup(content, &scenario, A, GmLevel::Player, start),
    )
    .await;
    let mut helper = Peer::join(
        &server,
        &tls,
        character_setup(content, &scenario, HELPER, GmLevel::GameMaster, start),
    )
    .await;
    assert_eq!((player.level, player.capacity()), (1, 100));

    gm(&mut helper, &format!("level 2 {A}")).await;
    // TargetHp is a wire barrier. Peer folds InventoryUpdate messages while waiting for it.
    player.sync().await;
    let after_gm = (player.level, player.capacity());

    let zone = scenario.zone;
    let Some(Reply::Spawned(monster)) = server
        .test_combat(
            WORLD,
            zone,
            Command::SpawnCopy {
                template: 1,
                at: [6.0, 0.0, 5.0],
            },
        )
        .await
    else {
        panic!("level-up monster did not spawn");
    };
    // Run a normal strike and its death rewards without advancing the zone clock.
    assert!(matches!(
        server
            .test_combat(
                WORLD,
                zone,
                Command::Strike {
                    attacker: player.id,
                    target: monster,
                },
            )
            .await,
        Some(Reply::Applied)
    ));
    player.sync().await;
    let after_experience = (player.level, player.capacity());

    server.shutdown().await.unwrap();
    assert_eq!((after_gm, after_experience), ((2, 200), (3, 300)));
}

#[tokio::test]
async fn t_isv_16_scripted_rules_and_spawned_shops() {
    let release = fixture::scripted_release();
    let scenario = Scenario {
        class: Some(2),
        single_shop: Some(6),
        ..Scenario::synthetic()
    };
    let first = run(&release, Some(&release.root), &scenario).await;
    let second = run(&release, Some(&release.root), &scenario).await;
    compare_replays(&first, &second);
}

fn compare_replays(first: &Replay, second: &Replay) {
    for (death, (first, second)) in first.iter().zip(second).enumerate() {
        assert_eq!(first, second, "death {death} differs between same-seed runs");
    }
    assert_eq!((first.len(), second.len()), (DEATHS, DEATHS));
}
