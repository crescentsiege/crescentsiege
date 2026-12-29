use super::*;
use crate::network_support::item_storage_barrier;
use cs_bot::proto::{
    EntityId, EntityKind, InventoryReason, ItemCode, ItemDrop, ItemMove, ItemResult, LootAvailable,
    LootCloseReason, LootContents, LootEntry, Pos, WearEntry,
};
use cs_storage::{GmLevel, InventorySlot, ItemInstance, ItemPlace};
use tracing::instrument::WithSubscriber as _;

const ITEMS: &str = "
[[row]]
id = 1001
name = 'item.synthetic_blade'
category = 'weapon'
model = 1
slots = [0]
stack_max = 3
weight = 3500
durability_max = 100

[[row]]
id = 2001
name = 'item.simple_cloak'
category = 'armour'
model = 2
weight = 1200

[[row]]
id = 2002
name = 'item.cloth_mantle'
category = 'armour'
model = 3
weight = 1500
flags = ['no_trade']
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
size = 2
";

const DROP_TABLES: &str = "
[[row]]
id = 1
[[row]]
id = 2
mode = 'one_of'
";

const DROP_ENTRIES: &str = "
[[row]]
table = 1
index = 7
kind = 'produce'
value = 21
chance = 500000

[[row]]
table = 1
index = 2
kind = 'table'
value = 2
chance = 500000

[[row]]
table = 1
index = 4
kind = 'item'
value = 2001
chance = 500000

[[row]]
table = 1
index = 5
kind = 'produce'
value = 22
chance = 500000

[[row]]
table = 1
index = 6
kind = 'produce'
value = 22
chance = 500000

[[row]]
table = 2
index = 0
kind = 'item'
value = 1001
chance = 2
";

fn release(items: &str) -> BuiltRelease {
    release_with_npc(items, "corpse_time = 5.0\n")
}

#[test]
fn map_419_check_content_reports_unresolved_direct_drops() {
    let entries = DROP_ENTRIES.replace("kind = 'produce'\nvalue = 22", "kind = 'item'\nvalue = 20202");
    let release = release_with_drop_entries("", "corpse_time = 5.0\n", "return {}", &entries);
    let (_work, _, config, _) = fixture(&release);
    let report = cs_server::content::check_content(&config.content).unwrap();
    let messages: Vec<_> = report
        .problems
        .iter()
        .map(ToString::to_string)
        .filter(|message| message.contains("unknown item number 20202"))
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    for index in [5, 6] {
        assert!(
            messages
                .iter()
                .any(|message| message.contains(&format!("row key (1, {index}), column value")))
        );
    }
}

fn release_with_npc(items: &str, npc: &'static str) -> BuiltRelease {
    release_with_money_rule(items, npc, "return {}")
}

fn release_with_money_rule(items: &str, npc: &str, money_rule: &str) -> BuiltRelease {
    release_with_drop_entries(items, npc, money_rule, DROP_ENTRIES)
}

fn release_with_drop_entries(items: &str, npc: &str, money_rule: &str, drop_entries: &str) -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'items', 'npc', 'interest']\n",
            ),
            ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
            ("profile/items.toml", items),
            ("profile/npc.toml", npc),
            ("profile/rules/money.luau", money_rule),
            (
                "profile/rules/ground.luau",
                r#"
return {
    hit_chance = function() return "normal" end,
    carry_capacity = function(player)
        if player.name == "Finder" then return 10000 end
        if player.name == "Carrier" then return 1 end
        return 3000
    end,
    loot_owner = function(npc, total_damage, damage_list, parties)
        assert(npc.state == "dead" and total_damage == 1)
        assert(#damage_list == 1 and damage_list[1].damage == 1)
        assert(damage_list[1].party == nil and #parties == 0)
        return {kind = "party", id = 42, representative = damage_list[1].id}
    end,
    drop_rate = function(npc, owner)
        if npc.level == 11 and owner.kind == "character"
            and owner.id == owner.representative and owner.nation == 1 then
            return 2
        end
        return 0
    end,
}
"#,
            ),
            ("tables/items.toml", ITEMS),
            ("tables/inventory_areas.toml", AREAS),
            (
                "tables/item_states.toml",
                "[[row]]\nid = 7\nkey = 'bound'\nflags = ['no_drop']\n",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 1\nnation = 2\nlevel = 11\n",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 1\nmoney_min = 7\nmoney_max = 7\n",
            ),
            ("tables/drop_tables.toml", DROP_TABLES),
            ("tables/drop_entries.toml", drop_entries),
            (
                "tables/production.toml",
                "[[row]]\ncode = 21\nindex = 0\nitem = 2002\nweight = 1\nlevel_min = 11\nlevel_max = 11\nnation = 1\n\
                 [[row]]\ncode = 22\nindex = 0\nitem = 20202\nweight = 1\n",
            ),
            (
                "zones/synthetic.cszsrv",
                "format = 1\nstart = { position = [6.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n",
            ),
        ]),
        asset_roles: BTreeMap::from([
            ("tables/drop_tables.cstbl", cs_pack_core::Role::Server),
            ("tables/drop_entries.cstbl", cs_pack_core::Role::Server),
            ("tables/production.cstbl", cs_pack_core::Role::Server),
        ]),
        ..Default::default()
    })
}

pub(super) fn inventory_slot(index: u16, item: u32, count: u32, durability: u32, state: u8) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area: 1, index },
        item: ItemInstance {
            serial: (1 << 48) | (8000 + 2 * u64::from(item) + u64::from(index)),
            item,
            count,
            durability,
            state,
            expires: None,
            props: Vec::new(),
        },
    }
}

pub(super) struct GroundWorld {
    pub(super) server: Server,
    tls: BotTls,
    pub(super) db_path: PathBuf,
    _work: TempDir,
}

impl GroundWorld {
    pub(super) async fn start(
        release: &BuiltRelease,
        players: &[(&str, &[InventorySlot], u64)],
    ) -> (Self, Vec<CharId>) {
        Self::start_with(release, players, |_| (), |_| ()).await
    }

    pub(super) async fn start_with(
        release: &BuiltRelease,
        players: &[(&str, &[InventorySlot], u64)],
        configure_server: impl FnOnce(&mut cs_server::config::ServerConfig),
        configure_character: impl Fn(&mut cs_storage::Character),
    ) -> (Self, Vec<CharId>) {
        let (work, _, mut config, tls) = fixture(release);
        configure_server(&mut config);
        let db_path = config.storage.path.clone();
        config.login.password_hash.memory_kib = 1024;
        config.worlds[0].simulation_seed = Some(791);
        config.worlds[0].tick_rate_hz = 20;
        #[cfg(feature = "test-hooks")]
        {
            config.manual_zone_ticks_for_test = true;
        }
        seed(
            &config,
            &players.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        );
        let db = SqliteStorage::open_default(&db_path).unwrap();
        let ids = players
            .iter()
            .map(|(name, items, money)| {
                let id = setup(&db, name, name, 1, [6.0, 0.1875, 4.0]);
                let mut character = db.load_character(id).unwrap().unwrap();
                character.state.inventory = items.to_vec().into();
                character.state.money = *money;
                configure_character(&mut character);
                db.set_gm_level(character.account_id.unwrap(), GmLevel::GameMaster)
                    .unwrap();
                db.save_character_state(id, &character.state).unwrap();
                id
            })
            .collect();
        drop(db);
        let server = Server::start(config).await.unwrap();
        (
            Self {
                server,
                tls,
                db_path,
                _work: work,
            },
            ids,
        )
    }

    pub(super) async fn login(&self, name: &str, id: CharId) -> (Bot, cs_bot::ZoneEntry) {
        let (bot, _, entry) = self.login_with_entity(name, id).await;
        (bot, entry)
    }

    pub(super) async fn login_with_entity(
        &self,
        name: &str,
        id: CharId,
    ) -> (Bot, EntityId, cs_bot::ZoneEntry) {
        timeout(WAIT, async {
            let mut bot = world(&self.server, self.tls.clone(), name).await;
            let entered = bot.select_character(id.0).await.unwrap();
            let entry = bot.zone_ready(entered.zone).await.unwrap();
            (bot, entered.entity, entry)
        })
        .await
        .expect("player did not enter the test zone")
    }

    async fn advance(&self, ticks: u64) {
        #[cfg(feature = "test-hooks")]
        advance_ticks(&self.server, ticks).await;
        #[cfg(not(feature = "test-hooks"))]
        wait_for_ticks(&self.server, 1, ticks).await;
    }
}

pub(super) async fn receive<T>(bot: &mut Bot, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(result) = pick(bot.recv().await.unwrap()) {
                return result;
            }
        }
    })
    .await
    .unwrap()
}

async fn results(bot: &mut Bot, seq: u16, code: ItemCode) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    let result = receive(bot, |message| {
        if let ServerMessage::ItemResult(result) = message {
            Some(result)
        } else {
            if !matches!(
                message,
                ServerMessage::BlockList(_) | ServerMessage::MailNotify(_) | ServerMessage::FriendStatus(_)
            ) {
                messages.push(message);
            }
            None
        }
    })
    .await;
    assert_eq!(
        result,
        ItemResult {
            seq,
            code,
            detail: None
        }
    );
    messages
}

fn assert_unchanged(messages: &[ServerMessage]) {
    assert!(
        !messages.iter().any(|message| {
            is_loot(message)
                || matches!(
                    message,
                    ServerMessage::InventoryUpdate(_)
                        | ServerMessage::LootContents(_)
                        | ServerMessage::LootClosed(_)
                )
        }),
        "{messages:?}"
    );
}

async fn contents(bot: &mut Bot, bundle: EntityId) -> LootContents {
    receive(bot, |message| match message {
        ServerMessage::LootContents(value) if value.bundle == bundle => Some(value),
        _ => None,
    })
    .await
}

async fn bundle_spawn(bot: &mut Bot, corpse: Option<EntityId>) -> cs_bot::proto::EntitySpawn {
    let spawn = receive(bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.kind == EntityKind::Item => Some(spawn),
        _ => None,
    })
    .await;
    let available = receive(bot, |message| match message {
        ServerMessage::LootAvailable(value) if value.bundle == spawn.id => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(
        available,
        LootAvailable {
            bundle: spawn.id,
            corpse
        },
    );
    assert!(spawn.name.is_empty() && spawn.equipment.is_empty());
    spawn
}

async fn goto(bot: &mut Bot, x: f32) {
    bot.gm_command(&format!("goto 1 {x} 4")).unwrap();
    receive(bot, |message| match message {
        ServerMessage::GmResult(result) => {
            assert!(result.ok, "{result:?}");
            Some(())
        }
        _ => None,
    })
    .await;
}

fn is_loot(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::LootAvailable(_)
            | ServerMessage::EntitySpawn(cs_bot::proto::EntitySpawn {
                kind: EntityKind::Item,
                ..
            })
    )
}

#[tokio::test]
async fn isv_051_corpse_time_zero_keeps_with_corpse_bundle_for_its_lifetime() {
    // Q-969: with npc.corpse_time 0 the server keeps no corpse, so with_corpse must not remove the bundle.
    let release = release_with_npc(
        "
[ground]
look = 77
lifetime = 10
with_corpse = true
owner_time = 2
open_range = 2.0
[inventory]
capacity = 3000
money_max = 10
",
        "corpse_time = 0.0\n",
    );
    let (world, ids) = GroundWorld::start(&release, &[("Hunter", &[], 8)]).await;
    let (mut hunter, entry) = world.login("Hunter", ids[0]).await;
    let npc = entry.npcs().next().unwrap().clone();
    // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
    // ticks run after it, as when it fell in the first of three.
    hunter.attack_start(npc.id).unwrap();
    receive(&mut hunter, |message| match message {
        ServerMessage::Death(death) if death.id == npc.id => Some(()),
        _ => None,
    })
    .await;
    #[cfg(feature = "test-hooks")]
    world.advance(2).await;
    let bundle = bundle_spawn(&mut hunter, Some(npc.id)).await;
    hunter.open_loot(bundle.id).unwrap();
    let opened = contents(&mut hunter, bundle.id).await;
    assert_eq!(opened.money, 7);
}

/// T-ENT-13 server side (ENT-121, Q-1476): `LootAvailable` links the bundle to its corpse while the server keeps
/// one. With `ground.with_corpse` the bundle goes with the corpse (despawned and its window closed); without it the
/// bundle stays and its next `EntitySpawn` carries no corpse, so clients draw it on its own again.
#[tokio::test]
async fn t_ent_13_q1476_corpse_linked_bundle_goes_with_its_corpse() {
    for with_corpse in [true, false] {
        let items = format!(
            "[ground]\nlook = 77\nlifetime = 60\nwith_corpse = {with_corpse}\nowner_time = 2\nopen_range = 2.0\n\
             [inventory]\ncapacity = 3000\nmoney_max = 10\n"
        );
        let release = release(&items);
        let (world, ids) = GroundWorld::start(&release, &[("Hunter", &[], 8), ("Latecomer", &[], 0)]).await;
        let (mut hunter, entry) = world.login("Hunter", ids[0]).await;
        let npc = entry.npcs().next().unwrap().clone();
        // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
        // ticks run after it, as when it fell in the first of three.
        hunter.attack_start(npc.id).unwrap();
        receive(&mut hunter, |message| match message {
            ServerMessage::Death(death) if death.id == npc.id => Some(()),
            _ => None,
        })
        .await;
        #[cfg(feature = "test-hooks")]
        world.advance(2).await;
        let bundle = bundle_spawn(&mut hunter, Some(npc.id)).await;
        hunter.open_loot(bundle.id).unwrap();
        assert_eq!(contents(&mut hunter, bundle.id).await.money, 7);

        // `npc.corpse_time` is 5 s.
        world.advance(100).await;
        let corpse = receive(&mut hunter, |message| match message {
            ServerMessage::EntityDespawn(gone) if gone.id == npc.id => Some(gone),
            ServerMessage::EntityDespawn(gone) if gone.id == bundle.id => {
                unreachable!("the bundle left before its corpse")
            }
            _ => None,
        })
        .await;
        assert_eq!(corpse.reason, EntityDespawnReason::Died);
        if with_corpse {
            assert_eq!(
                receive(&mut hunter, |message| match message {
                    ServerMessage::LootClosed(closed) if closed.bundle == bundle.id => Some(closed.reason),
                    _ => None,
                })
                .await,
                LootCloseReason::Gone
            );
            let gone = receive(&mut hunter, |message| match message {
                ServerMessage::EntityDespawn(gone) if gone.id == bundle.id => Some(gone),
                _ => None,
            })
            .await;
            assert_eq!(gone.reason, EntityDespawnReason::Left);
        }
        let (_, late) = world.login("Latecomer", ids[1]).await;
        assert_eq!(
            late.entities.iter().any(|spawn| spawn.id == bundle.id),
            !with_corpse
        );
        let unlinked = LootAvailable {
            bundle: bundle.id,
            corpse: None,
        };
        assert_eq!(late.loot.contains(&unlinked), !with_corpse);
        assert!(!late.loot.iter().any(|loot| loot.corpse.is_some()));
        world.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_isv_07_bot_kills_loots_and_audits_corpse_bundle() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_isv_07_bot_kills_loots_and_audits_corpse_bundle"
    )) {
        return;
    }
    let release = release(
        "
[ground]
look = 77
lifetime = 10
with_corpse = true
owner_time = 2
open_range = 2.0
[inventory]
capacity = 3000
money_max = 10
",
    );
    let occupied = [inventory_slot(0, 2001, 1, 0, 0), inventory_slot(1, 2002, 1, 0, 0)];
    let log = SeedLog::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let (world, ids) = GroundWorld::start(
        &release,
        &[
            ("Hunter", &[], 8),
            ("Watcher", &occupied, 0),
            ("Latecomer", &[], 0),
        ],
    )
    .with_subscriber(subscriber)
    .await;
    let (mut hunter, entry) = world.login("Hunter", ids[0]).await;
    let npc = entry.npcs().next().unwrap().clone();
    let (mut watcher, _) = world.login("Watcher", ids[1]).await;
    // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
    // ticks run after it, as when it fell in the first of three.
    hunter.attack_start(npc.id).unwrap();
    let attack = receive(&mut hunter, |message| match message {
        ServerMessage::AttackResult(result) if result.target == npc.id => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(attack.damage, 1);
    assert_eq!(timeout(WAIT, hunter.death()).await.unwrap().unwrap().id, npc.id);
    #[cfg(feature = "test-hooks")]
    world.advance(2).await;
    let bundle = bundle_spawn(&mut hunter, Some(npc.id)).await;
    assert_eq!(bundle.position, npc.position);
    assert_eq!(bundle.template, 77);
    {
        let warnings = log.0.lock().unwrap();
        let warnings = String::from_utf8_lossy(&warnings);
        assert!(
            warnings.contains("loot_owner selected an owner outside the death snapshot"),
            "{warnings}"
        );
        assert_eq!(
            warnings
                .lines()
                .filter(|line| line.contains("unresolved drop item") && line.contains("item=20202"))
                .count(),
            1,
            "{warnings}"
        );
    }

    watcher.take_loot(1, bundle.id, Some(1)).unwrap();
    let denied = results(&mut watcher, 1, ItemCode::NotAllowed).await;
    assert!(!denied.iter().any(is_loot), "{denied:?}");
    assert!(
        matches!(denied.last(), Some(ServerMessage::LootClosed(closed)) if closed.reason == LootCloseReason::NotAllowed)
    );

    hunter.open_loot(bundle.id).unwrap();
    let original = contents(&mut hunter, bundle.id).await;
    assert_eq!(original.money, 7);
    assert_eq!(
        original.entries,
        [
            LootEntry {
                index: 0,
                item: 1001,
                count: 1
            },
            LootEntry {
                index: 1,
                item: 2001,
                count: 1
            },
            LootEntry {
                index: 2,
                item: 2002,
                count: 1
            },
        ]
    );
    hunter.take_loot(2, bundle.id, Some(0)).unwrap();
    assert_unchanged(&results(&mut hunter, 2, ItemCode::TooHeavy).await);

    world.advance(41).await;
    assert_eq!(bundle_spawn(&mut watcher, Some(npc.id)).await.id, bundle.id);
    let (_, entry) = world.login("Latecomer", ids[2]).await;
    assert!(entry.entities.contains(&bundle));
    assert!(entry.loot.contains(&LootAvailable {
        bundle: bundle.id,
        corpse: Some(npc.id)
    }));

    goto(&mut watcher, 12.0).await;
    watcher.open_loot(bundle.id).unwrap();
    assert_eq!(
        receive(&mut watcher, |message| match message {
            ServerMessage::LootClosed(closed) => Some(closed.reason),
            _ => None,
        })
        .await,
        LootCloseReason::TooFar
    );
    goto(&mut watcher, 6.0).await;
    watcher.open_loot(bundle.id).unwrap();
    assert_eq!(contents(&mut watcher, bundle.id).await, original);
    watcher.take_loot(3, bundle.id, Some(1)).unwrap();
    assert_unchanged(&results(&mut watcher, 3, ItemCode::NoSpace).await);
    hunter.take_loot(4, bundle.id, Some(1)).unwrap();
    let pickup = results(&mut hunter, 4, ItemCode::Ok).await;
    assert!(pickup.iter().any(|message| matches!(message,
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::PickUp
            && update.changes.iter().any(|change| change.inst.as_ref().is_some_and(|item| item.item == 2001 && item.serial != 0))
    )));
    let sparse = contents(&mut watcher, bundle.id).await;
    assert_eq!(
        sparse.entries.iter().map(|item| item.index).collect::<Vec<_>>(),
        [0, 2]
    );
    watcher.take_loot(5, bundle.id, Some(1)).unwrap();
    assert_unchanged(&results(&mut watcher, 5, ItemCode::Stale).await);

    hunter.take_loot(6, bundle.id, None).unwrap();
    let money = results(&mut hunter, 6, ItemCode::Ok).await;
    assert!(money.iter().any(|message| matches!(message,
        ServerMessage::InventoryUpdate(update) if update.money == Some(10)
    )));
    // Q-1413: the solo taker's notice counts what was credited under `money_max`, not the bundle's 7.
    assert_eq!(notices(&money), [named("Hunter", "Hunter", 0, 2)]);
    assert_eq!(contents(&mut watcher, bundle.id).await.money, 0);
    hunter.take_loot(7, bundle.id, None).unwrap();
    assert_unchanged(&results(&mut hunter, 7, ItemCode::Stale).await);
    watcher.gm_command("goto 1 12 4").unwrap();
    assert_eq!(
        receive(&mut watcher, |message| match message {
            ServerMessage::LootClosed(closed) => Some(closed.reason),
            _ => None,
        })
        .await,
        LootCloseReason::TooFar
    );
    world.advance(105).await;
    assert_eq!(
        receive(&mut hunter, |message| match message {
            ServerMessage::LootClosed(closed) => Some(closed.reason),
            _ => None,
        })
        .await,
        LootCloseReason::Gone
    );
    let removed = receive(&mut hunter, |message| match message {
        ServerMessage::EntityDespawn(value) if value.id == bundle.id => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(removed.reason, EntityDespawnReason::Left);
    hunter.take_loot(8, bundle.id, Some(2)).unwrap();
    let gone = results(&mut hunter, 8, ItemCode::Stale).await;
    assert!(
        matches!(gone.last(), Some(ServerMessage::LootClosed(closed)) if closed.reason == LootCloseReason::Gone)
    );

    world.server.shutdown().await.unwrap();
    let db = rusqlite::Connection::open(&world.db_path).unwrap();
    let context = format!("bundle:{}", bundle.id);
    let drops: i64 = db.query_row("SELECT count(*) FROM item_log WHERE kind = 'drop' AND from_context = 'npc:1' AND to_context = ?1", [&context], |row| row.get(0)).unwrap();
    assert_eq!(drops, 4);
    let pickup: (u32, i64) = db
        .query_row(
            "SELECT item, to_character FROM item_log WHERE kind = 'pick_up' AND from_context = ?1",
            [&context],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(pickup, (2001, ids[0].0 as i64));
    let credited: i64 = db.query_row("SELECT money FROM item_log WHERE kind = 'loot_money' AND from_context = ?1 AND to_character = ?2", rusqlite::params![context, ids[0].0 as i64], |row| row.get(0)).unwrap();
    let discarded: i64 = db.query_row("SELECT money FROM item_log WHERE kind = 'loot_money' AND from_context = ?1 AND to_context = 'discarded'", [&context], |row| row.get(0)).unwrap();
    assert_eq!((credited, discarded), (2, 5));
    let expired: u32 = db
        .query_row(
            "SELECT count(*) FROM item_log WHERE kind = 'expire' AND from_context = ?1",
            [&context],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(expired, 2);
}

#[tokio::test]
async fn t_isv_05_and_04_player_drop_obeys_switch_flags_and_lifetime() {
    for enabled in [false, true] {
        let config = format!(
            "durability_look_bands = [50]\n[ground]\nplayer_drop = {enabled}\ndrop_owner_time = 0\nlifetime = 10\n[inventory]\ncapacity = 1\n"
        );
        let release = release(&config);
        let items = [
            inventory_slot(0, 1001, 2, 43, 0),
            inventory_slot(1, 1001, 1, 88, 7),
        ];
        let forbidden = [inventory_slot(0, 2002, 1, 0, 0)];
        let (world, ids) =
            GroundWorld::start(&release, &[("Carrier", &items, 0), ("Finder", &forbidden, 0)]).await;
        let (mut bot, _) = world.login("Carrier", ids[0]).await;
        // Admission queued the initial reservation. The split below needs a new serial.
        item_storage_barrier(&world.server).await;
        let request = |seq, slot: &InventorySlot, count| ItemDrop {
            seq,
            at: Pos {
                area: slot.place.area,
                index: slot.place.index,
            },
            serial: slot.item.serial,
            count,
        };
        bot.drop_item(request(1, &items[0], 3)).unwrap();
        assert!(results(&mut bot, 1, ItemCode::Stale).await.is_empty());
        bot.drop_item(request(2, &items[1], 0)).unwrap();
        assert!(results(&mut bot, 2, ItemCode::NotAllowed).await.is_empty());
        bot.drop_item(request(3, &items[0], 1)).unwrap();
        let result = if enabled {
            ItemCode::Ok
        } else {
            ItemCode::NotAllowed
        };
        let messages = results(&mut bot, 3, result).await;
        if enabled {
            let [
                ServerMessage::InventoryUpdate(update),
                ServerMessage::EntitySpawn(spawn),
                ServerMessage::LootAvailable(available),
            ] = messages.as_slice()
            else {
                panic!("expected drop update, spawn, and availability, got {messages:?}");
            };
            assert_eq!(update.reason, InventoryReason::Drop);
            let remainder = update.changes[0].inst.as_ref().unwrap();
            assert_eq!(
                (remainder.count, remainder.durability, remainder.serial),
                (1, 43, items[0].item.serial)
            );
            assert_eq!(
                (spawn.id, spawn.kind, available.corpse),
                (available.bundle, EntityKind::Item, None)
            );
            bot.open_loot(spawn.id).unwrap();
            assert_eq!(
                contents(&mut bot, spawn.id).await.entries,
                [LootEntry {
                    index: 0,
                    item: 1001,
                    count: 1
                }]
            );
            bot.take_loot(4, spawn.id, Some(0)).unwrap();
            assert!(results(&mut bot, 4, ItemCode::TooHeavy).await.is_empty());
            let (mut finder, entry) = world.login("Finder", ids[1]).await;
            assert!(entry.loot.contains(available));
            finder.drop_item(request(1, &forbidden[0], 0)).unwrap();
            assert!(results(&mut finder, 1, ItemCode::NotAllowed).await.is_empty());
            finder.take_loot(2, spawn.id, Some(0)).unwrap();
            let picked = results(&mut finder, 2, ItemCode::Ok).await;
            assert!(picked.iter().any(|msg| matches!(msg,
                ServerMessage::InventoryUpdate(update) if update.changes.iter().any(|change| {
                    change.inst.as_ref().is_some_and(|item| item.item == 1001 && item.durability == 43
                        && item.count == 1 && item.serial != items[0].item.serial)
                })
            )));
            assert_eq!(
                receive(&mut bot, |message| match message {
                    ServerMessage::LootClosed(closed) => Some(closed.reason),
                    _ => None,
                })
                .await,
                LootCloseReason::Empty
            );
            // Equip the remainder, then drop it from the worn slot using the zero sentinel.
            let mut drop = request(6, &items[0], 0);
            bot.move_item(ItemMove {
                seq: 5,
                from: drop.at,
                to: Pos { area: 0, index: 0 },
                serial: drop.serial,
                count: 0,
            })
            .unwrap();
            let equipped = results(&mut bot, 5, ItemCode::Ok).await;
            assert!(equipped.iter().any(|message| matches!(message,
                ServerMessage::EntityLooks(looks) if looks.wear.as_deref() == Some(&[WearEntry { slot: 0, percent: 43 }])
            )));
            drop.at = Pos { area: 0, index: 0 };
            bot.drop_item(drop).unwrap();
            let messages = results(&mut bot, 6, ItemCode::Ok).await;
            let looks: Vec<_> = messages
                .iter()
                .filter_map(|message| match message {
                    ServerMessage::EntityLooks(looks) => Some(looks),
                    _ => None,
                })
                .collect();
            assert_eq!(looks.len(), 1);
            assert!(looks[0].equipment.is_empty() && looks[0].wear.is_none());
            let wearer = looks[0].id;
            receive(&mut finder, |message| match message {
                ServerMessage::EntityLooks(looks)
                    if looks.id == wearer && looks.equipment.is_empty() && looks.wear.is_none() =>
                {
                    Some(())
                }
                _ => None,
            })
            .await;
            let next = messages
                .iter()
                .find_map(|message| match message {
                    ServerMessage::LootAvailable(value) => Some(value.bundle),
                    _ => None,
                })
                .unwrap();
            bot.open_loot(next).unwrap();
            assert_eq!(contents(&mut bot, next).await.entries.len(), 1);
            world.advance(201).await;
            assert_eq!(
                receive(&mut bot, |message| match message {
                    ServerMessage::LootClosed(closed) => Some(closed.reason),
                    _ => None,
                })
                .await,
                LootCloseReason::Gone
            );
        } else {
            assert!(messages.is_empty(), "{messages:?}");
        }
        world.server.shutdown().await.unwrap();
        let db = rusqlite::Connection::open(&world.db_path).unwrap();
        let drops: u32 = db.query_row("SELECT count(*) FROM item_log WHERE kind = 'drop' AND durability = 43 AND related_serial IS NOT NULL", [], |row| row.get(0)).unwrap();
        assert_eq!(drops, u32::from(enabled));
    }
}

#[tokio::test]
async fn t_hls_04_money_bonus_precedes_credit_for_receiver_and_notifies_viewers() {
    use cs_bot::proto::MoneyBonus;

    let override_rule = r#"
return {
    money_bonus = function(player, amount)
        assert(player.kind == "player" and player.name == "Hunter" and player.money == 11)
        assert(amount == 7)
        return { amount = amount * 5, bonus = 5 }
    end,
}
"#;
    let invalid = "return { money_bonus = function() return { amount = 99, bonus = 10001 } end }";
    for (rule, credit, times) in [
        (override_rule, 35, Some(5)),
        ("return {}", 7, None),
        (invalid, 7, None),
    ] {
        let release = release_with_money_rule("", "corpse_time = 5.0\n", rule);
        let (world, ids) = GroundWorld::start(&release, &[("Hunter", &[], 11), ("Watcher", &[], 0)]).await;
        let (mut hunter, hunter_id, entry) = world.login_with_entity("Hunter", ids[0]).await;
        let (mut watcher, _) = world.login("Watcher", ids[1]).await;
        let npc = entry.npcs().next().unwrap().id;
        // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
        // ticks run after it, as when it fell in the first of three.
        hunter.attack_start(npc).unwrap();
        let bundle = bundle_spawn(&mut hunter, Some(npc)).await;
        #[cfg(feature = "test-hooks")]
        world.advance(2).await;
        hunter.take_loot(1, bundle.id, None).unwrap();
        let messages = results(&mut hunter, 1, ItemCode::Ok).await;
        let credit_at = messages
            .iter()
            .position(
                |m| matches!(m, ServerMessage::InventoryUpdate(update) if update.money == Some(11 + credit)),
            )
            .unwrap();
        let bonuses: Vec<_> = messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                if let ServerMessage::MoneyBonus(bonus) = message {
                    Some((index, bonus))
                } else {
                    None
                }
            })
            .collect();
        if let Some(times) = times {
            let expected = MoneyBonus { id: hunter_id, times };
            assert!(
                matches!(bonuses.as_slice(), [(index, bonus)] if *index < credit_at && **bonus == expected)
            );
            let observed = receive(&mut watcher, |message| match message {
                ServerMessage::MoneyBonus(bonus) => Some(bonus),
                ServerMessage::InventoryUpdate(update) => {
                    unreachable!("unexpected viewer credit: {update:?}")
                }
                _ => None,
            })
            .await;
            assert_eq!(observed, expected);
        } else {
            assert!(bonuses.is_empty());
        }
        for bot in [&mut hunter, &mut watcher] {
            session_barrier(bot, |message| matches!(message, ServerMessage::MoneyBonus(_))).await;
        }
        world.server.shutdown().await.unwrap();
        let db = SqliteStorage::open_default(&world.db_path).unwrap();
        assert_eq!(
            db.load_character(ids[0]).unwrap().unwrap().state.money,
            11 + credit
        );
    }
}

#[tokio::test]
async fn t_hls_04_party_share_applies_each_receivers_money_bonus() {
    use cs_bot::proto::{MoneyBonus, PartyAnswer, PartyInvite};

    let rule = r#"
return {
    money_bonus = function(player, amount)
        if player.name == "Hunter" then
            assert(player.money == 11 and amount == 4)
            return { amount = amount * 5, bonus = 5 }
        end
        assert(player.name == "Peer" and player.money == 2 and amount == 3)
        return { amount = amount * 3, bonus = 3 }
    end,
}
"#;
    let release = release_with_money_rule("", "corpse_time = 5.0\n", rule);
    let (world, ids) = GroundWorld::start(&release, &[("Hunter", &[], 11), ("Peer", &[], 2)]).await;
    let (mut hunter, hunter_id, entry) = world.login_with_entity("Hunter", ids[0]).await;
    let (mut peer, peer_id, _) = world.login_with_entity("Peer", ids[1]).await;
    hunter.party_invite(PartyInvite { name: "Peer".into() }).unwrap();
    let invite = receive(&mut peer, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    peer.party_answer(PartyAnswer {
        from: invite.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    for bot in [&mut hunter, &mut peer] {
        let party = receive(bot, |message| match message {
            ServerMessage::PartyInfo(info) => Some(info),
            _ => None,
        })
        .await;
        assert_eq!(party.leader, ids[0].0);
    }

    let npc = entry.npcs().next().unwrap().id;
    // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
    // ticks run after it, as when it fell in the first of three.
    hunter.attack_start(npc).unwrap();
    let bundle = bundle_spawn(&mut hunter, Some(npc)).await;
    #[cfg(feature = "test-hooks")]
    world.advance(2).await;
    hunter.take_loot(1, bundle.id, None).unwrap();
    let expected = [
        MoneyBonus {
            id: hunter_id,
            times: 5,
        },
        MoneyBonus {
            id: peer_id,
            times: 3,
        },
    ];
    let messages = results(&mut hunter, 1, ItemCode::Ok).await;
    let bonuses: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::MoneyBonus(bonus) => Some(bonus.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(bonuses, expected);
    let money_messages: Vec<_> = messages
        .iter()
        .filter(|message| {
            matches!(
                message,
                ServerMessage::MoneyBonus(_) | ServerMessage::InventoryUpdate(_)
            )
        })
        .collect();
    assert!(matches!(money_messages.as_slice(),
        [ServerMessage::MoneyBonus(bonus), ServerMessage::InventoryUpdate(update), ServerMessage::MoneyBonus(_)]
        if *bonus == expected[0] && update.money == Some(31)));

    let mut peer_bonuses = Vec::new();
    let peer_credit = receive(&mut peer, |message| match message {
        ServerMessage::MoneyBonus(bonus) => {
            peer_bonuses.push(bonus);
            None
        }
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(peer_bonuses, expected);
    assert_eq!(peer_credit.money, Some(11));
    world.server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&world.db_path).unwrap();
    for (id, balance) in ids.iter().zip([31, 11]) {
        assert_eq!(db.load_character(*id).unwrap().unwrap().state.money, balance);
    }
    // ISV-110: one `party_share` row per receiver with the credited amount, and no `loot_money` row.
    let sql = rusqlite::Connection::open(&world.db_path).unwrap();
    let shares: Vec<(String, i64, i64)> = sql
        .prepare(
            "SELECT kind, to_character, money FROM item_log
             WHERE kind IN ('party_share', 'loot_money') ORDER BY to_character",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut expected: Vec<_> = ids
        .iter()
        .zip([20, 9])
        .map(|(id, money)| ("party_share".to_owned(), i64::try_from(id.0).unwrap(), money))
        .collect();
    expected.sort_by_key(|row| row.1);
    assert_eq!(shares, expected);
}

#[tokio::test]
async fn t_isv_07_party_sees_solo_claims_when_enabled() {
    use cs_bot::proto::{PartyAnswer, PartyInvite};
    for enabled in [false, true] {
        let release = release(&format!(
            "[ground]\nplayer_drop = true\nparty_sees = {enabled}\ndrop_owner_time = 10\n"
        ));
        let item = inventory_slot(0, 2001, 1, 0, 0);
        let (f, ids) = GroundWorld::start(
            &release,
            &[("Finder", std::slice::from_ref(&item), 0), ("Peer", &[], 0)],
        )
        .await;
        let (mut owner, _) = f.login("Finder", ids[0]).await;
        let (mut peer, _) = f.login("Peer", ids[1]).await;
        owner
            .drop_item(ItemDrop {
                seq: 1,
                at: Pos {
                    area: item.place.area,
                    index: item.place.index,
                },
                serial: item.item.serial,
                count: 0,
            })
            .unwrap();
        let msgs = results(&mut owner, 1, ItemCode::Ok).await;
        let id = msgs
            .iter()
            .find_map(|msg| match msg {
                ServerMessage::LootAvailable(loot) => Some(loot.bundle),
                _ => None,
            })
            .unwrap();
        peer.open_loot(id).unwrap();
        let closed = receive(&mut peer, |msg| match msg {
            ServerMessage::LootClosed(closed) => Some(closed),
            _ => None,
        })
        .await;
        assert_eq!((closed.bundle, closed.reason), (id, LootCloseReason::NotAllowed));

        owner.party_invite(PartyInvite { name: "Peer".into() }).unwrap();
        let invite = receive(&mut peer, |msg| match msg {
            ServerMessage::PartyInvited(invite) => Some(invite),
            _ => None,
        })
        .await;
        peer.party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
        receive(&mut peer, |msg| {
            matches!(msg, ServerMessage::PartyInfo(_)).then_some(())
        })
        .await;
        f.advance(1).await;

        if enabled {
            let available = receive(&mut peer, |msg| match msg {
                ServerMessage::LootAvailable(loot) => Some(loot.bundle),
                _ => None,
            })
            .await;
            assert_eq!(available, id);
            peer.open_loot(id).unwrap();
            assert_eq!(contents(&mut peer, id).await.entries[0].item, 2001);
            peer.party_leave().unwrap();
            receive(&mut peer, |msg| {
                matches!(msg, ServerMessage::PartyRemoved(_)).then_some(())
            })
            .await;
            f.advance(1).await;
            let closed = receive(&mut peer, |msg| match msg {
                ServerMessage::LootClosed(closed) => Some(closed),
                _ => None,
            })
            .await;
            assert_eq!((closed.bundle, closed.reason), (id, LootCloseReason::NotAllowed));
            let despawn = receive(&mut peer, |msg| match msg {
                ServerMessage::EntityDespawn(despawn) if despawn.id == id => Some(despawn),
                _ => None,
            })
            .await;
            assert_eq!(despawn.reason, EntityDespawnReason::OutOfRange);
        } else {
            peer.open_loot(id).unwrap();
            let closed = receive(&mut peer, |msg| match msg {
                ServerMessage::LootAvailable(loot) if loot.bundle == id => {
                    unreachable!("solo claim shown to party")
                }
                ServerMessage::LootClosed(closed) => Some(closed),
                _ => None,
            })
            .await;
            assert_eq!((closed.bundle, closed.reason), (id, LootCloseReason::NotAllowed));
        }
        f.server.shutdown().await.unwrap();
    }
}

/// Q-1240: each NPC kill reports its drop outcome, the bundle it left or none, for TST-042 step 3.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn q_1240_kill_reports_its_drop_outcome() {
    let no_drop = "return { drop_money = function() return 0 end }";
    for (money_rule, entries, drops) in [("return {}", DROP_ENTRIES, true), (no_drop, "", false)] {
        let release = release_with_drop_entries("", "corpse_time = 5.0\n", money_rule, entries);
        let (world, ids) = GroundWorld::start(&release, &[("Hunter", &[], 11)]).await;
        let mut outcomes = world.server.subscribe_drop_outcomes().unwrap();
        let (mut hunter, entry) = world.login("Hunter", ids[0]).await;
        let npc = entry.npcs().next().unwrap().clone();
        // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
        hunter.attack_start(npc.id).unwrap();
        let outcome = timeout(WAIT, outcomes.recv()).await.unwrap().unwrap();
        assert_eq!((outcome.victim, outcome.template), (npc.id, 1));
        if drops {
            let bundle = bundle_spawn(&mut hunter, Some(npc.id)).await;
            assert_eq!(outcome.bundle, Some(bundle.id));
        } else {
            assert_eq!(outcome.bundle, None);
        }
    }
}

/// Invite each of `others` into `leader`'s party (the default one-second invite interval applies)
/// and let the zone see the membership.
async fn ground_party(world: &GroundWorld, leader: &mut Bot, others: &mut [(&str, &mut Bot)]) {
    use cs_bot::proto::{PartyAnswer, PartyInvite};
    for (index, (name, bot)) in others.iter_mut().enumerate() {
        if index > 0 {
            sleep(Duration::from_millis(1_100)).await;
        }
        leader.party_invite(PartyInvite { name: (*name).into() }).unwrap();
        let invite = receive(bot, |message| match message {
            ServerMessage::PartyInvited(invite) => Some(invite),
            _ => None,
        })
        .await;
        bot.party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
        receive(bot, |message| {
            matches!(message, ServerMessage::PartyInfo(_)).then_some(())
        })
        .await;
    }
    world.advance(1).await;
}

async fn drop_slot(bot: &mut Bot, seq: u16, slot: &InventorySlot) -> EntityId {
    bot.drop_item(ItemDrop {
        seq,
        at: Pos {
            area: slot.place.area,
            index: slot.place.index,
        },
        serial: slot.item.serial,
        count: 0,
    })
    .unwrap();
    results(bot, seq, ItemCode::Ok)
        .await
        .iter()
        .find_map(|message| match message {
            ServerMessage::LootAvailable(loot) => Some(loot.bundle),
            _ => None,
        })
        .unwrap()
}

fn notices(messages: &[ServerMessage]) -> Vec<(String, String, u32, u64)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::LootNotice(notice) => Some((
                notice.taker.clone(),
                notice.receiver.clone(),
                notice.item,
                notice.count,
            )),
            _ => None,
        })
        .collect()
}

async fn notice(bot: &mut Bot) -> (String, String, u32, u64) {
    receive(bot, |message| match message {
        ServerMessage::LootNotice(notice) => Some((notice.taker, notice.receiver, notice.item, notice.count)),
        _ => None,
    })
    .await
}

fn named(taker: &str, receiver: &str, item: u32, count: u64) -> (String, String, u32, u64) {
    (taker.into(), receiver.into(), item, count)
}

/// ISV-053 (Q-1413, Q-1440): a solo taker gets its own item notice; in a party every member in the
/// zone gets it; round robin starts at the leader; with `ground.party_range_from` `taker` a member
/// within range of the bundle but not of the taker is skipped.
#[tokio::test]
async fn t_isv_07_q_1413_q_1440_item_notices_leader_first_and_range_from_taker() {
    let release = release(
        "[ground]\nplayer_drop = true\nparty_sees = true\ndrop_owner_time = 60\nlifetime = 600\n\
         party_mode = 'round_robin'\nparty_range = 5.0\nparty_range_from = 'taker'\n",
    );
    let hunter_items = [inventory_slot(0, 2001, 1, 0, 0), inventory_slot(1, 2001, 1, 0, 0)];
    let mut peer_item = inventory_slot(0, 2001, 1, 0, 0);
    peer_item.item.serial += 100;
    let (world, ids) = GroundWorld::start(
        &release,
        &[
            ("Hunter", &hunter_items, 0),
            ("Peer", std::slice::from_ref(&peer_item), 0),
            ("Far", &[], 0),
        ],
    )
    .await;
    let (mut hunter, _) = world.login("Hunter", ids[0]).await;
    let (mut peer, _) = world.login("Peer", ids[1]).await;
    let (mut far, _) = world.login("Far", ids[2]).await;

    // Solo: the taker alone is told.
    let own = drop_slot(&mut peer, 1, &peer_item).await;
    peer.take_loot(2, own, Some(0)).unwrap();
    let taken = results(&mut peer, 2, ItemCode::Ok).await;
    assert_eq!(notices(&taken), [named("Peer", "Peer", 2001, 1)]);
    for bot in [&mut hunter, &mut far] {
        session_barrier(bot, |message| matches!(message, ServerMessage::LootNotice(_))).await;
    }

    let first = drop_slot(&mut hunter, 3, &hunter_items[0]).await;
    let second = drop_slot(&mut hunter, 4, &hunter_items[1]).await;
    ground_party(&world, &mut hunter, &mut [("Peer", &mut peer), ("Far", &mut far)]).await;
    goto(&mut far, 12.0).await;

    // Round robin starts at the leader, also when another member takes.
    peer.take_loot(5, first, Some(0)).unwrap();
    let taken = results(&mut peer, 5, ItemCode::Ok).await;
    let expected = named("Peer", "Hunter", 2001, 1);
    assert_eq!(notices(&taken), std::slice::from_ref(&expected));
    assert_eq!(notice(&mut hunter).await, expected);
    assert_eq!(notice(&mut far).await, expected);

    // Peer is 3.5 m from the bundle but 5.5 m from the taker, and Far is out of range: the turn
    // passes both and comes back to the leader.
    goto(&mut hunter, 4.0).await;
    goto(&mut peer, 9.5).await;
    hunter.take_loot(6, second, Some(0)).unwrap();
    let taken = results(&mut hunter, 6, ItemCode::Ok).await;
    let expected = named("Hunter", "Hunter", 2001, 1);
    assert_eq!(notices(&taken), std::slice::from_ref(&expected));
    assert_eq!(notice(&mut peer).await, expected);
    assert_eq!(notice(&mut far).await, expected);
    world.server.shutdown().await.unwrap();
}

/// ISV-053 (Q-1413): after money each credited player gets one notice with its own share; an
/// uncredited member gets none.
#[tokio::test]
async fn t_isv_07_q_1413_money_notices_carry_each_credited_share() {
    let release = release_with_money_rule(
        "[ground]\nparty_range = 5.0\n",
        "corpse_time = 5.0\n",
        "return {}",
    );
    let (world, ids) = GroundWorld::start(
        &release,
        &[("Hunter", &[], 11), ("Peer", &[], 2), ("Far", &[], 0)],
    )
    .await;
    let (mut hunter, entry) = world.login("Hunter", ids[0]).await;
    let (mut peer, _) = world.login("Peer", ids[1]).await;
    let (mut far, _) = world.login("Far", ids[2]).await;
    ground_party(&world, &mut hunter, &mut [("Peer", &mut peer), ("Far", &mut far)]).await;
    goto(&mut far, 12.0).await;

    let npc = entry.npcs().next().unwrap().id;
    // The killing strike falls while the `AttackStart` is handled (WLD-080, Q-2553); two
    // ticks run after it, as when it fell in the first of three.
    hunter.attack_start(npc).unwrap();
    let bundle = bundle_spawn(&mut hunter, Some(npc)).await;
    #[cfg(feature = "test-hooks")]
    world.advance(2).await;
    hunter.take_loot(1, bundle.id, None).unwrap();
    let taken = results(&mut hunter, 1, ItemCode::Ok).await;
    // 7 split between the two in range; the taker keeps the remainder.
    assert_eq!(notices(&taken), [named("Hunter", "Hunter", 0, 4)]);
    assert_eq!(notice(&mut peer).await, named("Hunter", "Peer", 0, 3));
    for bot in [&mut hunter, &mut peer, &mut far] {
        session_barrier(bot, |message| matches!(message, ServerMessage::LootNotice(_))).await;
    }
    world.server.shutdown().await.unwrap();
}

/// ISV-053 §14 (Q-1440): the pickup party view marks a member with a trade open as `busy`.
#[tokio::test]
async fn t_isv_07_q_1440_pickup_view_marks_a_trading_member_busy() {
    let rule = r#"
return {
    party_loot_receiver = function(party, taker, entry, rng)
        for _, member in ipairs(party.members) do
            if member.busy then
                return member.id
            end
        end
        return "0"
    end,
}
"#;
    let release = release_with_money_rule(
        "[ground]\nplayer_drop = true\nparty_sees = true\ndrop_owner_time = 60\nparty_mode = 'round_robin'\n",
        "corpse_time = 5.0\n",
        rule,
    );
    let item = inventory_slot(0, 2001, 1, 0, 0);
    let (world, ids) = GroundWorld::start(
        &release,
        &[
            ("Hunter", std::slice::from_ref(&item), 0),
            ("Peer", &[], 0),
            ("Outsider", &[], 0),
        ],
    )
    .await;
    let (mut hunter, _) = world.login("Hunter", ids[0]).await;
    let (mut peer, _) = world.login("Peer", ids[1]).await;
    let (mut outsider, outsider_id, _) = world.login_with_entity("Outsider", ids[2]).await;
    let bundle = drop_slot(&mut hunter, 1, &item).await;
    ground_party(&world, &mut hunter, &mut [("Peer", &mut peer)]).await;
    peer.ask_trade(outsider_id).unwrap();
    receive(&mut outsider, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    outsider.answer_trade(true).unwrap();
    receive(&mut peer, |message| match message {
        ServerMessage::TradeState(state) if state.state == cs_bot::proto::TradePhase::Open => Some(()),
        _ => None,
    })
    .await;

    // Without `busy` the rule's "0" falls back to round robin, which starts at the leader.
    hunter.take_loot(2, bundle, Some(0)).unwrap();
    let taken = results(&mut hunter, 2, ItemCode::Ok).await;
    assert_eq!(notices(&taken), [named("Hunter", "Peer", 2001, 1)]);
    world.server.shutdown().await.unwrap();
}
