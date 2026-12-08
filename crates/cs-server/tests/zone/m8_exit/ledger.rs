use std::{collections::BTreeMap, ops::Deref};

use cs_bot::{
    Bot, BotTls,
    proto::{
        CharState, EntityId, Inventory, InventoryUpdate, ItemSlot, Pos, SelfStats, ServerMessage, StorageOpen,
    },
};
use cs_server::{content::ContentBundle, server::Server};
use cs_world::items::ItemCatalog;

use crate::network_support::recv_without_server_clock;

use super::{JoinCharacter, Layout, column, join_as, name, number, receive, rows};

pub(super) type Places = BTreeMap<(u8, u16), Item>;
pub(super) type Place = (u8, u16);

pub(super) fn pos((area, index): Place) -> Pos {
    Pos { area, index }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Item {
    pub serial: u64,
    pub number: u32,
    pub count: u32,
    pub durability: u32,
    pub state: u8,
}

impl Item {
    pub(super) fn new(catalog: &ItemCatalog, number: u32, count: u32) -> Self {
        Self {
            serial: 0,
            number,
            count,
            durability: column(catalog.resolve(number).unwrap(), "durability_max"),
            state: 0,
        }
    }
}

// Fold the same inventory deltas a client receives. InventoryRequest is
// throttled and would also conceal a missing update from the operation itself.
pub(super) struct Peer {
    bot: Bot,
    pub id: EntityId,
    pub character: u64,
    pub level: u16,
    pub state: CharState,
    pub position: [f32; 3],
    pub stats: SelfStats,
    pub storage: Option<StorageOpen>,
    inventory: Inventory,
}

impl Peer {
    pub(super) async fn join(server: &Server, tls: &BotTls, setup: JoinCharacter<'_>) -> Self {
        let (bot, entered, entry) = join_as(server, tls, setup).await;
        let state = entered.self_state;
        let mut peer = Self {
            bot,
            id: entered.entity,
            character: state.id,
            level: state.level,
            position: entered.position,
            stats: entry.stats.expect("initial stats"),
            state,
            storage: None,
            inventory: entry.inventory.expect("initial inventory"),
        };
        for update in &entry.inventory_updates {
            peer.update(update);
        }
        peer
    }

    fn update(&mut self, update: &InventoryUpdate) {
        if let Some(money) = update.money {
            self.inventory.money = money;
        }
        if let Some(weight) = &update.weight {
            self.inventory.weight = weight.weight;
            self.inventory.capacity = weight.capacity;
        }
        for change in &update.changes {
            self.inventory.slots.retain(|slot| slot.pos != change.pos);
            if let Some(inst) = &change.inst {
                self.inventory.slots.push(ItemSlot {
                    pos: change.pos.clone(),
                    inst: inst.clone(),
                });
            }
        }
    }

    pub(super) async fn read(&mut self) -> ServerMessage {
        let message = recv_without_server_clock(&mut self.bot).await.unwrap();
        match &message {
            ServerMessage::InventoryUpdate(update) => self.update(update),
            ServerMessage::StorageOpen(open) => self.storage = Some(open.clone()),
            ServerMessage::LevelChange(change) if change.id == self.id => self.level = change.level,
            ServerMessage::SelfStats(stats) => self.stats = stats.clone(),
            ServerMessage::Teleport(teleport) => self.position = teleport.position,
            _ => (),
        }
        message
    }

    pub(super) fn named_stats(&self, content: &ContentBundle) -> BTreeMap<String, i32> {
        rows(content, "stats")
            .filter_map(|row| {
                let id = number(row.get("id"));
                let value = self.stats.stats.iter().find(|stat| u32::from(stat.id) == id)?;
                Some((name(row.get("key")).to_owned(), value.value))
            })
            .collect()
    }

    pub(super) async fn sync(&mut self) {
        let id = self.id;
        self.bot.target_hp(id).unwrap();
        receive(self, |message| {
            matches!(message, ServerMessage::TargetHp(hp) if hp.id == id).then_some(())
        })
        .await;
    }

    pub(super) fn capacity(&self) -> u32 {
        self.inventory.capacity
    }
}

impl Deref for Peer {
    type Target = Bot;

    fn deref(&self) -> &Self::Target {
        &self.bot
    }
}

#[derive(Default)]
pub(super) struct Balance {
    pub carried: Places,
    pub money: u64,
    // Wear between notification thresholds changes the server's item but not the wire slot.
    pub unadvertised_wear: BTreeMap<Place, u32>,
}

impl Balance {
    pub(super) async fn check(
        &mut self,
        peer: &mut Peer,
        catalog: &ItemCatalog,
        layout: &Layout,
        step: &str,
    ) {
        peer.sync().await;
        let Inventory {
            money, weight, slots, ..
        } = &peer.inventory;
        assert_eq!(*money, self.money, "{step}: carried money");
        assert_eq!(
            *weight,
            layout.weight(catalog, &self.carried),
            "{step}: carried weight"
        );
        compare_slots(&mut self.carried, slots, &self.unadvertised_wear, step);
    }
}

pub(super) fn check_slots(expected: &mut Places, actual: &[ItemSlot], step: &str) {
    compare_slots(expected, actual, &BTreeMap::new(), step);
}

fn compare_slots(
    expected: &mut Places,
    actual: &[ItemSlot],
    unadvertised_wear: &BTreeMap<Place, u32>,
    step: &str,
) {
    let actual: Places = actual
        .iter()
        .map(|slot| {
            let i = &slot.inst;
            (
                (slot.pos.area, slot.pos.index),
                Item {
                    serial: i.serial,
                    number: i.item,
                    count: i.count,
                    durability: i.durability,
                    state: i.state,
                },
            )
        })
        .collect();
    assert_eq!(
        expected.keys().collect::<Vec<_>>(),
        actual.keys().collect::<Vec<_>>(),
        "{step}: places"
    );
    for (place, expected) in expected {
        let actual = actual[place];
        assert_ne!(actual.serial, 0, "{step}: item at {place:?}");
        if expected.serial == 0 {
            expected.serial = actual.serial;
        }
        let advertised = Item {
            durability: unadvertised_wear
                .get(place)
                .copied()
                .unwrap_or(expected.durability),
            ..*expected
        };
        assert_eq!(advertised, actual, "{step}: item at {place:?}");
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Log {
    kind: String,
    serial: Option<i64>,
    item: Option<u32>,
    count: Option<u32>,
    durability: Option<u32>,
    state: Option<u8>,
    from: Option<String>,
    to: Option<String>,
    zone: u16,
    money: i64,
}

#[derive(Default)]
pub(super) struct Audit {
    expected: Vec<Log>,
    pub zone: u16,
}

impl Audit {
    pub(super) fn new(zone: u16) -> Self {
        Self {
            zone,
            ..Self::default()
        }
    }

    pub(super) fn transfer(&mut self, kind: &str, from: &str, to: &str, item: Option<Item>, money: u64) {
        self.expected.push(Log {
            kind: kind.into(),
            serial: item.map(|item| i64::try_from(item.serial).unwrap()),
            item: item.map(|item| item.number),
            count: item.map(|item| item.count),
            durability: item.map(|item| item.durability),
            state: item.map(|item| item.state),
            from: (!from.is_empty()).then(|| from.into()),
            to: (!to.is_empty()).then(|| to.into()),
            zone: self.zone,
            money: i64::try_from(money).unwrap(),
        });
    }

    pub(super) fn check(mut self, db: &std::path::Path) {
        let sql = rusqlite::Connection::open(db).unwrap();
        let mut query = sql.prepare(
            "SELECT kind,serial,item,count,durability,state,coalesce(from_context,from_name),coalesce(to_context,to_name),zone,money FROM item_log"
        ).unwrap();
        let mut actual: Vec<_> = query
            .query_map([], |row| {
                Ok(Log {
                    kind: row.get(0)?,
                    serial: row.get(1)?,
                    item: row.get(2)?,
                    count: row.get(3)?,
                    durability: row.get(4)?,
                    state: row.get(5)?,
                    from: row.get(6)?,
                    to: row.get(7)?,
                    zone: row.get(8)?,
                    money: row.get(9)?,
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        actual.sort();
        self.expected.sort();
        // Full multiset equality detects missing, duplicate and spurious rows.
        for (index, (actual, expected)) in actual.iter().zip(&self.expected).enumerate() {
            assert_eq!(actual, expected, "sorted item log row {index}");
        }
        assert_eq!(actual.len(), self.expected.len(), "item log row count");
    }
}
