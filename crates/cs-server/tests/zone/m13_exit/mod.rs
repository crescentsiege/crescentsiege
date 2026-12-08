//! Seeded loopback TLS sessions for the M13 server exit (TST-004).

#![allow(clippy::panic, reason = "exit failures name the step and message ID")]

mod boards;
mod extras;
mod familiars;
mod fixture;
mod merchants;
mod overlay;

use std::{cell::RefCell, collections::BTreeSet, str::FromStr, time::Duration};

use cs_bot::{Bot, BotTls, proto::*};
use cs_formats::table::{RowRef, Value as Cell};
use cs_pack_core::Role as PackRole;
use cs_server::{
    content::{ContentBundle, ContentError},
    server::{CombatTestCommand as Command, CombatTestReply as Reply, ServerError},
};
use cs_storage::CharId;
use tokio::time::{sleep, timeout};

use super::{
    m6_exit::{join_as, profile_release},
    m9_exit::starting_character,
    network_support::recv_without_server_clock,
    *,
};
use overlay::Overlay;

const WORLD: u16 = 1;
const A: &str = "ExitAlpha";
const B: &str = "ExitBeta";
const A2: &str = "ExitReserve";
const GM: &str = "ExitGuide";
const CLOCK: i64 = 1_767_311_999; // One second before UTC midnight.

struct Realm {
    server: Server,
    tls: BotTls,
    db: rusqlite::Connection,
    nation: u8,
    helper_gm: GmLevel,
    zones: RefCell<BTreeSet<ZoneId>>,
}

impl Realm {
    async fn command(&self, zone: ZoneId, command: Command) -> Reply {
        timeout(WAIT, self.server.test_combat(WORLD, zone, command))
            .await
            .expect("M13 zone command timed out")
            .expect("M13 zone command refused")
    }

    async fn join(&self, name: &'static str, zone: ZoneId, xyz: [f32; 3]) -> Peer {
        self.zones.borrow_mut().insert(zone);
        let Reply::GroundPoint(position) = self.command(zone, Command::GroundPoint(xyz)).await else {
            panic!("no walkable start for {name} in zone {zone}");
        };
        let gm = if name == GM {
            self.helper_gm
        } else {
            GmLevel::Player
        };
        let setup = starting_character(self.server.content(), zone, self.nation, name, gm, position);
        let (bot, entered, entry) = timeout(WAIT, join_as(&self.server, &self.tls, setup))
            .await
            .unwrap();
        assert_eq!((entered.zone, entered.self_state.nation), (zone, self.nation));
        assert_eq!(entry.inventory.unwrap().money, 0);
        let peer = Peer {
            bot,
            name,
            id: CharId(entered.self_state.id),
            entity: entered.entity,
            zone,
            level: entered.self_state.level,
            position: entered.position,
            trace: Vec::new(),
        };
        assert!(matches!(
            self.command(zone, Command::Protect(peer.entity, false)).await,
            Reply::Applied
        ));
        peer
    }

    async fn trio(&self, zone: ZoneId, position: [f32; 3]) -> (Peer, Peer, Peer) {
        let [x, y, z] = position;
        let gm = self.join(GM, zone, position).await;
        let a = self.join(A, zone, [x, y, z + 0.1]).await;
        let b = self.join(B, zone, [x, y, z + 0.2]).await;
        (a, b, gm)
    }

    async fn tick(&self) {
        let zones: Vec<_> = self.zones.borrow().iter().copied().collect();
        for zone in zones {
            self.command(zone, Command::AdvanceTicks(1)).await;
        }
    }

    fn anchor(&self, zone: ZoneId) -> [f32; 3] {
        self.server.content().hosted_zones[&zone].data.start.position
    }

    async fn npc(&self, zone: ZoneId, template: u32, expected: Option<[f32; 3]>) -> (EntityId, [f32; 3]) {
        let Reply::NpcSpawn { id, position, .. } = self.command(zone, Command::SpawnedNpc(template)).await
        else {
            panic!("scenario NPC template {template} did not spawn in zone {zone}");
        };
        if let Some(expected) = expected {
            assert!(
                expected
                    .iter()
                    .zip(position)
                    .all(|(expected, actual)| (expected - actual).abs() < 0.2),
                "scenario coordinates differ from NPC template {template} in zone {zone}"
            );
        }
        (id, expected.unwrap_or(position))
    }

    async fn saved(&self, peer: &Peer) -> CharacterState {
        self.server
            .storage()
            .load_character(peer.id)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
    }

    fn int(&self, key: &str) -> u64 {
        self.server
            .content()
            .profile
            .int(key)
            .unwrap()
            .try_into()
            .unwrap()
    }
}

struct Peer {
    bot: Bot,
    name: &'static str,
    id: CharId,
    entity: EntityId,
    zone: ZoneId,
    level: u16,
    position: [f32; 3],
    trace: Vec<ServerMessage>,
}

impl Peer {
    async fn receive<T>(
        &mut self,
        realm: &Realm,
        step: &str,
        select: impl FnMut(&ServerMessage) -> Option<T>,
    ) -> T {
        self.receive_with_ticks(realm, step, true, select).await
    }

    async fn receive_with_ticks<T>(
        &mut self,
        realm: &Realm,
        step: &str,
        tick: bool,
        mut select: impl FnMut(&ServerMessage) -> Option<T>,
    ) -> T {
        timeout(WAIT, async {
            tokio::select! {
                result = async {
                    loop {
                        let message = recv_without_server_clock(&mut self.bot).await.unwrap_or_else(|_| panic!("{} disconnected during {step}", self.name));
                        let result = select(&message);
                        self.trace.push(message);
                        if let Some(value) = result {
                            break value;
                        }
                    }
                } => result,
                () = async {
                    loop {
                        realm.tick().await;
                        sleep(Duration::from_millis(2)).await;
                    }
                }, if tick => unreachable!(),
            }
        }).await.unwrap_or_else(|_| {
            let recent: Vec<_> = self.trace.iter().rev().take(12).map(ServerMessage::id).collect();
            panic!("{} waiting for {step}, last message IDs {recent:?}", self.name)
        })
    }

    async fn before<T>(
        &mut self,
        realm: &Realm,
        seq: u16,
        step: &str,
        mut select: impl FnMut(&ServerMessage) -> Option<T>,
    ) -> T {
        self.receive(realm, step, |msg| {
            if let ServerMessage::ItemResult(result) = msg {
                assert_ne!(
                    result.seq, seq,
                    "{step} must precede ItemResult ({:?})",
                    result.code
                );
            }
            select(msg)
        })
        .await
    }

    async fn ok(&mut self, realm: &Realm, seq: u16) {
        self.receive(realm, "ItemResult", |msg| match msg {
            ServerMessage::ItemResult(result) => {
                assert_eq!((result.seq, result.code), (seq, ItemCode::Ok));
                Some(())
            }
            _ => None,
        })
        .await;
    }

    async fn sync(&mut self, realm: &Realm) {
        self.sync_with_ticks(realm, true).await;
    }

    async fn sync_with_ticks(&mut self, realm: &Realm, tick: bool) {
        let id = self.entity;
        self.bot.class_change_query(id).unwrap();
        self.receive_with_ticks(realm, "zone barrier", tick, |msg| {
            matches!(msg, ServerMessage::ClassChangeOffer(offer) if offer.npc == id).then_some(())
        })
        .await;
    }

    async fn gm(&mut self, realm: &Realm, step: &str, line: &str) {
        timeout(WAIT, async {
            loop {
                self.bot.gm_command(line).unwrap();
                let result = self
                    .receive(realm, step, |msg| match msg {
                        ServerMessage::GmResult(result) => Some(result.clone()),
                        _ => None,
                    })
                    .await;
                if result.ok {
                    break;
                }
                match result.text.as_str() {
                    "an item transfer is pending" | "item operation failed (Busy)" => realm.tick().await,
                    "item operation failed (MoneyLimit)" => panic!("GM money exceeded the carried limit"),
                    "item operation failed (Stale)" | "no such player" => {
                        panic!("GM target unavailable during {step}")
                    }
                    "could not derive stats for that level" => panic!("GM level could not derive stats"),
                    text if text.starts_with("level must be in") => {
                        panic!("GM level outside the profile range")
                    }
                    _ => panic!("GM operation failed: {step}"),
                };
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("GM operation stayed busy");
    }

    async fn give(&mut self, realm: &Realm, target: &mut Peer, item: u32, count: u32) -> (Pos, ItemInst) {
        self.gm(realm, "give", &format!("give {item} {count} {}", target.name))
            .await;
        target
            .receive(realm, "GM item grant", |msg| match msg {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                    update.changes.iter().find_map(|change| {
                        let inst = change.inst.as_ref()?;
                        (inst.item == item).then(|| (change.pos.clone(), inst.clone()))
                    })
                }
                _ => None,
            })
            .await
    }

    async fn money(&mut self, realm: &Realm, target: &mut Peer, money: u64) {
        if money == 0 {
            return;
        }
        self.gm(realm, "money", &format!("money {money} {}", target.name))
            .await;
        target.receive(realm, "GM money grant", |msg| {
            matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm && update.money == Some(money)).then_some(())
        }).await;
    }

    async fn level(&mut self, realm: &Realm, target: &mut Peer, level: u16) {
        if level != target.level {
            self.gm(realm, "level", &format!("level {level} {}", target.name))
                .await;
            let entity = target.entity;
            target.receive(realm, "GM level change", |msg| {
                matches!(msg, ServerMessage::LevelChange(change) if change.id == entity && change.level == level).then_some(())
            }).await;
            target.level = level;
        }
    }

    async fn inventory(&mut self, realm: &Realm, reason: InventoryReason, seq: u16) -> InventoryUpdate {
        let select = |msg: &ServerMessage| match msg {
            ServerMessage::InventoryUpdate(update) if update.reason == reason => Some(update.clone()),
            _ => None,
        };
        self.before(realm, seq, "InventoryUpdate", select).await
    }

    async fn partner_decided(&mut self, realm: &Realm) {
        self.receive(realm, "partner decided", |msg| {
            matches!(msg, ServerMessage::TradeState(state)
                if state.state == TradePhase::Open && state.decided_partner && !state.decided_self)
            .then_some(())
        })
        .await;
    }

    async fn trade_state(&mut self, realm: &Realm, state: TradePhase, reason: Option<TradeReason>) {
        self.receive(realm, "TradeState", |msg| match msg {
            ServerMessage::TradeState(trade) if trade.state == state => {
                assert_eq!(trade.reason, reason);
                Some(())
            }
            _ => None,
        })
        .await;
    }
}

fn number(row: RowRef<'_>, key: &str) -> Option<u64> {
    match row.get(key) {
        Some(Cell::UInt(value)) => Some(value),
        _ => None,
    }
}

fn id(row: RowRef<'_>, key: &str) -> Option<u32> {
    number(row, key)?.try_into().ok()
}

fn rows<'a>(content: &'a ContentBundle, table: &str) -> impl Iterator<Item = RowRef<'a>> {
    content
        .tables
        .get(table)
        .into_iter()
        .flat_map(|table| table.rows())
}

fn tradeable(row: RowRef<'_>) -> bool {
    !matches!(row.get("flags"), Some(Cell::Flags(flags)) if flags.contains("no_trade"))
}

fn bag_areas(content: &ContentBundle) -> Vec<u8> {
    let Some(areas) = content.tables.get("inventory_areas") else {
        return vec![1];
    };
    areas
        .rows()
        .filter(|row| {
            matches!(
                row.get("kind"),
                Some(Cell::Enum {
                    name: "bag" | "extra",
                    ..
                })
            )
        })
        .filter_map(|row| id(row, "id")?.try_into().ok())
        .collect()
}

fn entry_zones(content: &ContentBundle, nation: u8) -> impl Iterator<Item = ZoneId> + '_ {
    use cs_profile::ProfileValue;
    let war_zones: BTreeSet<_> = content
        .profile
        .list("war.definitions")
        .into_iter()
        .flatten()
        .filter_map(|definition| {
            let ProfileValue::Record(fields) = definition else {
                return None;
            };
            let ProfileValue::List(zones) = fields.get("zones")? else {
                return None;
            };
            Some(zones)
        })
        .flatten()
        .filter_map(|zone| match zone {
            ProfileValue::Int(id) => ZoneId::try_from(*id).ok(),
            _ => None,
        })
        .collect();
    let homes_closed = content.profile.bool("war.homes_closed").unwrap_or_default();
    content.hosted_zones.keys().copied().filter(move |zone| {
        let home = content.tables["zones"]
            .get(u32::from(*zone))
            .and_then(|row| id(row, "home_nation"))
            .unwrap_or(0);
        !war_zones.contains(zone) && (!homes_closed || home == 0 || home == u32::from(nation))
    })
}

/// Scenario variables belong to the optional packaged replay.
#[derive(Clone, Copy)]
struct Inputs {
    packaged: bool,
}

impl Inputs {
    fn get<T: FromStr>(self, suffix: &str) -> Option<T> {
        if !self.packaged {
            return None;
        }
        let name = format!("CS_M13_EXIT_{suffix}");
        match std::env::var(&name) {
            Ok(value) => Some(value.parse().unwrap_or_else(|_| panic!("invalid {name}"))),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => panic!("invalid {name}"),
        }
    }

    fn check<T: FromStr + PartialEq>(self, suffix: &str, actual: T) {
        if let Some(expected) = self.get::<T>(suffix) {
            assert!(
                expected == actual,
                "CS_M13_EXIT_{suffix} differs from the scenario"
            );
        }
    }

    fn coordinates<const N: usize>(self, suffix: &str) -> Option<[f32; N]> {
        let raw: String = self.get(suffix)?;
        let coordinates: Vec<f32> = raw
            .split(',')
            .map(|part| {
                part.trim()
                    .parse()
                    .ok()
                    .filter(|number: &f32| number.is_finite())
                    .unwrap_or_else(|| panic!("invalid CS_M13_EXIT_{suffix} coordinate"))
            })
            .collect();
        Some(
            coordinates
                .try_into()
                .unwrap_or_else(|_| panic!("invalid CS_M13_EXIT_{suffix} coordinate count")),
        )
    }

    fn utc(self, suffix: &str) -> Option<i64> {
        let text: String = self.get(suffix)?;
        Some(
            OffsetDateTime::parse(&text, &time::format_description::well_known::Rfc3339)
                .unwrap_or_else(|_| panic!("invalid CS_M13_EXIT_{suffix} timestamp"))
                .unix_timestamp(),
        )
    }

    fn zone(self, content: &ContentBundle, nation: u8) -> impl Iterator<Item = ZoneId> + '_ {
        let selected: Option<ZoneId> = self.get("ZONE");
        if let Some(zone) = selected {
            assert!(
                entry_zones(content, nation).any(|id| id == zone),
                "CS_M13_EXIT_ZONE is unavailable for the player nation"
            );
        }
        entry_zones(content, nation).filter(move |id| selected.is_none_or(|zone| zone == *id))
    }
}

async fn exercise<S>(
    test: &str,
    seed: u64,
    prepare: fn(&ContentBundle, u8, Inputs, &mut Overlay) -> Result<S, &'static str>,
    run: impl AsyncFn(&Realm, &S) -> [Peer; 2],
) {
    exercise_with(test, seed, &[("synthetic", fixture::synthetic())], prepare, run).await;
}

fn first_clause(message: &str) -> &str {
    message.split([':', '\n']).next().unwrap_or_default()
}

fn table_name(asset: &str) -> Option<&str> {
    let name = asset
        .strip_prefix(cs_profile::COMPILED_TABLE_PREFIX)?
        .strip_suffix(cs_profile::COMPILED_TABLE_SUFFIX)?;
    cs_formats::table::ids::is_valid_table_name(name).then_some(name)
}

pub(crate) fn start_error_summary(error: &ServerError) -> String {
    let message = error.to_string();
    let category = first_clause(&message);
    let identifier = match error {
        ServerError::Content(ContentError::Profile(details)) => {
            let schema = cs_profile::engine::profile_schema().ok();
            first_clause(details)
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .find(|key| {
                    schema
                        .as_ref()
                        .is_some_and(|schema| schema.entry(key).is_some() || schema.is_group(key))
                })
        }
        ServerError::Content(ContentError::Validation(details)) => details.lines().find_map(|line| {
            table_name(first_clause(line)).or_else(|| {
                let (_, key) = line.split_once(": key `")?;
                let (key, _) = key.split_once('`')?;
                (cs_profile::is_valid_entry_name(key) || cs_profile::is_valid_segment(key)).then_some(key)
            })
        }),
        ServerError::Content(ContentError::MissingServerAsset { asset, .. }) => table_name(asset),
        _ => None,
    };
    identifier.map_or_else(|| category.to_owned(), |id| format!("{category}, {id}"))
}

#[test]
fn m13_exit_packaged_start_error_reports_only_category_and_identifier() {
    for (error, expected) in [
        (
            ContentError::Profile("clan_battle requires two distinct areas and a stands area".into()),
            "profile load failed (ARCH-043), clan_battle",
        ),
        (
            ContentError::Profile("mail.refuse_items: release-specific value".into()),
            "profile load failed (ARCH-043), mail.refuse_items",
        ),
        (
            ContentError::Validation("tables/npc_combat.cstbl: release-specific value".into()),
            "server content validation failed, npc_combat",
        ),
        (
            ContentError::Validation(
                "profile not loaded: profile/mail.toml: key `refuse_items`: release-specific value".into(),
            ),
            "server content validation failed, refuse_items",
        ),
        (
            ContentError::Profile("unstructured error: release-specific value".into()),
            "profile load failed (ARCH-043)",
        ),
    ] {
        assert_eq!(start_error_summary(&error.into()), expected);
    }
}

async fn exercise_with<S, E: std::fmt::Display, const N: usize>(
    test: &str,
    seed: u64,
    synthetic: &[(&str, BuiltRelease)],
    prepare: fn(&ContentBundle, u8, Inputs, &mut Overlay) -> Result<S, E>,
    run: impl AsyncFn(&Realm, &S) -> [Peer; N],
) {
    let (_, _, base, _) = login_network::fixture(&synthetic[0].1);
    let external = std::env::var_os("CS_M13_EXIT_RELEASE").map(PathBuf::from);
    for (root, label) in synthetic
        .iter()
        .map(|(label, release)| (release.root.as_path(), *label))
        .chain(external.as_deref().map(|root| (root, "packaged")))
    {
        let inputs = Inputs {
            packaged: label == "packaged",
        };
        let seed = inputs.get("SEED").unwrap_or(seed);
        let nation = inputs.get("NATION").unwrap_or(1);
        let helper_gm =
            GmLevel::try_from(inputs.get("HELPER_GM").unwrap_or(3)).expect("invalid CS_M13_EXIT_HELPER_GM");
        inputs.check("PLAYER_COUNT", N);
        let mut cfg = base.content.clone();
        profile_release(&mut cfg, root);
        if cfg.realm_file.is_some() {
            cfg.release_dir = Some(root.to_owned());
        }
        let content = content::load_content(&cfg).unwrap_or_else(|error| {
            if !inputs.packaged {
                panic!("{test} {label} content: {error}");
            }
            if let content::ContentError::Validation(problems) = &error
                && problems.contains("table was built with schema")
            {
                panic!("{test} packaged release has an incompatible compiled table schema");
            }
            panic!("{test} could not load the {label} release");
        });
        let mut overlay = Overlay::default();
        let scenario = match prepare(&content, nation, inputs, &mut overlay) {
            Ok(scenario) => scenario,
            // A release named by CS_M13_EXIT_RELEASE that can't stage the session fails it: an exit run never
            // passes by skipping. The reason names ids and categories only, never data values.
            Err(reason) => panic!("{test} {label} fixture: {reason}"),
        };
        let release = overlay.compose(root, &content);
        drop(content);
        let mut streams = Vec::new();
        for _ in 0..2 {
            let (_work, _, mut config, tls) = login_network::fixture(&release);
            profile_release(&mut config.content, &release.root);
            config.manual_zone_ticks_for_test = true;
            config.worlds[0].simulation_seed = Some(seed);
            config.worlds[0].outbound_capacity = 4096;
            config.login.password_hash.memory_kib = 1024;
            config.limits.rate_gm_burst = 128;
            config.limits.rate_items_burst = 128;
            // Bundle checks drain the connection at each manual tick to locate pickup in simulation time.
            config.limits.rate_other_burst = 8192;
            let db_path = config.storage.path.clone();
            let server = Server::start(config).await.unwrap_or_else(|error| {
                if !inputs.packaged {
                    panic!("{test} {label} overlay: {error}");
                }
                let summary = start_error_summary(&error);
                panic!("{test} {label} overlay failed to start: {summary}");
            });
            server.set_fortune_time_for_test(CLOCK);
            let realm = Realm {
                server,
                tls,
                db: rusqlite::Connection::open(db_path).unwrap(),
                nation,
                helper_gm,
                zones: RefCell::default(),
            };
            let peers = run(&realm, &scenario).await;
            streams.push(peers.map(|peer| wire_stream(peer.trace)));
            realm.server.shutdown().await.unwrap();
        }
        for ((left, right), who) in streams[0].iter().zip(&streams[1]).zip([A, B]) {
            assert_eq!(left.len(), right.len(), "{test} {label} {who} trace length");
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                assert!(
                    left == right,
                    "{test} {label} {who} wire packet {index} differed (message IDs {} and {})",
                    left.0,
                    right.0
                );
            }
        }
        println!("{test} {label} replay passed");
    }
    if external.is_none() {
        println!("{test} packaged release skipped: CS_M13_EXIT_RELEASE is unset");
    }
}

fn wire_stream(trace: Vec<ServerMessage>) -> Vec<(u16, Vec<u8>)> {
    let companions: BTreeSet<_> = trace
        .iter()
        .filter_map(|message| match message {
            ServerMessage::CompanionInfo(info) => Some(info.id),
            _ => None,
        })
        .collect();
    trace
        .into_iter()
        .filter(|msg| {
            matches!(
                msg,
                ServerMessage::StallPlaces(_)
                    | ServerMessage::StallSign(_)
                    | ServerMessage::StallContents(_)
                    | ServerMessage::StallSold(_)
                    | ServerMessage::MallOpen(_)
                    | ServerMessage::MallBalance(_)
                    | ServerMessage::MallClosed(_)
                    | ServerMessage::ItemResult(_)
                    | ServerMessage::InventoryUpdate(_)
                    | ServerMessage::FormChoiceOpen(_)
                    | ServerMessage::FormChoiceClose(_)
                    | ServerMessage::SkillFire(_)
                    | ServerMessage::SkillFailed(_)
                    | ServerMessage::SkillCastStart(_)
                    | ServerMessage::SkillEffect(_)
                    | ServerMessage::FortuneOpen(_)
                    | ServerMessage::FortuneCard(_)
                    | ServerMessage::FortuneClose(_)
                    | ServerMessage::NpcMenu(_)
                    | ServerMessage::NpcQuestList(_)
                    | ServerMessage::NpcWindowClose(_)
                    | ServerMessage::SealCandidates(_)
                    | ServerMessage::SealRecords(_)
                    | ServerMessage::CharacterList(_)
                    | ServerMessage::SaleBoardList(_)
                    | ServerMessage::TradeAsked(_)
                    | ServerMessage::TradeState(_)
                    | ServerMessage::TradeOffers(_)
                    | ServerMessage::ServiceOpen(_)
                    | ServerMessage::ServiceResult(_)
                    | ServerMessage::FamiliarRecords(_)
                    | ServerMessage::CompanionInfo(_)
                    | ServerMessage::CompanionVitals(_)
                    | ServerMessage::CompanionGone(_)
                    | ServerMessage::FamiliarFeedResult(_)
                    | ServerMessage::FamiliarProgress(_)
                    | ServerMessage::CompanionCommandResult(_)
                    | ServerMessage::CompanionStanceChanged(_)
                    | ServerMessage::CompanionTarget(_)
                    | ServerMessage::LootAvailable(_)
                    | ServerMessage::LootContents(_)
                    | ServerMessage::LootClosed(_)
            ) || matches!(msg, ServerMessage::EntityLooks(looks) if looks.form != 0)
                || matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some())
                || matches!(msg, ServerMessage::EntityDespawn(gone) if companions.contains(&gone.id))
        })
        .map(|msg| (msg.id(), msg.encode(PROTOCOL_VERSION.minor).unwrap()))
        .collect()
}
