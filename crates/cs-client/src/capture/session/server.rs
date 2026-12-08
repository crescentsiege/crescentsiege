//! Disposable loopback server for a packaged reference run.

use std::{cell::RefCell, collections::BTreeMap, ffi::OsStr, fs, path::Path, sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_engine::assets::{PrerequisiteMissing, ReleaseProfile, Result};
use cs_formats::{
    strings,
    table::{KeyRef, Value},
};
use cs_profile::{
    ProfileSource,
    engine::{companion_tables::INVENTORY_AREAS, engine_tables, fonts, profile_schema},
};
use cs_proto::{EntityId, ServerMessage};
use cs_server::{
    config::ServerConfig,
    content::{self, ContentBundle, ContentCheckReport},
    data::skills::SkillTables,
    server::{DropOutcome, Server},
};
use cs_storage::{
    CharId, CharacterState, Clock, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter,
    SqliteStorage, Storage, SystemClock, password,
};
use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile, ItemView};
use rcgen::PublicKeyData as _;
use tracing::dispatcher::{self, DefaultGuard};

use super::{
    Content, Endpoint,
    bots::{Login, PlayerBot, SeededBot},
    model::Recording,
    setup::{ClanRole, Event, MoveKind, Placement, PlacementKind},
    start::{Equipment, Id, Inventory, Nation, Slot, Zone},
};

pub(super) struct Embedded {
    server: Server,
    runtime: tokio::runtime::Runtime,
    _files: tempfile::TempDir,
    pub endpoint: Endpoint,
    pub account_name: String,
    pub character_name: String,
    pub notes: Vec<String>,
    world: u16,
    replay: Option<(cs_storage::CharId, u16)>,
    terrain: Option<cs_world::terrain::Terrain>,
    pub players: BTreeMap<String, PlayerBot>,
}

impl Embedded {
    pub fn start(recording: &Recording, source: &Content, release: &Path) -> Result<Self> {
        Self::open(Some(recording), source, release, &[])
    }

    pub fn start_smoke(source: &Content, release: &Path, accounts: &[String]) -> Result<Self> {
        Self::open(None, source, release, accounts)
    }

    pub fn content(&self) -> &ContentBundle {
        self.server.content()
    }

    pub fn subscribe_drop_outcomes(&self) -> Option<tokio::sync::broadcast::Receiver<DropOutcome>> {
        self.server.subscribe_drop_outcomes()
    }

    pub fn check_content(&self) -> Result<ContentCheckReport> {
        Ok(content::check_content(&self.server.config().content)?)
    }

    fn open(
        recording: Option<&Recording>,
        source: &Content,
        release: &Path,
        accounts: &[String],
    ) -> Result<Self> {
        let Content::Release { realm, .. } = source else {
            return Err(PrerequisiteMissing(
                "live reference replay needs a packaged --content release".into(),
            )
            .into());
        };
        let files = tempfile::tempdir()?;
        let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let digest = ring::digest::digest(
            &ring::digest::SHA256,
            &identity.signing_key.subject_public_key_info(),
        );
        let pin = digest.as_ref().try_into()?;
        let cert = files.path().join("capture.crt");
        let key = files.path().join("capture.key");
        fs::write(&cert, identity.cert.pem())?;
        fs::write(&key, identity.signing_key.serialize_pem())?;
        // Short alphanumeric credentials fit every release's front.login limits (a recorded release allows
        // 20-byte passwords), and the client drops a login whose fields exceed them.
        let secret = format!(
            "{:016x}",
            u64::from_ne_bytes(
                ring::rand::generate::<[u8; 8]>(&ring::rand::SystemRandom::new())
                    .map_err(|_| "cannot generate a session credential")?
                    .expose()
            )
        );
        let start = recording.map(|recording| &recording.manifest.session.start);
        if let Some(start) = start {
            if start.premium.is_some_and(|premium| premium != 0) {
                return Err(PrerequisiteMissing(
                    "premium has no public storage field for replay seeding".into(),
                )
                .into());
            }
            for placement in &start.placements {
                if let Some(kind) = placement.npc_type {
                    return Err(PrerequisiteMissing(format!(
                        "placement {:?}: NPC type {kind} needs a spawn override",
                        placement.id
                    ))
                    .into());
                }
                if placement.dead && placement.kind != PlacementKind::Player {
                    return Err(PrerequisiteMissing(format!(
                        "placement {:?}: the replay spawn hook cannot create an NPC corpse",
                        placement.id
                    ))
                    .into());
                }
            }
            for timed in &start.server_events {
                if let Some(reason) = timed.event.missing_feature() {
                    return Err(PrerequisiteMissing(reason).into());
                }
            }
        }
        let (account, _, world) = start.map_or((None, None, None), |start| start.login());
        let random = ring::rand::generate::<[u8; 8]>(&ring::rand::SystemRandom::new())
            .map_err(|_| "cannot generate a session identity")?
            .expose();
        let random = u64::from_ne_bytes(random);
        let account_name = account.map_or_else(|| format!("Run{:09x}", random >> 28), str::to_owned);
        let character_name = start
            .and_then(|start| start.character.name.clone())
            .unwrap_or_else(|| format!("R{:011x}", random & 0xfff_ffff_ffff));
        let world = world.unwrap_or(1);
        let world_setting = format!("world.id={world}");
        let mut config = ServerConfig::load_with_env(
            None,
            &BTreeMap::new(),
            &[
                OsStr::new("login.address=127.0.0.1"),
                OsStr::new("login.port=0"),
                OsStr::new("login.open_registration=false"),
                OsStr::new("world.address=127.0.0.1"),
                OsStr::new("world.port=0"),
                OsStr::new(&world_setting),
                OsStr::new("server.status_socket="),
                OsStr::new("server.shutdown_countdown=0s"),
            ],
        )?;
        if !accounts.is_empty() {
            // Each fresh race uses a login and a world connection on the same loopback address.
            let arrivals = u32::try_from(accounts.len())?.saturating_mul(2).saturating_add(2);
            config.limits.new_connections_per_ip_per_minute =
                config.limits.new_connections_per_ip_per_minute.max(arrivals);
        }
        config.content.realm = realm.parse()?;
        config.content.path = release.canonicalize()?;
        config.storage.path = files.path().join("capture.sqlite");
        config.storage.busy_timeout = Duration::from_secs(10);
        config.tls.cert_path = cert;
        config.tls.key_file = key;
        let mut runtime = tokio::runtime::Builder::new_multi_thread();
        runtime.worker_threads(2).enable_all();
        if recording.is_none() {
            // The scoped smoke subscriber must follow embedded server work onto Tokio's threads.
            thread_local! {
                static SMOKE_DISPATCH: RefCell<Option<DefaultGuard>> = const { RefCell::new(None) };
            }
            let dispatch = dispatcher::get_default(Clone::clone);
            runtime
                .thread_name("smoke-server")
                .on_thread_start(move || {
                    SMOKE_DISPATCH.with(|slot| *slot.borrow_mut() = Some(dispatcher::set_default(&dispatch)));
                })
                .on_thread_stop(|| SMOKE_DISPATCH.with(|slot| drop(slot.take())));
        }
        let runtime = runtime.build()?;
        let content = content::load_content(&config.content)?;
        let clock = Arc::new(SystemClock);
        let storage = SqliteStorage::open(
            &config.storage.path,
            config.storage_config(content.retention_config()),
            clock.clone(),
        )?;
        let hash = password::hash(&secret, &config.login.password_hash)?;
        let mut notes = Vec::new();
        for account in accounts {
            storage.create_account(account, &hash)?;
        }
        let (replay, terrain, seeded) = if let Some(recording) = recording {
            let start = &recording.manifest.session.start;
            let character = seed(
                &storage,
                &content,
                recording,
                source,
                (&account_name, &character_name),
                &hash,
                &mut notes,
            )?;
            let clan = seed_social(&storage, &content, recording, &character, clock.now_unix_secs())?;
            let zone = character.state.zone;
            let needs_terrain =
                !start.placements.is_empty() || start.party.as_ref().is_some_and(|party| party.size > 1);
            let terrain = needs_terrain
                .then(|| terrain(&content, source, zone))
                .transpose()?;
            if start.character.king == Some(true) || start.king == Some(true) {
                notes.push("character.king needs the ruler state from a later war wave".into());
            }
            let seeded = seed_players(
                &storage,
                &content,
                recording,
                source,
                &character,
                (&hash, terrain.as_ref()),
                &mut notes,
            )?;
            if let Some(mark) = start.character.rank_mark {
                super::rankings::seed(
                    &storage,
                    &content,
                    &character,
                    clan.as_ref(),
                    mark,
                    clock.now_unix_secs(),
                )?;
            }
            (Some((character.id, zone)), terrain, seeded)
        } else {
            (None, None, Vec::new())
        };
        drop(storage);
        drop(content);
        let server = runtime.block_on(Server::start(config))?;
        let addr = server
            .login_addr()
            .ok_or("embedded server has no login listener")?;
        let players = if seeded.is_empty() {
            BTreeMap::new()
        } else {
            let pin_base64 = STANDARD.encode(pin);
            let login = Login {
                addr,
                world_addr: server
                    .world_addr(world)
                    .ok_or("embedded server has no world listener")?,
                world,
                realm,
                tls: cs_bot::BotTls::pinned(&[&pin_base64])?,
                secret: &secret,
                inviter: replay.ok_or("missing replay character")?.0,
            };
            let logged_in: Result<_> = runtime.block_on(async {
                let mut players = BTreeMap::new();
                for seed in seeded {
                    let id = seed.placement.clone();
                    let bot = login
                        .enter(seed)
                        .await
                        .map_err(|error| format!("bot {id:?}: {error}"))?;
                    players.insert(id, bot);
                }
                Ok(players)
            });
            match logged_in {
                Ok(players) => players,
                Err(error) => {
                    let _ = runtime.block_on(server.shutdown());
                    return Err(error);
                }
            }
        };
        Ok(Self {
            server,
            runtime,
            _files: files,
            world,
            replay,
            terrain,
            players,
            account_name,
            character_name,
            notes,
            endpoint: Endpoint {
                host: addr.ip().to_string(),
                port: addr.port(),
                realm: Some(realm.clone()),
                password: Some(secret),
                pin: Some(pin),
            },
        })
    }

    pub fn gm_level(&self, zone: u16, enabled: bool) -> Result<()> {
        let level = if enabled {
            GmLevel::GameMaster
        } else {
            GmLevel::Player
        };
        if self.set_character_gm_level(zone, self.replay.ok_or("missing replay character")?.0, level) {
            Ok(())
        } else {
            Err("could not set the replay character's environment command privileges".into())
        }
    }

    pub fn set_character_gm_level(&self, zone: u16, character: CharId, level: GmLevel) -> bool {
        self.runtime.block_on(
            self.server
                .set_character_gm_level_for_test(self.world, zone, character, level),
        )
    }

    pub fn spawn(&self, placement: &Placement, origin: [f32; 3], heading: f32) -> Result<Placed> {
        let position = self
            .terrain
            .as_ref()
            .and_then(|terrain| placement.position(terrain, origin, heading))
            .ok_or("placement is outside the replay zone terrain")?;
        let heading = placement.heading.map_or(heading, radians);
        let template = placement.template.ok_or("NPC placement needs template")?;
        let id = self.runtime.block_on(self.server.spawn_npc_for_test(
            self.world,
            self.replay.ok_or("missing replay zone")?.1,
            template,
            position,
            heading,
            placement.hold,
        ))?;
        Ok(Placed {
            id,
            position,
            heading,
            seq: 0,
        })
    }

    fn ground(&self, x: f32, z: f32) -> Result<[f32; 3]> {
        let height = self
            .terrain
            .as_ref()
            .and_then(|terrain| terrain.height_at([x, z].into()))
            .ok_or_else(|| format!("placement [{x}, {z}] is outside the replay zone terrain"))?;
        Ok([x, height, z])
    }

    pub fn destination(&self, zone: &Zone) -> Result<u16> {
        zone_id(self.server.content(), zone)
    }

    pub fn verify_durability(
        &self,
        equipment: &[crate::front::messages::EquippedItem],
        slot: &Slot,
        max: u32,
    ) -> Result<()> {
        let content = self.server.content();
        let profile = release_items(content)?;
        let catalog = ItemCatalog::open(profile, &ReleaseProfile(&content.resolver), ItemAudience::Server)?;
        let places = catalog.slots();
        let slot = match slot {
            Slot::Index(index) => places.get(*index),
            Slot::Name(name) => places.by_key(name).or_else(|| places.get(name.parse().ok()?)),
        }
        .ok_or("durability names a slot absent from the release")?;
        let item = equipment
            .iter()
            .find(|entry| entry.slot == slot.id)
            .ok_or_else(|| format!("durability requires an equipped item in slot {}", slot.id))?;
        let found = catalog
            .resolve(item.item)
            .and_then(|row| row.get("durability_max"))
            .and_then(|value| value.as_u32());
        if found != Some(max) {
            return Err(format!(
                "durability.max {max} differs from the release maximum {found:?} for item {}",
                item.item
            )
            .into());
        }
        Ok(())
    }

    pub fn fire(&self, event: &Event, context: EventContext<'_>) -> Result<()> {
        self.runtime.block_on(self.apply_event(event, context))
    }

    pub fn send_entry_notices(&self, lines: &[String]) -> Result<()> {
        let message = ServerMessage::NoticeLines(cs_proto::NoticeLines {
            lines: lines.to_vec(),
        });
        if !self.runtime.block_on(
            self.server
                .send_to_character_for_test(self.replay.ok_or("missing replay character")?.0, message),
        ) {
            return Err("the embedded server refused session.start.notices".into());
        }
        Ok(())
    }

    async fn apply_event(&self, event: &Event, context: EventContext<'_>) -> Result<()> {
        let server = &self.server;
        let world = self.world;
        let (player, zone) = self.replay.ok_or("missing replay character")?;
        let EventContext {
            zone: player_zone,
            heading,
            own,
            placed,
            tick,
        } = context;
        let lookup = |name: &str| -> Result<EntityId> {
            if name == "self" {
                return Ok(own);
            }
            placed
                .get(name)
                .map(|entity| entity.id)
                .ok_or_else(|| format!("placement {name:?} has not entered the world").into())
        };
        match event {
            Event::Die { killer, entity } => {
                let victim = match entity.as_deref() {
                    None | Some("self") => player,
                    Some(id) => self.players.get(id).map(|bot| bot.character).ok_or_else(|| {
                        PrerequisiteMissing(format!("die on NPC {id:?} needs an NPC death hook"))
                    })?,
                };
                server
                    .kill_character_for_test(victim, killer.as_deref().map(lookup).transpose()?)
                    .await?;
            }
            Event::Experience { amount } => server.add_experience_for_test(player, *amount).await?,
            Event::ZoneChange {
                zone,
                position,
                heading: facing,
            } => {
                let zone = zone_id(server.content(), zone)?;
                let start = &server
                    .content()
                    .hosted_zones
                    .get(&zone)
                    .ok_or("missing replay destination zone")?
                    .data
                    .start;
                let angle = facing.map_or_else(
                    || {
                        if position.is_some() {
                            heading
                        } else {
                            start.heading
                        }
                    },
                    radians,
                );
                server
                    .place_character_for_test(player, zone, position.unwrap_or(start.position), angle)
                    .await?;
            }
            Event::ReleaseNpc { entity } => server.release_npc_for_test(world, zone, lookup(entity)?).await?,
            Event::RemoteEmote { entity, emote } => {
                if let Some(bot) = self.players.get(entity) {
                    bot.send(cs_proto::ClientMessage::Emote(cs_proto::Emote { action: *emote }))?;
                } else {
                    server
                        .npc_action_for_test(world, zone, lookup(entity)?, *emote)
                        .await?;
                }
            }
            Event::RemoteAttack { entity, target } => {
                let target = lookup(target)?;
                if let Some(bot) = self.players.get(entity) {
                    bot.send(cs_proto::ClientMessage::AttackStart(cs_proto::AttackStart {
                        target,
                    }))?;
                } else {
                    server
                        .npc_attack_for_test(world, zone, lookup(entity)?, target)
                        .await?;
                }
            }
            Event::RemoteTurn { entity, heading } => {
                let placed = placed.get_mut(entity).ok_or("remote_turn placement is missing")?;
                placed.heading = radians(*heading);
                if let Some(bot) = self.players.get(entity) {
                    placed.move_bot(bot, tick, cs_proto::MoveMode::Stop, None)?;
                } else {
                    server
                        .npc_turn_for_test(world, zone, placed.id, placed.heading)
                        .await?;
                }
            }
            Event::RemoteMove {
                entity,
                x,
                z,
                speed,
                kind,
            } => {
                let placed = placed.get_mut(entity).ok_or("remote_move placement is missing")?;
                let to = self.ground(*x, *z)?;
                let [from_x, _, from_z] = placed.position;
                let moved = (*x, *z) != (from_x, from_z);
                if moved {
                    placed.heading = (*x - from_x).atan2(*z - from_z);
                    placed.position = to;
                }
                let stop = *kind == Some(MoveKind::Stop);
                if let Some(bot) = self.players.get(entity) {
                    let mode = if stop {
                        cs_proto::MoveMode::Stop
                    } else {
                        cs_proto::MoveMode::Run
                    };
                    placed.move_bot(bot, tick, mode, *speed)?;
                } else {
                    if moved {
                        server
                            .npc_move_for_test(world, zone, placed.id, to, *speed)
                            .await?;
                    }
                    if stop {
                        server
                            .npc_turn_for_test(world, zone, placed.id, placed.heading)
                            .await?;
                    }
                }
            }
            event => {
                let message = presentation(event, &server.content().profile, player_zone)?;
                if !server.send_to_character_for_test(player, message).await {
                    return Err("the server refused the timed replay message".into());
                }
            }
        }
        Ok(())
    }

    pub fn shutdown(self) -> Result<()> {
        self.runtime.block_on(self.server.shutdown())?;
        Ok(())
    }
}

pub(super) struct Placed {
    pub id: EntityId,
    position: [f32; 3],
    heading: f32,
    seq: u16,
}

impl Placed {
    pub fn player(bot: &PlayerBot) -> Self {
        Self {
            id: bot.enter.entity,
            position: bot.enter.position,
            heading: bot.enter.heading,
            seq: 0,
        }
    }

    fn move_bot(
        &mut self,
        bot: &PlayerBot,
        tick: u32,
        mode: cs_proto::MoveMode,
        speed: Option<f32>,
    ) -> Result<()> {
        self.seq = self.seq.wrapping_add(1);
        bot.send(cs_proto::ClientMessage::MoveInput(cs_proto::MoveInput {
            seq: self.seq,
            tick,
            position: self.position,
            heading: self.heading,
            mode,
            speed,
        }))
    }
}

pub(super) struct EventContext<'a> {
    pub zone: u16,
    pub heading: f32,
    pub own: EntityId,
    pub tick: u32,
    pub placed: &'a mut BTreeMap<String, Placed>,
}

fn radians(degrees: f32) -> f32 {
    degrees.rem_euclid(360.0).to_radians()
}

fn presentation(event: &Event, profile: &cs_profile::Profile, zone: u16) -> Result<ServerMessage> {
    use cs_profile::engine::hud::{self, NoticeShow};
    use cs_proto::*;
    let war_for_zone = || crate::m12::war_status::Status::default().war_for_zone(profile, zone);
    let war_id = |id: Option<u16>| -> Result<u16> {
        id.or_else(war_for_zone)
            .ok_or_else(|| format!("no profile war for replay zone {zone}").into())
    };
    let notice = |kind, text: &String, from| {
        ServerMessage::Notice(Notice {
            kind,
            text: None,
            args: vec![],
            literal: Some(text.clone()),
            from,
        })
    };
    let message = match event {
        Event::NoticeTop { text } => {
            let kind = hud::notices(profile)
                .into_iter()
                .find(|(_, definition)| definition.show == NoticeShow::Top && !definition.named)
                .map_or_else(|| "top".into(), |(kind, _)| kind);
            notice(kind, text, None)
        }
        Event::LogosShout { from, text } => notice("logos_shout".into(), text, from.clone()),
        Event::Whisper { from, text } => ServerMessage::ChatReceive(ChatReceive {
            channel: ChatChannel::Whisper,
            from: from.clone(),
            text: text.clone(),
            from_id: None,
            sender: None,
            to: None,
        }),
        Event::WarOpen { war, zones, seconds } => ServerMessage::WarState(WarState {
            war: war_id(*war)?,
            zones: zones.clone().unwrap_or_else(|| vec![zone]),
            state: WarPhase::Open,
            seconds: *seconds,
            winner: None,
            last_winner: None,
        }),
        Event::WarmapFlags { war, owners } => ServerMessage::WarObjectives(WarObjectives {
            war: war_id(*war)?,
            owners: (0..=u8::MAX)
                .zip(owners)
                .map(|(index, &owner)| ObjectiveOwner { index, owner })
                .collect(),
        }),
        Event::WarmapScore {
            war,
            nation1,
            nation2,
        } => ServerMessage::WarScore(WarScore {
            war: war_id(*war)?,
            scores: vec![
                NationScore {
                    nation: 1,
                    score: *nation1,
                },
                NationScore {
                    nation: 2,
                    score: *nation2,
                },
            ],
        }),
        Event::WarmapFlagChange { war, flag, owner } => {
            ServerMessage::WarObjectiveChange(WarObjectiveChange {
                war: war_id(*war)?,
                index: *flag,
                owner: *owner,
            })
        }
        _ => return Err("unexpected presentation event".into()),
    };
    Ok(message)
}

fn seed(
    storage: &SqliteStorage,
    content: &ContentBundle,
    recording: &Recording,
    source: &Content,
    (account_name, character_name): (&str, &str),
    hash: &cs_storage::EncodedPasswordHash,
    notes: &mut Vec<String>,
) -> Result<cs_storage::Character> {
    let start = &recording.manifest.session.start;
    let c = &start.character;
    let zone = zone_id(content, &c.zone)?;
    let (_, _, world) = start.login();
    let account = storage.create_account(account_name, hash)?;
    let nation = match &c.nation {
        None => 1,
        Some(Nation::Number(id)) => *id,
        Some(Nation::Name(name)) => nation_id(content, source, name)
            .ok_or_else(|| PrerequisiteMissing(format!("profile nation {name:?}")))?,
    };
    // Items go in with the character: `save_character_state` does not write them (CHA-005), so seeding them
    // afterwards would drop them.
    let world = world.unwrap_or(1);
    let inventory = seed_items(
        storage,
        content,
        world,
        start.equipment.iter().chain(&c.equipment),
        start.inventory.iter().chain(&c.inventory),
    )?;
    let created = storage.create_character(&NewCharacter {
        account_id: account.id,
        world,
        slot: 0,
        name: character_name.into(),
        nation,
        race: c.race,
        class: c.class,
        appearance: c
            .appearance
            .clone()
            .unwrap_or_else(|| vec![c.face.unwrap_or(0), c.hair.unwrap_or(0)]),
        state: CharacterState {
            zone,
            inventory: inventory.into(),
            ..Default::default()
        },
    })?;
    let mut state = created.state.clone();
    state.zone = zone;
    state.position = c.position;
    state.heading = super::start::clockwise_radians(c.heading);
    state.level = c.level;
    state.hp = c.hp.unwrap_or(u32::MAX);
    state.mp = c.mp.unwrap_or(u32::MAX);
    state.money = c.money.or(start.money).unwrap_or_default();
    seed_stats(content, c, &mut state)?;
    for quest in &c.quests {
        let status = cs_storage::QuestStatus::parse(&quest.state).ok_or("unknown quest state")?;
        state.events.quests.insert(
            quest.id,
            cs_storage::QuestRecord {
                status,
                step: 0,
                variant: 0,
                counters: [quest.count.unwrap_or(0), 0, 0, 0],
                completions: u32::from(status == cs_storage::QuestStatus::Done),
                started_at: None,
                completed_at: None,
            },
        );
    }

    let language = fonts::default_language(&content.profile);
    let skills = &content.server_data.skills;
    for (tree, &points) in &c.skill_points {
        let Some(page) = skill_page(skills, source, language, c.class, tree) else {
            notes.push(format!(
                "profile has no skill page for skill_points tree {tree:?}"
            ));
            continue;
        };
        if state.skill_points.insert(page, points).is_some() {
            return Err(format!("two skill_points keys target page {page}").into());
        }
    }

    storage.save_character_state(created.id, &state)?;
    Ok(cs_storage::Character { state, ..created })
}

/// Q-1002: seeds the recorded stat values and free points over the created character's, before entry.
fn seed_stats(
    content: &cs_server::content::ContentBundle,
    c: &super::start::Character,
    state: &mut CharacterState,
) -> Result<()> {
    if c.stats.is_empty() && c.free_stat_points.is_none() && c.free_skill_points.is_none() {
        return Ok(());
    }
    // The server names a stat by its `stats` row key, or by its creation `ui_key` when no row names it.
    let mut ids = BTreeMap::new();
    for (name, column) in [
        ("creation_stats", "ui_key"),
        (cs_profile::engine::server::STATS, "key"),
    ] {
        for row in content
            .tables
            .get(name)
            .into_iter()
            .flat_map(|table| table.rows())
        {
            if let (KeyRef::U32(id), Some(Value::Str(key) | Value::Text(key))) = (row.key(), row.get(column))
                && let Ok(id) = u16::try_from(id)
            {
                ids.insert(key.to_owned(), id);
            }
        }
    }
    let mut set = |key: &str, value: i32| -> Result<()> {
        let id = *ids
            .get(key)
            .ok_or_else(|| PrerequisiteMissing(format!("profile stat {key:?}")))?;
        match state.stats.iter_mut().find(|stat| stat.id == id) {
            Some(stat) => stat.value = value,
            None => state.stats.push(cs_storage::StatValue { id, value }),
        }
        Ok(())
    };
    for (key, &value) in &c.stats {
        set(key, value)?;
    }
    if let Some(free) = c.free_stat_points {
        set(
            "free_stat_points",
            i32::try_from(free).map_err(|_| "free_stat_points is too large")?,
        )?;
    }
    if let Some(free) = c.free_skill_points {
        set(
            "free_skill_points",
            i32::try_from(free).map_err(|_| "free_skill_points is too large")?,
        )?;
    }
    Ok(())
}

fn seed_items<'a>(
    storage: &SqliteStorage,
    content: &ContentBundle,
    world: u16,
    equipment: impl Iterator<Item = &'a Equipment>,
    inventory: impl Iterator<Item = &'a Inventory>,
) -> Result<Vec<InventorySlot>> {
    let mut equipment = equipment.peekable();
    let mut inventory = inventory.peekable();
    if equipment.peek().is_none() && inventory.peek().is_none() {
        return Ok(Vec::new());
    }
    let table = |name| content.tables.get(name).map(AsRef::as_ref);
    let areas = table(INVENTORY_AREAS);
    let (bag, bag_size) = area(areas, "bag", (1, 32)).ok_or("release has no bag inventory area")?;
    let (worn, _) = area(areas, "worn", (0, 1)).ok_or("release has no worn inventory area")?;
    let profile = release_items(content)?;
    let catalog = ItemCatalog::open(profile, &ReleaseProfile(&content.resolver), ItemAudience::Server)?;
    let slots = catalog.slots();
    let mut places = BTreeMap::new();
    for entry in equipment {
        let (slot, item) = match entry {
            Equipment::Item(item) => (None, item),
            Equipment::Slotted(slot, item) => (Some(slot), item),
        };
        let id = item_number(item)?;
        if id == 0 && slot.is_none() {
            continue;
        }
        let row = catalog.resolve(id);
        let slot = match slot {
            Some(Slot::Index(slot)) => slots.get(*slot),
            Some(Slot::Name(key)) => slots.by_key(key).or_else(|| slots.get(key.parse().ok()?)),
            None => row
                .and_then(|row| row.get("slots"))
                .and_then(|values| match values {
                    cs_world::items::ItemValue::List(values) => values
                        .into_iter()
                        .filter_map(|value| match value {
                            Value::UInt(id) => u8::try_from(id).ok(),
                            _ => None,
                        })
                        .filter_map(|slot| slots.get(slot))
                        .find(|slot| {
                            !places.contains_key(&ItemPlace {
                                area: worn,
                                index: slot.id.into(),
                            })
                        }),
                    _ => None,
                }),
        }
        .ok_or_else(|| format!("no equipment slot for item {id}"))?;
        let place = ItemPlace {
            area: worn,
            index: slot.id.into(),
        };
        let instance = if id == 0 {
            None
        } else {
            Some(item_instance(id, 1, None, row)?)
        };
        if places.insert(place, instance).is_some() {
            return Err(format!("two start items target equipment slot {}", slot.id).into());
        }
    }
    for entry in inventory {
        if entry.slot >= bag_size {
            return Err(format!(
                "inventory slot {} is outside the bag (size {bag_size})",
                entry.slot
            )
            .into());
        }
        let item = item_number(&entry.item)?;
        let instance = item_instance(item, entry.count, entry.durability, catalog.resolve(item))?;
        places.insert(
            ItemPlace {
                area: bag,
                index: entry.slot,
            },
            Some(instance),
        );
    }
    if !places.values().any(Option::is_some) {
        return Ok(Vec::new());
    }
    let mut serials = storage.reserve_item_serials(world)?;
    places
        .into_iter()
        .filter_map(|(place, item)| Some((place, item?)))
        .map(|(place, mut item)| {
            let sequence = serials.next().ok_or("too many items to seed")?;
            item.serial = (u64::from(world) << 48) | sequence;
            Ok(InventorySlot { place, item })
        })
        .collect()
}

fn seed_players(
    storage: &SqliteStorage,
    content: &ContentBundle,
    recording: &Recording,
    source: &Content,
    player: &cs_storage::Character,
    (hash, terrain): (
        &cs_storage::EncodedPasswordHash,
        Option<&cs_world::terrain::Terrain>,
    ),
    notes: &mut Vec<String>,
) -> Result<Vec<SeededBot>> {
    let start = &recording.manifest.session.start;
    let placements = start
        .placements
        .iter()
        .filter(|placement| placement.kind == PlacementKind::Player);
    let explicit_party = placements.clone().filter(|placement| placement.party).count();
    let required = start
        .party
        .as_ref()
        .map_or(explicit_party, |party| usize::from(party.size - 1));
    if explicit_party > required {
        return Err("party.size is smaller than the player and placements with party = true".into());
    }
    let available = if explicit_party == 0 {
        placements.clone().count()
    } else {
        explicit_party
    };
    let generated: Vec<_> = (0..required.saturating_sub(available))
        .map(|index| Placement {
            // Reserved for generated members, outside the script's placement identifier syntax.
            id: format!("@party-{index}"),
            within: Some(2.0),
            party: true,
            ..Default::default()
        })
        .collect();
    let mut seeded = Vec::new();
    for (index, placement) in placements.chain(&generated).enumerate() {
        let name = placement
            .name
            .clone()
            .unwrap_or_else(|| format!("Replay Player {}", index + 1));
        let account = format!("ReplayBot{index}");
        let created = storage.create_account(&account, hash)?;
        let nation = match &placement.nation {
            None => player.nation,
            Some(Nation::Number(nation)) => *nation,
            Some(Nation::Name(name)) => nation_id(content, source, name)
                .ok_or_else(|| format!("player {:?} has unknown nation {name:?}", placement.id))?,
        };
        if let Some(gm) = &placement.gm {
            storage.set_gm_level(created.id, gm.level()?)?;
        }
        let inventory = seed_items(
            storage,
            content,
            player.world,
            placement.equipment.iter(),
            std::iter::empty(),
        )?;
        let character = storage.create_character(&NewCharacter {
            account_id: created.id,
            world: player.world,
            slot: 0,
            name: name.clone(),
            nation,
            race: placement.race.unwrap_or(player.race),
            class: placement.class.unwrap_or(player.class),
            appearance: vec![0, 0],
            state: CharacterState {
                zone: player.state.zone,
                inventory: inventory.into(),
                ..Default::default()
            },
        })?;
        let mut state = character.state;
        state.position = terrain
            .and_then(|terrain| placement.position(terrain, player.state.position, player.state.heading))
            .ok_or_else(|| format!("player {:?} starts outside the terrain", placement.id))?;
        state.heading = placement.heading.map_or(player.state.heading, radians);
        state.level = placement.level.unwrap_or(1);
        state.hp = if placement.dead { 0 } else { u32::MAX };
        state.mp = u32::MAX;
        storage.save_character_state(character.id, &state)?;
        if placement.friend {
            seed_friend(storage, player, &name)?;
        }
        if placement.king {
            notes.push(format!(
                "placement {:?}.king needs the ruler state from a later war wave",
                placement.id
            ));
        }
        if placement.command_rank.is_some() {
            notes.push(format!(
                "placement {:?}.command_rank needs the commander state from a later war wave",
                placement.id
            ));
        }
        seeded.push(SeededBot {
            placement: placement.id.clone(),
            account,
            character: character.id,
            name,
            party: placement.party || (explicit_party == 0 && index < required),
        });
    }
    Ok(seeded)
}

fn seed_friend(storage: &SqliteStorage, player: &cs_storage::Character, name: &str) -> Result<()> {
    use cs_storage::{
        social,
        world::{WorldRequest, WorldResponse},
    };
    let reply = storage.world_request(&WorldRequest::Social(Box::new(social::Request::ContactChange(
        social::ContactChange {
            owner: player.id,
            world: player.world,
            list: social::ContactList::Friends,
            name: name.into(),
            add: true,
            max: u16::MAX,
            cross_nation: true,
            now: SystemClock.now_unix_secs(),
        },
    ))))?;
    if !matches!(reply, WorldResponse::Social(social::Response::ContactChanged(..))) {
        return Err(format!("friend setup for {name:?} refused: {reply:?}").into());
    }
    Ok(())
}

fn seed_social(
    storage: &SqliteStorage,
    content: &ContentBundle,
    recording: &Recording,
    player: &cs_storage::Character,
    now: i64,
) -> Result<Option<cs_storage::clans::Clan>> {
    use cs_storage::{
        clans, social,
        world::{WorldRequest, WorldResponse},
    };

    let start = &recording.manifest.session.start;
    let clan = if let Some(clan) = &start.clan {
        let profile = &content.profile;
        let chief_duty = profile.int("clans.chief_duty").unwrap_or(1) as u8;
        let member_duty = profile.int("clans.join_duty").unwrap_or(2) as u8;
        let member = |character: &cs_storage::Character, clan, duty| clans::Member {
            character: character.id,
            clan,
            name: character.name.clone(),
            level: character.state.level,
            class: character.class,
            duty,
            joined: now,
            donated: 0,
            last_online: now,
        };
        let chief = if clan.role == ClanRole::Chief {
            player.clone()
        } else {
            storage.create_character(&NewCharacter {
                account_id: player.account_id.ok_or("replay character has no account")?,
                world: player.world,
                slot: 1,
                name: "Replay Chief".into(),
                nation: player.nation,
                race: player.race,
                class: player.class,
                state: CharacterState {
                    zone: player.state.zone,
                    level: player.state.level,
                    ..Default::default()
                },
                appearance: player.appearance.clone(),
            })?
        };
        let mut record = clans::Clan::new(
            player.nation,
            "Replay Clan".into(),
            chief.id,
            profile.int("clans.create_tier").unwrap_or(1) as u8,
            clan.grade,
            now,
        );
        let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Create {
            world: player.world,
            clan: record.clone(),
            chief: member(&chief, 0, chief_duty),
            payment: None,
        })))?;
        let WorldResponse::Clan(clans::Response::Created(id)) = reply else {
            return Err(format!("clan setup refused: {reply:?}").into());
        };
        record.id = id;
        if player.id != chief.id {
            let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Change {
                actor: None,
                change: clans::Change {
                    clan: record.clone(),
                    upsert: vec![member(player, id, member_duty)],
                    remove: Vec::new(),
                    pending: Vec::new(),
                    disband: None,
                    conflict_end: None,
                    alliances: Vec::new(),
                },
            })))?;
            if !matches!(reply, WorldResponse::Clan(clans::Response::Changed(_))) {
                return Err(format!("clan member setup refused: {reply:?}").into());
            }
        }
        Some(record)
    } else {
        None
    };
    for (index, entry) in start.letters.iter().enumerate() {
        let letter = social::Letter {
            id: 0,
            receiver: player.id,
            sender: None,
            sender_name: entry.from.clone(),
            kind: social::LetterKind::Player,
            subject: entry.title.clone(),
            text: entry.text.clone(),
            money: if entry.coins_taken { 0 } else { entry.coins },
            item: None,
            sent: now - index as i64,
            read: entry.read,
            expires: now + cs_storage::SECS_PER_DAY,
        };
        let reply = storage.world_request(&WorldRequest::Social(Box::new(social::Request::Send(
            social::MailSend {
                letter,
                world: player.world,
                capacity: u16::MAX,
                system_over_capacity: false,
                blocks_max: 0,
                daily_max: 0,
                payment: None,
            },
        ))))?;
        if !matches!(reply, WorldResponse::Social(social::Response::Sent(_, true, _))) {
            return Err(format!("letter {} setup refused: {reply:?}", index + 1).into());
        }
    }
    Ok(clan)
}

fn zone_id(content: &ContentBundle, zone: &Zone) -> Result<u16> {
    match zone {
        Zone::Row(id) => Some(*id),
        Zone::Asset(asset) => content.tables.get("zones").and_then(|zones| {
            zones.rows().find_map(|row| {
                let KeyRef::U32(id) = row.key() else { return None };
                matches!(row.get("zone"), Some(Value::Asset(found)) if found == asset.as_str())
                    .then(|| u16::try_from(id).ok())
                    .flatten()
            })
        }),
    }
    .filter(|zone| content.hosted_zones.contains_key(zone))
    .ok_or_else(|| PrerequisiteMissing(format!("hosted replay zone {zone:?}")).into())
}

fn terrain(content: &ContentBundle, source: &Content, id: u16) -> Result<cs_world::terrain::Terrain> {
    let zones = content.tables.get("zones").ok_or("release has no zones table")?;
    let row = zones.get(u32::from(id)).ok_or("missing replay zone row")?;
    let Some(Value::Asset(zone)) = row.get("zone") else {
        return Err("replay zone has no world asset".into());
    };
    let zone = cs_formats::zone::Zone::from_slice(&source.read(zone, cs_profile::MAX_FILE_BYTES)?)?;
    let asset = cs_formats::terrain::read(&source.read(&zone.header.terrain, cs_profile::MAX_FILE_BYTES)?)?;
    Ok(cs_world::terrain::Terrain::new(
        asset,
        cs_profile::engine::terrain::TerrainSettings::from_profile(&content.profile),
    )?)
}

fn nation_id(content: &cs_server::content::ContentBundle, source: &Content, name: &str) -> Option<u8> {
    let nations = content
        .profile
        .front_data()
        .creation
        .table("nations")
        .or_else(|| content.tables.get("nations").map(AsRef::as_ref))?;
    let language = fonts::default_language(&content.profile);
    nations.rows().find_map(|row| {
        let (KeyRef::U32(id), Some(Value::Text(key) | Value::Str(key))) = (row.key(), row.get("name")) else {
            return None;
        };
        text_matches(source, language, key, name)
            .then(|| u8::try_from(id).ok())
            .flatten()
    })
}

fn skill_page(skills: &SkillTables, source: &Content, language: &str, class: u16, name: &str) -> Option<u8> {
    if let Ok(page) = name.parse::<u8>() {
        return skills.page(page).map(|_| page);
    }
    let tree_page = skills
        .trees
        .as_ref()
        .into_iter()
        .flat_map(|trees| trees.iter())
        .find(|tree| {
            (tree.classes.is_empty() || tree.classes.iter().any(|id| id == class))
                && skills.page(tree.page).is_some()
                && text_matches(source, language, tree.label, name)
        });
    tree_page.map(|tree| tree.page).or_else(|| {
        let row = skills.pages.as_ref()?.iter().find(|row| row.key == name)?;
        u8::try_from(row.id).ok()
    })
}

fn text_matches(source: &Content, language: &str, key: &str, name: &str) -> bool {
    let translated = || {
        let (namespace, _) = key.split_once('.')?;
        let path = strings::asset_path(language, namespace).ok()?;
        let bytes = source.read(&path, strings::MAX_FILE_BYTES).ok()?;
        let text = strings::read(bytes, &path).ok()?;
        text.get(key).map(|text| text.eq_ignore_ascii_case(name))
    };
    key.eq_ignore_ascii_case(name) || translated() == Some(true)
}

fn area(table: Option<&cs_formats::table::Table>, kind: &str, default: (u8, u16)) -> Option<(u8, u16)> {
    table.map_or(Some(default), |areas| {
        areas.rows().find_map(|row| {
            let (KeyRef::U32(id), Some(Value::Enum { name, .. }), Some(Value::UInt(size))) =
                (row.key(), row.get("kind"), row.get("size"))
            else {
                return None;
            };
            if name != kind {
                return None;
            }
            Some((u8::try_from(id).ok()?, u16::try_from(size).ok()?))
        })
    })
}

fn item_number(item: &Id) -> Result<u32> {
    item.number()
        .ok_or_else(|| format!("unmapped item id {item:?}").into())
}

fn item_instance(
    item: u32,
    count: u32,
    durability: Option<u32>,
    row: Option<ItemView<'_>>,
) -> Result<ItemInstance> {
    let row = row.ok_or_else(|| format!("unmapped item id {item}"))?;
    let limit = |column| {
        row.get(column)
            .and_then(|value| value.as_u32())
            .unwrap_or_default()
    };
    let max_count = limit("stack_max").max(1);
    if count > max_count {
        return Err(format!("item {item} count {count} exceeds stack maximum {max_count}").into());
    }
    let durability = durability.unwrap_or_else(|| limit("durability_max"));
    if durability > limit("durability_max") {
        return Err(format!("item {item} exceeds its maximum durability").into());
    }
    Ok(ItemInstance {
        serial: 0,
        item,
        count,
        durability,
        state: 0,
        expires: None,
        props: Vec::new(),
    })
}

/// The release's item profile with its structured options (`combine`, `requirements`), as the server loads it.
/// `ItemProfile::from_profile` would drop them and refuse any release whose items share variant columns.
/// Rule assets are checked in the client's sandbox, as the client loads the same release.
fn release_items(content: &ContentBundle) -> Result<ItemProfile> {
    let (items, _) = cs_engine::assets::load_item_profile(
        &ReleaseProfile(&content.resolver),
        &profile_schema()?,
        &engine_tables()?,
    )?;
    Ok(items)
}

#[cfg(test)]
#[path = "server/rank_mark_tests.rs"]
mod rank_mark_tests;
