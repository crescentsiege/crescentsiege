//! Storage opening fees and money (ISV-071, ISV-072): their item-log rows (ISV-110), the open
//! session's range to the storage NPC (ISV-060), and items stored past the area's size (Q-2428).

use super::*;

/// [`transfer_world`] with the item values `values`, on the database file `db`.
pub(super) async fn transfer_world_on_file(values: &str, db: &std::path::Path) -> World {
    let manifest = manifest(&["looks", "items"]);
    let files = [
        ("profile/profile.toml", manifest.as_str()),
        ("profile/items.toml", values),
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        ("tables/npc_templates.toml", "[[row]]\nid = 1\nkind = 'npc'"),
        ("tables/npc_combat.toml", "[[row]]\nid = 1"),
        ("zones/synthetic.cszsrv", KEEP),
    ];
    World::start_on_file(&files, |_| (), db).await
}

/// ISV-071, ISV-072, ISV-110: the opening fee is logged as `fee` from the character (to the NPC),
/// a deposit as `store` from the character (to storage), a withdrawal as `withdraw` to the
/// character (from storage), each with its amount.
#[tokio::test]
async fn isv_071_072_110_storage_fee_and_money_are_logged_from_the_character_and_back_to_it() {
    let _timed = Timed::start("storage_money_log");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = transfer_world_on_file("[inventory]\nmoney_max=100\n[storage]\nopen_fee=7", &db).await;
    let account = world.account("keeper", GmLevel::Player).await;
    let id = world
        .character(account, Seed::new("Keeper", vec![]).money(50))
        .await;
    let npc = storage_npc(&world).await;
    let (mut bot, _, _) = world.join("keeper", id).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, id, npc));
    assert_eq!(message(&mut bot, inventory_update).await.money, Some(43));
    storage_open(&mut bot).await;
    money(&bot, 1, MoneyPlace::Carried, MoneyPlace::Storage, 20);
    storage_transfer(&mut bot, 1, 23, 20).await;
    money(&bot, 2, MoneyPlace::Storage, MoneyPlace::Carried, 5);
    storage_transfer(&mut bot, 2, 28, 15).await;

    let sql = rusqlite::Connection::open(&db).unwrap();
    let rows: Vec<(String, Option<i64>, Option<i64>, i64)> = sql
        .prepare(
            "SELECT kind, from_character, to_character, money FROM item_log \
             WHERE kind IN ('fee', 'store', 'withdraw') ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let keeper = i64::try_from(id.0).unwrap();
    assert_eq!(
        rows,
        [
            ("fee".to_owned(), Some(keeper), None, 7),
            ("store".to_owned(), Some(keeper), None, 20),
            ("withdraw".to_owned(), None, Some(keeper), 5),
        ]
    );
    world.end().await;
}

/// ISV-060, ISV-072: storage money needs the storage NPC within `npc.window_range`; out of range
/// the window closes with `too_far`, the request answers `too_far`, and nothing moves.
#[tokio::test]
async fn isv_060_072_storage_money_out_of_the_npcs_range_closes_the_window_too_far() {
    let _timed = Timed::start("storage_money_range");
    let world = transfer_world("[inventory]\nmoney_max=100\n[storage]\nopen_fee=0", None, false).await;
    let account = world.account("keeper", GmLevel::Player).await;
    let id = world
        .character(account, Seed::new("Keeper", vec![]).money(50))
        .await;
    let npc = storage_npc(&world).await;
    let (mut bot, _, _) = world.join("keeper", id).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, id, npc));
    storage_open(&mut bot).await;
    money(&bot, 1, MoneyPlace::Carried, MoneyPlace::Storage, 5);
    storage_transfer(&mut bot, 1, 45, 5).await;

    world
        .applied(CombatTestCommand::MoveNpc(npc, [30.0, 0.0, 5.0]))
        .await;
    money(&bot, 2, MoneyPlace::Carried, MoneyPlace::Storage, 5);
    let closed = storage_close(&mut bot, ItemCode::TooFar).await;
    assert_eq!(closed.npc, npc);
    result(&mut bot, 2, ItemCode::TooFar).await;
    assert_eq!(
        stored(&world, StorageOwner::Account(WORLD, account)).await.money,
        5
    );
    world.end().await;
}

/// Captured log lines of one module, for a test run alone (crate::test_process).
#[derive(Clone, Default)]
struct Audit(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Audit {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Audit {
    fn subscriber(&self, target: &'static str) -> impl tracing::Subscriber + use<> {
        use tracing_subscriber::Layer as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(tracing_subscriber::filter::filter_fn(move |metadata| {
                    metadata.target() == target
                })),
        )
    }

    /// The captured lines that carry `message`.
    fn lines(&self, message: &str) -> Vec<String> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .filter(|line| line.contains(message))
            .map(str::to_owned)
            .collect()
    }
}

/// The storage world of [`transfer_world_on_file`] with the inventory areas `areas`, its storage
/// module's log lines captured in `audit`.
async fn storage_world_logged(areas: &str, db: &std::path::Path, audit: &Audit) -> World {
    use tracing::instrument::WithSubscriber as _;

    let manifest = manifest(&["looks", "items"]);
    let files = [
        ("profile/profile.toml", manifest.as_str()),
        (
            "profile/items.toml",
            "[inventory]\nmoney_max=1000\n[storage]\nopen_fee=0",
        ),
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/inventory_areas.toml", areas),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        ("tables/npc_templates.toml", "[[row]]\nid = 1\nkind = 'npc'"),
        ("tables/npc_combat.toml", "[[row]]\nid = 1"),
        ("zones/synthetic.cszsrv", KEEP),
    ];
    let release = crate::synthetic_release::build(&files);
    let config = World::config(&release, |_| ());
    World {
        harness: cs_server::server::Harness::start_on_file(config, db)
            .with_subscriber(audit.subscriber("cs_server::zone::inventory::storage"))
            .await
            .unwrap(),
        _release: release,
    }
}

/// The places and serials of a storage list, in place order.
fn stored_places(slots: impl IntoIterator<Item = (u16, u64)>) -> Vec<(u16, u64)> {
    let mut places: Vec<_> = slots.into_iter().collect();
    places.sort_unstable();
    places
}

/// Open the storage of `id` (account `keeper`) in `world`: its `StorageOpen`, and the bot and NPC.
async fn open_kept(world: &World, id: CharId) -> (Bot, EntityId, StorageOpen) {
    let npc = storage_npc(world).await;
    let (mut bot, _, _) = world.join("keeper", id).await;
    assert!(world.server().open_storage_for_test(WORLD, 1, id, npc));
    let opened = storage_open(&mut bot).await;
    (bot, npc, opened)
}

/// ISV-071 (Q-2428): a stored item whose place is at or past the storage area's `size` (the
/// profile's area was made smaller) does not refuse the opening: the storage opens with the other
/// items and the money, without it, and the opening logs one warning with the character and the
/// number of such items. It stays stored, at its place, through a deposit and a withdrawal; a
/// request naming its place is `stale` (ISV-030) and a deposit cannot overwrite it. After a
/// restart with the area enlarged again it is still stored and back in `StorageOpen` at its place.
#[tokio::test]
async fn isv_071_an_item_stored_past_the_areas_size_stays_stored_and_comes_back() {
    let _timed = Timed::start("storage_outside");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::isv_071_an_item_stored_past_the_areas_size_stays_stored_and_comes_back"
    )) {
        return;
    }
    const WARNING: &str = "storage opened with items past its area's size";
    let small = AREAS.replacen("kind = 'storage'\nsize = 4", "kind = 'storage'\nsize = 2", 1);
    assert_ne!(small, AREAS, "the storage area is made smaller");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let audit = Audit::default();

    // The area has places 0 and 1; places 2 (at the size) and 3 (past it) are outside.
    let world = storage_world_logged(&small, &db, &audit).await;
    let account = world.account("keeper", GmLevel::Player).await;
    let carried = vec![instance(1, 0, 51, 1001, 1), instance(1, 1, 52, 2007, 2)];
    let id = world
        .character(account, Seed::new("Keeper", carried.clone()).money(50))
        .await;
    let owner = StorageOwner::Account(WORLD, account);
    world
        .storage()
        .commit_item_transfer(ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                id,
                ItemHoldings {
                    slots: carried,
                    money: 50,
                    revision: 0,
                },
            )],
            storage: Some((
                owner,
                ItemHoldings {
                    slots: vec![
                        instance(2, 0, 61, 1001, 1),
                        instance(2, 2, 62, 2007, 4),
                        instance(2, 3, 63, 1001, 1),
                    ],
                    money: 30,
                    revision: 0,
                },
            )),
            log: vec![],
        })
        .unwrap()
        .await
        .unwrap();
    let (mut bot, npc, opened) = open_kept(&world, id).await;
    assert_eq!((opened.area, opened.size, opened.money), (2, 2, 30));
    assert_eq!(
        stored_places(opened.slots.iter().map(|slot| (slot.pos.index, slot.inst.serial))),
        [(0, 61)],
        "the opening leaves out the items outside the area"
    );
    let warned = audit.lines(WARNING);
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].contains(&format!("character={id}")) && warned[0].contains("outside=2"),
        "{warned:?}"
    );

    // ISV-030: a withdrawal naming an outside place, and a deposit onto one, are `stale`.
    move_item(&bot, 1, 63, (2, 3), (1, 2), 0);
    result(&mut bot, 1, ItemCode::Stale).await;
    move_item(&bot, 2, 52, (1, 1), (2, 2), 0);
    result(&mut bot, 2, ItemCode::Stale).await;
    // A deposit into the area, then a withdrawal from it.
    move_item(&bot, 3, 51, (1, 0), (2, 1), 0);
    let deposit = result(&mut bot, 3, ItemCode::Ok).await.storage.unwrap();
    assert_eq!(
        stored_places(
            deposit
                .slots
                .iter()
                .map(|slot| (slot.pos.index, slot.inst.serial))
        ),
        [(0, 61), (1, 51)]
    );
    move_item(&bot, 4, 61, (2, 0), (1, 0), 0);
    let withdrawal = result(&mut bot, 4, ItemCode::Ok).await.storage.unwrap();
    assert_eq!(
        stored_places(
            withdrawal
                .slots
                .iter()
                .map(|slot| (slot.pos.index, slot.inst.serial))
        ),
        [(1, 51)]
    );
    let kept = |holdings: ItemHoldings| {
        (
            stored_places(
                holdings
                    .slots
                    .iter()
                    .map(|slot| (slot.place.index, slot.item.serial)),
            ),
            holdings
                .slots
                .iter()
                .find(|slot| slot.item.serial == 62)
                .map(|slot| slot.item.count),
            holdings.money,
        )
    };
    let after_moves = (vec![(1, 51), (2, 62), (3, 63)], Some(4), 30);
    assert_eq!(
        kept(stored(&world, owner).await),
        after_moves,
        "the outside items stay stored as they were"
    );
    close_storage(&bot, npc);
    drop(bot);
    world.end().await;

    // A restart with the area enlarged again: the items are still stored, back in the opening at
    // their places, and nothing is warned.
    let world = storage_world_logged(AREAS, &db, &audit).await;
    assert_eq!(kept(stored(&world, owner).await), after_moves);
    let (bot, npc, opened) = open_kept(&world, id).await;
    assert_eq!((opened.size, opened.money), (4, 30));
    assert_eq!(
        opened
            .slots
            .iter()
            .map(|slot| (slot.pos.index, slot.inst.serial, slot.inst.count))
            .collect::<std::collections::BTreeSet<_>>(),
        [(1, 51, 1), (2, 62, 4), (3, 63, 1)].into(),
    );
    assert_eq!(
        audit.lines(WARNING).len(),
        1,
        "a storage within its size is not warned"
    );
    close_storage(&bot, npc);
    drop(bot);
    world.end().await;
}
