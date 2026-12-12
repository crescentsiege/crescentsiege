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
    config::{LimitsConfig, ServerConfig},
    content::{self, ContentBundle, ContentCheckReport},
    data::skills::SkillTables,
    server::{CombatTestCommand, CombatTestReply, DropOutcome, ReplayHookError, ReplayHookErrorKind, Server},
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
    bots::{Goods, Login, PlayerBot, SeededBot},
    model::Recording,
    setup::{self, ClanRole, Cloak, Event, MoveKind, Placement, PlacementKind, TimedEvent},
    start::{Equipment, Id, Inventory, Nation, Slot, Start, UNSPENT, Zone},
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
    /// The replay character's own GM level (Q-1726 `gm`), restored after each scoped GM command.
    gm: GmLevel,
    terrain: Option<cs_world::terrain::Terrain>,
    pub players: BTreeMap<String, PlayerBot>,
    /// Q-1731: the war each `war_open` without `war` opens, by its `server_events` index.
    war_opens: BTreeMap<usize, u16>,
    /// Q-1733: the start's `war`, open before the character entered.
    war: Option<u16>,
    /// REF-020A: the npc and monster placements that are alive, by ID and template, in the setup's order: the NPCs a
    /// `quest_menu` opens at.
    npcs: Vec<(String, u32)>,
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
            for timed in &start.server_events {
                if let Some(reason) = timed.event.missing_feature() {
                    return Err(PrerequisiteMissing(reason).into());
                }
                // REF-020A (Q-1749): `die` credits a character killer only; a setup naming an NPC killer is refused.
                if let Event::Die {
                    entity: Some(victim),
                    killer: Some(killer),
                } = &timed.event
                    && [victim, killer]
                        .into_iter()
                        .all(|id| npc_placement(&start.placements, id).is_some())
                {
                    return Err(PrerequisiteMissing(format!(
                        "die of {victim:?} by {killer:?} needs an NPC killer hook: the NPC death hook credits a \
                         character killer only (Q-1749)"
                    ))
                    .into());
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
        let war_opens = start
            .map(|start| war_opens(&content, &start.server_events))
            .transpose()?
            .unwrap_or_default();
        let war = start
            .map(|start| start_war(&content, start))
            .transpose()?
            .flatten();
        let clock = Arc::new(SystemClock);
        let storage = SqliteStorage::open(
            &config.storage.path,
            config.storage_config(content.retention_config()),
            clock.clone(),
        )?;
        let hash = password::hash(&secret, &config.login.password_hash)?;
        let mut notes: Vec<String> = start.and_then(premium_note).into_iter().collect();
        for account in accounts {
            storage.create_account(account, &hash)?;
        }
        let (replay, terrain, seeded, gm) = if let Some(recording) = recording {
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
            let gm = if start.character.gm == Some(true) {
                profile_gm_level(&content)?
            } else {
                GmLevel::Player
            };
            if gm != GmLevel::Player {
                storage.set_gm_level(character.account_id.ok_or("replay character has no account")?, gm)?;
            }
            seed_storage(&storage, &content, start, &character)?;
            seed_familiar(&storage, &content, start, &character)?;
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
                (&hash, terrain.as_ref(), clan.as_ref()),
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
            (Some((character.id, zone)), terrain, seeded, gm)
        } else {
            (None, None, Vec::new(), GmLevel::Player)
        };
        drop(storage);
        drop(content);
        replay_limits(&mut config.limits, accounts.len().saturating_add(seeded.len()));
        let server = runtime.block_on(Server::start(config))?;
        // Q-1733: the start's war opens before anyone enters, so the server sends its state on entry and admits the
        // character to the zones it holds.
        if let Some(war) = war
            && let Err(error) = runtime.block_on(open_war(&server, world, war))
        {
            let _ = runtime.block_on(server.shutdown());
            return Err(error);
        }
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
        if let (Some(start), Some((_, zone))) = (start, replay)
            && let Err(error) = runtime.block_on(check_zone_spawns(&server, world, zone, &start.placements))
        {
            let _ = runtime.block_on(server.shutdown());
            return Err(error);
        }
        Ok(Self {
            server,
            runtime,
            _files: files,
            world,
            replay,
            gm,
            terrain,
            players,
            war_opens,
            war,
            npcs: start
                .into_iter()
                .flat_map(|start| &start.placements)
                .filter(|placement| placement.kind != PlacementKind::Player && !placement.dead)
                .filter_map(|placement| Some((placement.id.clone(), placement.template?)))
                .collect(),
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

    /// Raises the replay character to a game master for a scoped command, or restores its own level.
    pub fn gm_level(&self, zone: u16, enabled: bool) -> Result<()> {
        let level = if enabled {
            self.gm.max(GmLevel::GameMaster)
        } else {
            self.gm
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

    /// Places an npc or monster placement. REF-020A: a placement's `type` spawns it with that NPC type
    /// (`spawn_npc_typed_for_test`, or `adopt_zone_npc_typed_for_test` for the zone's own spawn), and a `dead`
    /// placement is a corpse: the NPC is held, killed with no killer and never released by the replay, so its corpse
    /// stays and it does not respawn.
    pub fn spawn(&self, placement: &Placement, origin: [f32; 3], heading: f32) -> Result<Placed> {
        let placed = if is_zone_spawn(placement) {
            self.runtime.block_on(self.bind_zone_spawn(placement))?
        } else {
            self.spawn_new(placement, origin, heading)?
        };
        if placement.dead {
            let zone = self.replay.ok_or("missing replay zone")?.1;
            self.runtime
                .block_on(self.server.kill_npc_for_test(self.world, zone, placed.id, None))
                .map_err(|error| {
                    hook_refusal("the corpse", &error, "the NPC is not alive in the replay zone")
                })?;
        }
        Ok(placed)
    }

    fn spawn_new(&self, placement: &Placement, origin: [f32; 3], heading: f32) -> Result<Placed> {
        let heading = placement.heading.map_or(heading, radians);
        let position = self
            .terrain
            .as_ref()
            .and_then(|terrain| placement.position(terrain, origin, heading))
            .ok_or("placement is outside the replay zone terrain")?;
        let template = placement.template.ok_or("NPC placement needs template")?;
        let zone = self.replay.ok_or("missing replay zone")?.1;
        // A corpse is held, so its corpse stays.
        let hold = placement.hold || placement.dead;
        let spawned = match placement.npc_type {
            Some(kind) => {
                let kind = u8::try_from(kind).map_err(|_| format!("NPC type {kind} is above 255"))?;
                self.runtime.block_on(
                    self.server
                        .spawn_npc_typed_for_test(self.world, zone, template, position, heading, hold, kind),
                )
            }
            None => self.runtime.block_on(
                self.server
                    .spawn_npc_for_test(self.world, zone, template, position, heading, hold),
            ),
        };
        let id = spawned.map_err(|error| {
            let what = match placement.npc_type {
                Some(kind) => format!("the spawn of template {template} with NPC type {kind}"),
                None => format!("the spawn of template {template}"),
            };
            hook_refusal(&what, &error, "the server has no live entity for it")
        })?;
        Ok(Placed {
            id,
            position,
            heading,
            seq: 0,
        })
    }

    /// Q-1731: an npc with a template and no position is the zone's own spawn of it, at its own place: the
    /// placement binds to that NPC, so events and entity clicks reach it, and nothing new is spawned. The server
    /// adopts the NPC as a held replay NPC, so the NPC remotes drive it; it keeps its own heading unless the
    /// placement gives one, and without `hold` it is released to its own behaviour, as a replay spawn without
    /// `hold` is. REF-020A (Q-1749): a placement's `type` is given to the adopted NPC, which its viewers get again
    /// with that type.
    async fn bind_zone_spawn(&self, placement: &Placement) -> Result<Placed> {
        let template = placement.template.ok_or("NPC placement needs template")?;
        let (world, zone) = (self.world, self.replay.ok_or("missing replay zone")?.1);
        // The replay zone is running, so the server's refusal means it has no live spawn of the template.
        let adopted = match placement.npc_type {
            Some(kind) => {
                let kind = u8::try_from(kind).map_err(|_| format!("NPC type {kind} is above 255"))?;
                self.server
                    .adopt_zone_npc_typed_for_test(world, zone, template, kind)
                    .await
            }
            None => self.server.adopt_zone_npc_for_test(world, zone, template).await,
        };
        let (id, position, own) = adopted.map_err(|error| match error.kind() {
            // The zone has no live spawn of the template; any other refusal keeps the server's reason.
            ReplayHookErrorKind::NoEntity => no_zone_spawn(placement, template),
            _ => format!("placement {:?}: {error}", placement.id),
        })?;
        let heading = match placement.heading {
            Some(degrees) => {
                let heading = radians(degrees);
                self.server.npc_turn_for_test(world, zone, id, heading).await?;
                heading
            }
            None => own,
        };
        // A corpse stays held (`spawn`).
        if !placement.hold && !placement.dead {
            self.server.release_npc_for_test(world, zone, id).await?;
        }
        Ok(Placed {
            id,
            position,
            heading,
            seq: 0,
        })
    }

    /// REF-020A (Q-1749): whether `point` is within the view range of a character at `character`: the interest
    /// area the server sends spawns for (WLD-002), the regions of `interest.region_size` m within `interest.radius`
    /// of the character's own, with the server's defaults.
    pub fn in_view(&self, character: [f32; 3], point: [f32; 3]) -> bool {
        let profile = &self.content().profile;
        in_interest_area(
            profile.float("interest.region_size").unwrap_or(48.0),
            profile.int("interest.radius").unwrap_or(1),
            character,
            point,
        )
    }

    /// REF-020A (Q-1749): the note for the `dead` placement `id` whose corpse lies beyond the view range of the
    /// character at `character`; None when the replay waits for the corpse.
    pub fn corpse_out_of_view(&self, id: &str, character: [f32; 3], corpse: &Placed) -> Option<String> {
        (!self.in_view(character, corpse.position)).then(|| {
            format!(
                "placement {id:?}: its corpse lies beyond the character's view range, so the replay does not wait \
                 for it"
            )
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

    /// Checks a `durability` event against the equipped item. The slot must be in the release and hold an item with
    /// a durability maximum. Q-1734: a `max` that differs from the release maximum (as when the release lacks the
    /// setup's item variant) is not refused; the replay uses the release maximum and this returns the note to record.
    pub fn verify_durability(
        &self,
        equipment: &[crate::front::messages::EquippedItem],
        slot: &Slot,
        max: u32,
    ) -> Result<Option<String>> {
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
            .and_then(|value| value.as_u32())
            .filter(|&found| found > 0)
            .ok_or_else(|| format!("durability names item {} with no durability maximum", item.item))?;
        Ok((found != max).then(|| {
            format!(
                "durability.max {max} differs from the release maximum {found} for item {}; the replay uses the \
                 release maximum (Q-1734)",
                item.item
            )
        }))
    }

    /// Q-1728: the change an `experience` event makes: its `amount`, or what brings a character at `level` with
    /// `experience` to the server's experience for `percent` of that level (as a start's `experience_percent`).
    pub fn experience_change(
        &self,
        amount: Option<i64>,
        percent: Option<f64>,
        (level, experience): (u16, u64),
    ) -> Result<i64> {
        match (amount, percent) {
            (Some(amount), _) => Ok(amount),
            (None, Some(percent)) => {
                let target = bar_experience(self.content(), level, percent)?;
                Ok(i64::try_from(target)? - i64::try_from(experience)?)
            }
            (None, None) => Err("experience needs an amount or a percent".into()),
        }
    }

    /// Applies a timed server event. `Some(note)` when the event changed nothing and was skipped (REF-020A: a
    /// `party_status` that changes nothing), so there is nothing to wait for.
    pub fn fire(&self, event: &Event, context: EventContext<'_>) -> Result<Option<String>> {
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

    /// Q-1735 (REF-020A): the start's `strip` as WAR-112's entry `StripItems { set }`, built as the server builds its
    /// `strip_file` items: one `notice` item per entry, keyed `notice.<n>` in order, with the literal title as its
    /// label and the literal text as its body. A `clear` before it removes the release's own entry items, so the
    /// strip holds the start's items only.
    pub fn send_entry_strip(&self, entries: &[super::start::StripEntry]) -> Result<()> {
        let style = self
            .content()
            .profile
            .list("wkc.strip.styles")
            .unwrap_or_default()
            .iter()
            .position(|value| matches!(value, cs_profile::ProfileValue::Str(name) if name == "notice"))
            .and_then(|index| u8::try_from(index).ok())
            .unwrap_or_default();
        let items = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                Ok(cs_proto::StripItem {
                    key: format!("notice.{}", index + 1),
                    style,
                    order: u8::try_from(index)?,
                    label: cs_proto::Text::Literal(entry.title.clone()),
                    text: cs_proto::Text::Literal(entry.text.clone()),
                    minutes: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let character = self.replay.ok_or("missing replay character")?.0;
        for (op, items) in [
            (cs_proto::StripOp::Clear, Vec::new()),
            (cs_proto::StripOp::Set, items),
        ] {
            let message = ServerMessage::StripItems(cs_proto::StripItems {
                op,
                items,
                keys: Vec::new(),
            });
            if !self
                .runtime
                .block_on(self.server.send_to_character_for_test(character, message))
            {
                return Err("the embedded server refused session.start.strip".into());
            }
        }
        Ok(())
    }

    async fn apply_event(&self, event: &Event, context: EventContext<'_>) -> Result<Option<String>> {
        let server = &self.server;
        let world = self.world;
        let (player, zone) = self.replay.ok_or("missing replay character")?;
        let EventContext {
            zone: player_zone,
            progress,
            heading,
            own,
            placed,
            tick,
            index,
        } = context;
        let lookup = |name: &str| placed_entity(name, own, placed);
        match event {
            // REF-020A: a placed NPC dies through the zone's own death path.
            Event::Die {
                killer,
                entity: Some(victim),
            } if !setup::is_own(victim)
                && !self.players.contains_key(victim)
                && placed.contains_key(victim) =>
            {
                self.kill_npc(victim, killer.as_deref(), lookup(victim)?).await?;
            }
            Event::PartyStatus { member, kind, value } => {
                let what = format!("party_status {kind} of {member:?}");
                // The character's own status is in its current zone; a placed player stays in the start zone.
                let (character, zone) = if setup::is_own(member) {
                    (player, player_zone)
                } else {
                    let bot = self.bot(member).map_err(|error| format!("{what}: {error}"))?;
                    if !bot.party {
                        return Err(format!("{what}: the placement is not in the character's party").into());
                    }
                    (bot.character, zone)
                };
                let kind = u8::try_from(*kind).map_err(|_| format!("{what}: the kind is above 255"))?;
                let changed = server
                    .set_party_status_for_test(world, zone, character, kind, *value != 0)
                    .await
                    .map_err(|error| {
                        hook_refusal(&what, &error, "the member is not alive in the replay zone")
                    })?;
                // REF-020A (Q-1749): a `party_status` that changes nothing sends nothing, so it is skipped with a note.
                if !changed {
                    let state = if *value != 0 { "on" } else { "off" };
                    return Ok(Some(format!(
                        "{what}: the layer is already {state}, so the event changes nothing and is skipped"
                    )));
                }
            }
            Event::QuestMenu { greeting, npc } => {
                let what = format!("quest_menu (greeting {greeting}, NPC {npc})");
                let template = |template: u32| {
                    self.quest_template(template)
                        .map_err(|error| format!("{what}: {error}"))
                };
                template(*greeting)?;
                let at = match *npc {
                    0 => None,
                    npc => Some(
                        self.quest_npc(template(npc)?, placed, (zone, player_zone))
                            .await
                            .ok_or_else(|| {
                                format!(
                                    "{what}: no live NPC of template {npc} is placed or spawned in the \
                                     character's zone"
                                )
                            })?,
                    ),
                };
                server
                    .quest_menu_for_test(world, player_zone, player, *greeting, at)
                    .await
                    .map_err(|error| {
                        hook_refusal(
                            &what,
                            &error,
                            "the character or the NPC is not alive in the character's zone",
                        )
                    })?;
            }
            Event::Die { killer, entity } => {
                let victim = self.victim(entity.as_deref())?;
                server
                    .kill_character_for_test(victim, killer.as_deref().map(lookup).transpose()?)
                    .await?;
            }
            Event::Experience { amount, percent } => {
                let change = self.experience_change(*amount, *percent, progress)?;
                server.add_experience_for_test(player, change).await?;
            }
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
            Event::TradeRequest { .. }
            | Event::TradeOffer { .. }
            | Event::TradeDecide { .. }
            | Event::TradeCancel { .. }
            | Event::PartyInvite { .. }
            | Event::AllianceInvite { .. }
            | Event::AllianceJoin { .. }
            | Event::AllianceLeave { .. }
            | Event::RoomJoin { .. }
            | Event::RoomChat { .. } => self.request(event, own).await?,
            event => {
                let sender = match event {
                    Event::NoticeTop { from: Some(from), .. } => self.sender(from),
                    _ => None,
                };
                let message = presentation(
                    event,
                    &server.content().profile,
                    player_zone,
                    (sender, self.war_opens.get(&index).copied(), self.war),
                )?;
                if !server.send_to_character_for_test(player, message).await {
                    return Err("the server refused the timed replay message".into());
                }
            }
        }
        Ok(None)
    }

    /// A placed player in the world, by its placement ID.
    fn bot(&self, id: &str) -> Result<&PlayerBot> {
        self.players
            .get(id)
            .ok_or_else(|| format!("placement {id:?} is not a placed player in the world").into())
    }

    /// A placed player's event: its client makes the request the game client makes for that action, and the replay
    /// waits for the server's answer to it where the server sends the requester one. `own` is the capture's own
    /// character's entity.
    async fn request(&self, event: &Event, own: EntityId) -> Result<()> {
        use cs_proto::{
            ClientMessage as Request, ServerMessage as Answer, SocialAction, SocialCode, TradePhase,
        };
        // The server's answer to a social request: `ok`, or the refusal's code.
        let social = |action: SocialAction| {
            move |message: &Answer| match message {
                Answer::SocialResult(result) if result.action == action => {
                    Some(if result.code == SocialCode::Ok {
                        Ok(())
                    } else {
                        Err(format!("refused: {:?}", result.code).into())
                    })
                }
                _ => None,
            }
        };
        // The trade state the request leads to; one with a reason is a refusal (or the trade's failure).
        let trade = |until: fn(TradePhase) -> bool| {
            move |message: &Answer| match message {
                Answer::TradeState(state) if state.reason.is_some() => {
                    Some(Err(format!("refused: {:?}", state.reason).into()))
                }
                Answer::TradeState(state) => until(state.state).then_some(Ok(())),
                _ => None,
            }
        };
        let requester = event.players().next().ok_or("event without a placed player")?;
        let bot = self.bot(requester)?;
        bot.drain().await;
        let result: Result<()> = match event {
            Event::TradeRequest { .. } => {
                bot.request(
                    Request::TradeAsk(cs_proto::TradeAsk { target: own }),
                    trade(|_| true),
                )
                .await
            }
            Event::TradeOffer { item, count, .. } => {
                // The stack seeded for the bot's offers (`seed_players`).
                let goods = bot
                    .goods
                    .iter()
                    .find(|goods| goods.item == *item)
                    .ok_or_else(|| format!("the placed player holds no item {item} to offer"))?;
                // A trade the bot asked for opens when the character accepts it.
                if bot.trade_phase() == TradePhase::Waiting {
                    bot.answer(trade(|phase| phase == TradePhase::Open)).await?;
                }
                let seq = bot.next_seq();
                let offer = cs_proto::TradeOffer {
                    seq,
                    at: cs_proto::Pos {
                        area: goods.area,
                        index: goods.index,
                    },
                    serial: goods.serial,
                    count: *count,
                };
                bot.request(Request::TradeOffer(offer), |message| match message {
                    Answer::ItemResult(result) if result.seq == seq => {
                        Some(if result.code == cs_proto::ItemCode::Ok {
                            Ok(())
                        } else {
                            Err(format!("refused: {:?}", result.code).into())
                        })
                    }
                    _ => None,
                })
                .await
            }
            // The bot accepts the character's trade request, or confirms the open trade. A trade the bot asked for
            // opens when the character accepts it, which the step before the event may just have sent.
            Event::TradeDecide { .. } => match bot.trade_phase() {
                TradePhase::Asked => {
                    let answer = cs_proto::TradeAnswer { accept: true };
                    bot.request(
                        Request::TradeAnswer(answer),
                        trade(|phase| phase == TradePhase::Open),
                    )
                    .await
                }
                TradePhase::None => Err("the placed player has no trade to accept or confirm".into()),
                phase => {
                    if phase == TradePhase::Waiting {
                        bot.answer(trade(|phase| phase == TradePhase::Open)).await?;
                    }
                    bot.request(Request::TradeDecide(cs_proto::TradeDecide {}), trade(|_| true))
                        .await
                }
            },
            Event::TradeCancel { .. } if bot.trade_phase() == TradePhase::None => {
                Err("the placed player has no trade to cancel".into())
            }
            Event::TradeCancel { .. } => {
                bot.send(Request::TradeCancel(cs_proto::TradeCancel {}))?;
                bot.answer(|message| match message {
                    Answer::TradeState(state) => (state.state == TradePhase::None).then_some(Ok(())),
                    _ => None,
                })
                .await
            }
            // NQS-061: an accepted invitation has no answer to the inviter; the character's client gets the
            // invitation box, and a refusal is reported with the event's wait (`refusals`).
            Event::PartyInvite { .. } => bot.send(Request::PartyInvite(cs_proto::PartyInvite {
                name: self.character_name.clone(),
            })),
            // CSS-070: as the party invitation, answered when the invitation ends.
            Event::AllianceInvite { .. } => {
                bot.send(Request::AllianceInvite(cs_proto::AllianceInvite { target: own }))
            }
            Event::AllianceJoin { main: Some(main), .. } if !setup::is_own(main) => {
                // CSS-070, CSS-143: the alliance's `main` invites the clan's chief, who accepts; the inviter gets the
                // invitation's result when it ends, and the chief the `alliance_join` result.
                let inviter = self.bot(main)?;
                bot.accept_next_alliance().await;
                inviter.drain().await;
                let target = bot.enter.entity;
                inviter
                    .request(
                        Request::AllianceInvite(cs_proto::AllianceInvite { target }),
                        social(SocialAction::AllianceInvite),
                    )
                    .await
                    .map_err(|error| format!("{main:?}'s alliance invitation: {error}"))?;
                bot.answer(social(SocialAction::AllianceJoin)).await
            }
            Event::AllianceJoin { .. } => Err(PrerequisiteMissing(
                "alliance_join into the character's alliance needs the character's invitation".into(),
            )
            .into()),
            Event::AllianceLeave { .. } => {
                bot.request(
                    Request::AllianceLeave(cs_proto::AllianceLeave {}),
                    social(SocialAction::AllianceLeave),
                )
                .await
            }
            Event::RoomJoin { password, .. } => {
                let enter = cs_proto::RoomEnter {
                    owner: own,
                    password: password.clone().unwrap_or_default(),
                };
                bot.request(Request::RoomEnter(enter), social(SocialAction::RoomEnter))
                    .await
            }
            Event::RoomChat { text, .. } => {
                let name = bot.name.as_str();
                let say = cs_proto::RoomSay { text: text.clone() };
                // CSS-132: the line goes to every member, the sender included; a muted line is refused.
                bot.request(Request::RoomSay(say), |message| match message {
                    Answer::RoomLine(line) if line.from == name && line.text == *text => Some(Ok(())),
                    Answer::SocialResult(result) if result.action == SocialAction::RoomSay => {
                        Some(Err(format!("refused: {:?}", result.code).into()))
                    }
                    _ => None,
                })
                .await
            }
            _ => Err("not a placed player's event".into()),
        };
        result.map_err(|error| format!("{} from {requester:?}: {error}", event.name()).into())
    }

    /// `alliance_join` into the character's alliance (no `main`, or `character`): the joining clan's chief is made
    /// to accept the next alliance invitation, which the replay's own client sends to the returned entity (the
    /// character's side of CSS-070); [`Self::alliance_joined`] then waits for the chief's `alliance_join` result.
    pub fn alliance_join_target(&self, clan: &str) -> Result<EntityId> {
        let bot = self.bot(clan)?;
        self.runtime.block_on(bot.accept_next_alliance());
        Ok(bot.enter.entity)
    }

    /// Waits for the `alliance_join` result of the clan [`Self::alliance_join_target`] prepared.
    pub fn alliance_joined(&self, clan: &str) -> Result<()> {
        let bot = self.bot(clan)?;
        self.runtime
            .block_on(bot.answer(|message| match message {
                ServerMessage::SocialResult(result)
                    if result.action == cs_proto::SocialAction::AllianceJoin =>
                {
                    Some(if result.code == cs_proto::SocialCode::Ok {
                        Ok(())
                    } else {
                        Err(format!("refused: {:?}", result.code).into())
                    })
                }
                _ => None,
            }))
            .map_err(|error| format!("alliance_join from {clan:?}: {error}").into())
    }

    /// The server's refusals of the requests of `event`'s placed players, for an event whose wait failed.
    pub fn refusals(&self, event: &Event) -> Vec<String> {
        event
            .players()
            .filter_map(|id| self.players.get(id).map(|bot| (id, bot)))
            .flat_map(|(id, bot)| {
                bot.refusals()
                    .into_iter()
                    .map(move |refusal| format!("{id:?}: {refusal}"))
            })
            .collect()
    }

    /// NQS-061: the server takes one party invitation per `party.invite_interval` from an inviter and ignores the
    /// rest without an answer, so the replay's own invitations (forming the start's party) keep that interval.
    pub fn party_invite_pacing(&self) -> InvitePacing {
        let seconds = self
            .content()
            .profile
            .float("party.invite_interval")
            .unwrap_or(1.0);
        InvitePacing {
            // The server measures the interval from when it took the last invitation, a little after it was sent.
            interval: Duration::try_from_secs_f64(seconds).unwrap_or_default() + Duration::from_millis(100),
            last: None,
        }
    }

    /// The character a `die` event kills: the capture's own (no `entity`, or `character`) or a placed player's. A
    /// placed NPC dies through [`Self::kill_npc`].
    fn victim(&self, entity: Option<&str>) -> Result<CharId> {
        match entity {
            Some(id) => self.character(id).ok_or_else(|| {
                format!("die of {id:?}: the placement is not a character or NPC in the world").into()
            }),
            None => Ok(self.replay.ok_or("missing replay character")?.0),
        }
    }

    /// The character a placement ID names: the capture's own (`character`) or a placed player's in the world.
    fn character(&self, id: &str) -> Option<CharId> {
        if setup::is_own(id) {
            return self.replay.map(|(character, _)| character);
        }
        self.players.get(id).map(|bot| bot.character)
    }

    /// REF-020A: `die` of the placed NPC `victim` (entity `npc`) through the zone's own death path, with its loot,
    /// experience, quest credit and respawn; `killer`, the character or a placed player, is credited with the NPC's
    /// remaining hit points, as if it struck last.
    async fn kill_npc(&self, victim: &str, killer: Option<&str>, npc: EntityId) -> Result<()> {
        let what = match killer {
            Some(killer) => format!("die of {victim:?} by {killer:?}"),
            None => format!("die of {victim:?}"),
        };
        let killer = killer
            .map(|id| {
                self.character(id)
                    .ok_or_else(|| format!("{what}: the killer is not a character in the world"))
            })
            .transpose()?;
        let zone = self.replay.ok_or("missing replay zone")?.1;
        self.server
            .kill_npc_for_test(self.world, zone, npc, killer)
            .await
            .map_err(|error| {
                hook_refusal(
                    &what,
                    &error,
                    "the NPC is not alive in the replay zone, or the killer is not a living character there",
                )
                .into()
            })
    }

    /// A `quest_menu`'s `greeting`, or its nonzero `npc`: an engine NPC template id, as a placement's `template`
    /// (REF-020A, Q-1750), refused when the release has no such template.
    fn quest_template(&self, template: u32) -> std::result::Result<u32, String> {
        self.content()
            .tables
            .get("npc_templates")
            .and_then(|table| table.get(template))
            .map(|_| template)
            .ok_or_else(|| format!("the release has no NPC template {template}"))
    }

    /// The NPC a `quest_menu` opens at, by template: the first npc placement of `template` that is still alive,
    /// while the character is in the start zone, else the zone's own spawn of it in the character's zone (REF-020A,
    /// Q-1749, Q-1750).
    async fn quest_npc(
        &self,
        template: u32,
        placed: &BTreeMap<String, Placed>,
        (start, current): (u16, u16),
    ) -> Option<EntityId> {
        if start == current {
            for (id, _) in self.npcs.iter().filter(|(_, of)| *of == template) {
                if let Some(placed) = placed.get(id)
                    && npc_alive(&self.server, self.world, current, placed.id).await
                {
                    return Some(placed.id);
                }
            }
        }
        zone_spawn(&self.server, self.world, current, template)
            .await
            .map(|(id, _)| id)
    }

    /// Q-1731: a `notice_top` sender's name where the replay knows it: the capture's own character or a placed
    /// player in the world. Other senders are only validated.
    fn sender(&self, id: &str) -> Option<String> {
        if setup::is_own(id) {
            return Some(self.character_name.clone());
        }
        self.players.get(id).map(|bot| bot.name.clone())
    }

    pub fn shutdown(self) -> Result<()> {
        self.runtime.block_on(self.server.shutdown())?;
        Ok(())
    }
}

/// Spaces the replay's own party invitations by the server's `party.invite_interval` (NQS-061).
pub(super) struct InvitePacing {
    interval: Duration,
    last: Option<std::time::Instant>,
}

impl InvitePacing {
    /// Waits until the next invitation is due, and counts it as sent.
    pub fn wait(&mut self) {
        if let Some(last) = self.last {
            std::thread::sleep((last + self.interval).saturating_duration_since(std::time::Instant::now()));
        }
        self.last = Some(std::time::Instant::now());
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
    /// The replay character's level and experience as the client last received them.
    pub progress: (u16, u64),
    pub heading: f32,
    pub own: EntityId,
    pub tick: u32,
    pub placed: &'a mut BTreeMap<String, Placed>,
    /// The event's index in `server_events`.
    pub index: usize,
}

/// The entity an event's placement ID names: `character` (Q-1731) is the capture's own, `own`.
fn placed_entity(name: &str, own: EntityId, placed: &BTreeMap<String, Placed>) -> Result<EntityId> {
    if setup::is_own(name) {
        return Ok(own);
    }
    placed
        .get(name)
        .map(|entity| entity.id)
        .ok_or_else(|| format!("placement {name:?} has not entered the world").into())
}

fn radians(degrees: f32) -> f32 {
    degrees.rem_euclid(360.0).to_radians()
}

/// The message a presentation event sends. `sender` is a `notice_top` sender's name; `opened` the war a `war_open`
/// without `war` opens (Q-1731); `started` the start's `war` (Q-1733).
fn presentation(
    event: &Event,
    profile: &cs_profile::Profile,
    zone: u16,
    (sender, opened, started): (Option<String>, Option<u16>, Option<u16>),
) -> Result<ServerMessage> {
    use cs_profile::engine::hud::{self, NoticeShow};
    use cs_proto::*;
    let war_for_zone = || crate::m12::war_status::Status::default().war_for_zone(profile, zone);
    let holds_zone = |war: u16| profile_wars(profile).any(|row| row.id == war && row.zones.contains(&zone));
    // Q-1733: an event without `war` takes the start's war where it holds the replay zone, else the profile's war
    // for the zone, else the start's war.
    let war_id = |id: Option<u16>| -> Result<u16> {
        id.or(started.filter(|&war| holds_zone(war)))
            .or_else(war_for_zone)
            .or(started)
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
        Event::NoticeTop { text, .. } => {
            // An unnamed top kind: the sender travels with the notice and the line shown is the text alone.
            let kind = hud::notices(profile)
                .into_iter()
                .find(|(_, definition)| definition.show == NoticeShow::Top && !definition.named)
                .map_or_else(|| "top".into(), |(kind, _)| kind);
            notice(kind, text, sender)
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
        Event::WarOpen { war, zones, seconds } => {
            let war = war_id(war.or(opened))?;
            ServerMessage::WarState(WarState {
                war,
                // Q-1731: the opened war's own zones, as the profile defines them.
                zones: zones
                    .clone()
                    .or_else(|| {
                        profile_wars(profile)
                            .find(|row| row.id == war)
                            .map(|row| row.zones)
                    })
                    .filter(|zones| !zones.is_empty())
                    .unwrap_or_else(|| vec![zone]),
                state: WarPhase::Open,
                seconds: *seconds,
                winner: None,
                last_winner: None,
            })
        }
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

/// LIM-001 for a loopback run: every connection it makes comes from the one loopback address. Each bot (a placed
/// player or a smoke race) opens a login and then a world connection, and the capture's own client does the same.
/// A bot keeps its world connection, and its login connection is open until its world entry completes (the server
/// may not have seen it close when the next bot connects), so at the peak all `2 * bots + 2` connections can be
/// open at once. That count bounds both the concurrent and the per-minute admissions; a higher configured limit is
/// kept.
fn replay_limits(limits: &mut LimitsConfig, bots: usize) {
    let arrivals = u32::try_from(bots)
        .unwrap_or(u32::MAX)
        .saturating_mul(2)
        .saturating_add(2);
    limits.max_connections_per_ip = limits.max_connections_per_ip.max(arrivals);
    limits.new_connections_per_ip_per_minute = limits.new_connections_per_ip_per_minute.max(arrivals);
}

/// A replay hook's refusal of `what` (REF-020A), by its kind; `absent` says what `NoEntity` means for the hook.
fn hook_refusal(what: &str, error: &ReplayHookError, absent: &str) -> String {
    match error.kind() {
        ReplayHookErrorKind::NoEntity => format!("{what}: {absent} ({error})"),
        ReplayHookErrorKind::ZoneUnavailable => format!("{what}: the replay zone is not running ({error})"),
        ReplayHookErrorKind::Refused => format!("{what}: the server refused it ({error})"),
        _ => format!("{what}: the server could not apply it ({error})"),
    }
}

/// The npc or monster placement `id` names, if any.
fn npc_placement<'a>(placements: &'a [Placement], id: &str) -> Option<&'a Placement> {
    placements
        .iter()
        .find(|placement| placement.id == id && placement.kind != PlacementKind::Player)
}

/// Q-1731: an npc placement with a template and no position stands for the zone's own spawn of that template.
fn is_zone_spawn(placement: &Placement) -> bool {
    placement.kind == PlacementKind::Npc && placement.template.is_some() && !placement.has_position()
}

fn no_zone_spawn(placement: &Placement, template: u32) -> String {
    format!(
        "placement {:?}: the replay zone has no spawn of template {template}",
        placement.id
    )
}

/// Q-1731: the zone's own spawn of `template`: the living NPC the zone spawned from its spawn list (not one the
/// replay spawned) that `adopt_zone_npc_for_test` binds, with its entity and position. Only looks; nothing is held.
async fn zone_spawn(server: &Server, world: u16, zone: u16, template: u32) -> Option<(EntityId, [f32; 3])> {
    match server
        .test_combat(world, zone, CombatTestCommand::SpawnedNpc(template))
        .await?
    {
        CombatTestReply::NpcSpawn { id, position, .. } => Some((id, position)),
        _ => None,
    }
}

/// WLD-002: whether `point`'s region is within `radius` regions of `centre`'s, in squares of `size` m indexed
/// (⌊x ÷ size⌋, ⌊z ÷ size⌋).
fn in_interest_area(size: f64, radius: i64, centre: [f32; 3], point: [f32; 3]) -> bool {
    let region = |[x, _, z]: [f32; 3]| [x, z].map(|coordinate| (f64::from(coordinate) / size).floor() as i64);
    region(centre)
        .into_iter()
        .zip(region(point))
        .all(|(centre, point)| centre.abs_diff(point) <= radius.unsigned_abs())
}

/// Whether the zone's NPC `id` is alive (REF-020A, Q-1749: `quest_menu` opens at a live placement only).
async fn npc_alive(server: &Server, world: u16, zone: u16, id: EntityId) -> bool {
    matches!(
        server.test_combat(world, zone, CombatTestCommand::Inspect(id)).await,
        Some(CombatTestReply::Npc { hp, .. }) if hp > 0
    )
}

/// Q-1731: refuses a setup whose npc placement without a position has no spawn of its template in the replay zone,
/// before the capture's client logs in. The NPC is bound (and held) only when the placements are placed.
async fn check_zone_spawns(server: &Server, world: u16, zone: u16, placements: &[Placement]) -> Result<()> {
    for placement in placements.iter().filter(|placement| is_zone_spawn(placement)) {
        let template = placement.template.ok_or("NPC placement needs template")?;
        if zone_spawn(server, world, zone, template).await.is_none() {
            return Err(no_zone_spawn(placement, template).into());
        }
    }
    Ok(())
}

/// A `war.definitions` entry of the profile, as far as a `war_open` reads it.
struct ProfileWar {
    id: u16,
    nation: bool,
    zones: Vec<u16>,
}

fn profile_wars(profile: &cs_profile::Profile) -> impl Iterator<Item = ProfileWar> + '_ {
    use cs_profile::ProfileValue as V;
    profile
        .list("war.definitions")
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let V::Record(fields) = row else { return None };
            let Some(V::Int(id)) = fields.get("id") else {
                return None;
            };
            let zones = match fields.get("zones") {
                Some(V::List(zones)) => zones
                    .iter()
                    .filter_map(|zone| match zone {
                        V::Int(zone) => u16::try_from(*zone).ok(),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(ProfileWar {
                id: u16::try_from(*id).ok()?,
                // The profile's war kind defaults to a nation war.
                nation: fields
                    .get("kind")
                    .is_none_or(|kind| *kind == V::Str("nation".into())),
                zones,
            })
        })
}

/// Q-1731: the war each `war_open` opens, by its `server_events` index, for those that do not name one: the
/// profile's war whose zones include the zone of the next `zone_change` (the first after it in the replay's order),
/// else the profile's only nation war. A setup whose `war_open` finds neither, or names a war the profile does not
/// define, is refused.
fn war_opens(content: &ContentBundle, events: &[TimedEvent]) -> Result<BTreeMap<usize, u16>> {
    let wars: Vec<_> = profile_wars(&content.profile).collect();
    let mut opens = BTreeMap::new();
    for (index, timed) in events.iter().enumerate() {
        let Event::WarOpen { war, .. } = &timed.event else {
            continue;
        };
        if let Some(war) = war {
            if !wars.iter().any(|row| row.id == *war) {
                return Err(format!(
                    "server_events entry {}: war_open names war {war}, which the profile does not define",
                    index + 1
                )
                .into());
            }
            continue;
        }
        let next = events
            .iter()
            .skip(index + 1)
            .find_map(|later| match &later.event {
                Event::ZoneChange { zone, .. } => Some(zone),
                _ => None,
            })
            .map(|zone| zone_id(content, zone))
            .transpose()?;
        let mut nation = wars.iter().filter(|row| row.nation);
        let only_nation = match (nation.next(), nation.next()) {
            (Some(row), None) => Some(row.id),
            _ => None,
        };
        let war = next
            .and_then(|zone| wars.iter().find(|row| row.zones.contains(&zone)))
            .map(|row| row.id)
            .or(only_nation)
            .ok_or_else(|| {
                let reason = next.map_or_else(
                    || "no zone_change follows it, and the profile has no single nation war".to_owned(),
                    |zone| {
                        format!(
                            "and the profile has neither a war holding zone {zone} (the next zone_change's) nor a \
                             single nation war"
                        )
                    },
                );
                format!(
                    "server_events entry {} at t={}: war_open names no war, {reason}",
                    index + 1,
                    timed.t
                )
            })?;
        opens.insert(index, war);
    }
    Ok(opens)
}

/// Q-1733: the start's `war`, which the profile must define. A start without one in a zone a profile war holds (a
/// zone only a war holds) is refused.
fn start_war(content: &ContentBundle, start: &Start) -> Result<Option<u16>> {
    let wars: Vec<_> = profile_wars(&content.profile).collect();
    if let Some(war) = start.war {
        if !wars.iter().any(|row| row.id == war) {
            return Err(
                format!("session.start.war names war {war}, which the profile does not define").into(),
            );
        }
        return Ok(Some(war));
    }
    // Q-1738: the server's war-zone entry check admits a game master (`GameMaster` and above) to a closed war zone,
    // so a GM start (`gm = true`) at such a level stands there without a war, and no war opens.
    if start.character.gm == Some(true) && profile_gm_level(content)? >= GmLevel::GameMaster {
        return Ok(None);
    }
    let zone = zone_id(content, &start.character.zone)?;
    let holders: Vec<_> = wars
        .iter()
        .filter(|row| row.zones.contains(&zone))
        .map(|row| row.id.to_string())
        .collect();
    if holders.is_empty() {
        return Ok(None);
    }
    Err(format!(
        "session.start.character.zone {zone} is held only by profile war {}; the start needs a war",
        holders.join(", ")
    )
    .into())
}

/// Q-1733: opens `war` in the embedded server, as an operator's `war open` does.
async fn open_war(server: &Server, world: u16, war: u16) -> Result<()> {
    let line = format!(r#"{{"command":"war open","war":{war},"world":{world}}}"#);
    server
        .operator_for_test(&line)
        .await
        .map_err(|error| format!("session.start.war {war} did not open: {error}"))?;
    Ok(())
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
        Some(nation) => nation_id(content, source, nation)
            .ok_or_else(|| PrerequisiteMissing(format!("profile nation {nation}")))?,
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
    if let Some(percent) = c.experience_percent {
        state.experience = bar_experience(content, c.level, percent)?;
    }
    if let Some(points) = c.national_points {
        state.standing.points = points;
    }
    seed_stats(content, c, &mut state)?;
    if c.first_session != Some(true) {
        // Q-1726: a character past its first session has had the quests a first login starts. Q-1734: a quest the
        // start lists keeps the listed state, so only the unlisted ones are done.
        let listed = |id: &u32| c.quests.iter().any(|quest| quest.id == *id);
        for id in first_login_quests(content).into_iter().filter(|id| !listed(id)) {
            state.events.quests.insert(
                id,
                cs_storage::QuestRecord {
                    status: cs_storage::QuestStatus::Done,
                    step: 1,
                    variant: 0,
                    counters: [0; 4],
                    completions: 1,
                    started_at: None,
                    completed_at: None,
                },
            );
        }
    }
    for quest in &c.quests {
        let status = quest.state.status().ok_or("unknown quest state")?;
        state.events.quests.insert(
            quest.id,
            cs_storage::QuestRecord {
                status,
                step: 1,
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
    for (tree, &points) in c.skill_points.iter().filter(|(tree, _)| tree.as_str() != UNSPENT) {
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
    let free_skill_points = c
        .free_skill_points
        .or_else(|| c.skill_points.get(UNSPENT).copied().map(u32::from));
    if c.stats.is_empty() && c.free_stat_points.is_none() && free_skill_points.is_none() {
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
    if let Some(free) = free_skill_points {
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
    (hash, terrain, clan): (
        &cs_storage::EncodedPasswordHash,
        Option<&cs_world::terrain::Terrain>,
        Option<&cs_storage::clans::Clan>,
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
    let mut chiefs = 0u32;
    for (index, placement) in placements.chain(&generated).enumerate() {
        let name = placement
            .name
            .clone()
            .unwrap_or_else(|| format!("Replay Player {}", index + 1));
        let account = format!("ReplayBot{index}");
        let created = storage.create_account(&account, hash)?;
        let nation = match &placement.nation {
            None => player.nation,
            Some(nation) => nation_id(content, source, nation)
                .ok_or_else(|| format!("player {:?} has unknown nation {nation}", placement.id))?,
        };
        if let Some(gm) = &placement.gm {
            storage.set_gm_level(created.id, gm.level(profile_gm_level(content)?)?)?;
        }
        // The stacks the placement's `trade_offer` events offer, in its bag in event order: a placed player
        // offers an item it holds.
        let mut offered: Vec<Inventory> = Vec::new();
        for timed in &start.server_events {
            if let Event::TradeOffer { from, item, count } = &timed.event
                && *from == placement.id
            {
                match offered
                    .iter_mut()
                    .find(|stack| stack.item.number() == Some(*item))
                {
                    Some(stack) => stack.count = stack.count.saturating_add(*count),
                    None => offered.push(Inventory {
                        slot: u16::try_from(offered.len())?,
                        item: Id::Number(*item),
                        count: *count,
                        durability: None,
                    }),
                }
            }
        }
        let inventory = seed_items(
            storage,
            content,
            player.world,
            placement.equipment.iter(),
            offered.iter(),
        )
        .map_err(|error| format!("placement {:?}: {error}", placement.id))?;
        let bag = area(
            content.tables.get(INVENTORY_AREAS).map(AsRef::as_ref),
            "bag",
            (1, 32),
        )
        .map_or(1, |(bag, _)| bag);
        let goods = offered
            .iter()
            .filter_map(|stack| {
                let held = inventory
                    .iter()
                    .find(|held| held.place.area == bag && held.place.index == stack.slot)?;
                Some(Goods {
                    item: held.item.item,
                    area: held.place.area,
                    index: held.place.index,
                    serial: held.item.serial,
                })
            })
            .collect();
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
        if placement.has_position() {
            state.position = terrain
                .and_then(|terrain| placement.position(terrain, player.state.position, player.state.heading))
                .ok_or_else(|| format!("player {:?} starts outside the terrain", placement.id))?;
            state.heading = placement.heading.map_or(player.state.heading, radians);
        } else {
            // Q-1731: a player with no position stands out of the replay's view, at the zone's start point.
            let start = &content
                .hosted_zones
                .get(&player.state.zone)
                .ok_or("missing replay zone")?
                .data
                .start;
            state.position = start.position;
            state.heading = placement.heading.map_or(start.heading, radians);
        }
        state.level = placement.level.unwrap_or(1);
        state.hp = if placement.dead { 0 } else { u32::MAX };
        state.mp = u32::MAX;
        storage.save_character_state(character.id, &state)?;
        if placement.friend {
            seed_friend(storage, player, &name)?;
        }
        if placement.clan_member {
            let clan = clan
                .ok_or_else(|| format!("placement {:?}.clan_member needs the start's clan", placement.id))?;
            let duty = content.profile.int("clans.join_duty").unwrap_or(2) as u8;
            let now = SystemClock.now_unix_secs();
            join_clan(
                storage,
                clan,
                clan_member(
                    character.id,
                    &name,
                    state.level,
                    character.class,
                    (clan.id, duty),
                    now,
                ),
            )?;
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
        if !placement.clan_member
            && start
                .server_events
                .iter()
                .any(|timed| timed.event.clan_chiefs().any(|id| id == placement.id))
        {
            chiefs = chiefs.saturating_add(1);
            let duty = content.profile.int("clans.chief_duty").unwrap_or(1) as u8;
            let now = SystemClock.now_unix_secs();
            let chief = clan_member(character.id, &name, state.level, character.class, (0, duty), now);
            seed_chief(
                storage,
                content,
                (character.world, character.nation),
                chief,
                format!("Replay Clan {}", chiefs + 1),
            )
            .map_err(|error| format!("placement {:?}: {error}", placement.id))?;
        }
        if placement.online == Some(false) {
            continue;
        }
        seeded.push(SeededBot {
            placement: placement.id.clone(),
            account,
            character: character.id,
            name,
            party: placement.party || (explicit_party == 0 && index < required),
            goods,
        });
    }
    Ok(seeded)
}

/// A placed player an alliance event names as a clan's chief (`alliance_invite`'s `from`, `alliance_join`'s `clan` and
/// placed `main`, `alliance_leave`'s `clan`) leads a clan of its own, of its nation, which the events need: CSS-070
/// takes an alliance invitation from a clan's member with the `alliance` duty to another clan's chief, and both clans'
/// tiers must allow alliances. The clan has the profile's lowest tier that allows them, and its chief alone.
fn seed_chief(
    storage: &SqliteStorage,
    content: &ContentBundle,
    (world, nation): (u16, u8),
    chief: cs_storage::clans::Member,
    name: String,
) -> Result<()> {
    use cs_storage::{
        clans,
        world::{WorldRequest, WorldResponse},
    };
    let tier = alliance_tier(content)?;
    let mut record = clans::Clan::new(nation, name, chief.character, tier, 0, chief.joined);
    record.grade = cs_server::clans::seed_grade(content, &record, 1)?
        .ok_or_else(|| format!("clan tier {tier} has no clan_tiers row"))?;
    let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Create {
        world,
        clan: record,
        chief,
        payment: None,
    })))?;
    if !matches!(reply, WorldResponse::Clan(clans::Response::Created(_))) {
        return Err(format!("clan setup refused: {reply:?}").into());
    }
    Ok(())
}

/// The lowest clan tier whose features include `alliance`; without a `clan_tiers` table, the tier a new clan gets
/// (the server's built-in tier allows alliances).
fn alliance_tier(content: &ContentBundle) -> Result<u8> {
    let Some(tiers) = content.tables.get("clan_tiers") else {
        return Ok(content.profile.int("clans.create_tier").unwrap_or(1) as u8);
    };
    tiers
        .rows()
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            let allows = matches!(row.get("features"), Some(Value::Flags(flags)) if flags.names().any(|name| name == "alliance"));
            allows.then(|| u8::try_from(id).ok()).flatten()
        })
        .min()
        .ok_or_else(|| PrerequisiteMissing("an alliance event needs a clan tier that allows alliances".into()).into())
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
        let member = |character: &cs_storage::Character, clan, duty| {
            clan_member(
                character.id,
                &character.name,
                character.state.level,
                character.class,
                (clan, duty),
                now,
            )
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
        // Q-1726, Q-1728: `type` is the clan's tier; a clan with neither `type` nor `grade` is created as a new clan
        // would be, at `clans.create_tier`. The server's `seed_grade` refuses a tier without a `clan_tiers` row and
        // gives the grade CSS-023 would for the clan's points and its seeded members, which a left-out `grade` takes.
        let tier = clan
            .tier
            .unwrap_or_else(|| profile.int("clans.create_tier").unwrap_or(1) as u8);
        let cloak = clan.cloak.as_ref().map(Cloak::id).transpose()?.unwrap_or(0);
        if cloak != 0
            && content
                .tables
                .get("clan_cloaks")
                .and_then(|table| table.get(u32::from(cloak)))
                .is_none()
        {
            return Err(format!("clan.cloak {cloak} has no clan_cloaks row").into());
        }
        let mut record = clans::Clan::new(player.nation, "Replay Clan".into(), chief.id, tier, 0, now);
        record.points = clan.points;
        record.cloak = cloak;
        let members = 1
            + usize::from(player.id != chief.id)
            + start
                .placements
                .iter()
                .filter(|placement| placement.clan_member)
                .count();
        let graded = cs_server::clans::seed_grade(content, &record, u16::try_from(members)?)?
            .ok_or_else(|| format!("clan.type {tier} has no clan_tiers row"))?;
        record.grade = clan.grade.unwrap_or(graded);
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
            join_clan(storage, &record, member(player, id, member_duty))?;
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

/// Q-1730 (REF-020A): `premium` is recorded state, not seeded: the converted realm gives every player premium
/// (MAP-674), which is what the captures recorded. The replay neither seeds nor refuses it, and notes it.
fn premium_note(start: &Start) -> Option<String> {
    start
        .premium
        .filter(|&premium| premium != 0)
        .map(|premium| format!("premium {premium} is recorded state and is not seeded (Q-1730)"))
}

/// Q-1728, Q-1730: the experience a start's `experience_percent` or an `experience` event's `percent` seeds: the
/// server's experience for the bar's fill (HUD-032), which in `cumulative` mode is never below the level's start.
fn bar_experience(content: &ContentBundle, level: u16, percent: f64) -> Result<u64> {
    Ok(content.experience_at_percent(level, percent).ok_or_else(|| {
        PrerequisiteMissing(format!(
            "experience for {percent} % of level {level} (a levels row)"
        ))
    })?)
}

fn clan_member(
    character: CharId,
    name: &str,
    level: u16,
    class: u16,
    (clan, duty): (u32, u8),
    now: i64,
) -> cs_storage::clans::Member {
    cs_storage::clans::Member {
        character,
        clan,
        name: name.into(),
        level,
        class,
        duty,
        joined: now,
        donated: 0,
        last_online: now,
    }
}

fn join_clan(
    storage: &SqliteStorage,
    clan: &cs_storage::clans::Clan,
    member: cs_storage::clans::Member,
) -> Result<()> {
    use cs_storage::{
        clans,
        world::{WorldRequest, WorldResponse},
    };
    let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Change {
        actor: None,
        change: clans::Change {
            clan: clan.clone(),
            upsert: vec![member],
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
    Ok(())
}

/// Q-1726, Q-1728: the GM level a start's or a placement's `gm = true` gives: the lowest level that turns on both the
/// client's game-master view and its GM controls, the higher of `hud.gm_level` and `controls.gm_level`.
fn profile_gm_level(content: &ContentBundle) -> Result<GmLevel> {
    let profile = &content.profile;
    let level = profile
        .int("hud.gm_level")
        .unwrap_or(2)
        .max(profile.int("controls.gm_level").unwrap_or(1))
        .clamp(1, 3);
    Ok(GmLevel::try_from(u8::try_from(level)?)?)
}

/// The quests a first login starts by itself (`auto_offer = start`).
fn first_login_quests(content: &ContentBundle) -> Vec<u32> {
    content
        .tables
        .get("quests")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            matches!(row.get("auto_offer"), Some(Value::Enum { name, .. }) if name == "start").then_some(id)
        })
        .collect()
}

/// Q-1726: the inn storage's items and coins, through the server's `item_storage` and the storage's
/// `seed_item_storage` (which keeps each slot's index only, so the index is checked against the storage's size here).
fn seed_storage(
    storage: &SqliteStorage,
    content: &ContentBundle,
    start: &Start,
    character: &cs_storage::Character,
) -> Result<()> {
    if start.storage.is_empty() && start.storage_gold.is_none() {
        return Ok(());
    }
    let target = content
        .item_storage(character.world, character.account_id, character.id)
        .ok_or("release has no storage inventory area")?;
    let profile = release_items(content)?;
    let catalog = ItemCatalog::open(profile, &ReleaseProfile(&content.resolver), ItemAudience::Server)?;
    let mut serials = storage.reserve_item_serials(character.world)?;
    let mut slots = Vec::with_capacity(start.storage.len());
    for entry in &start.storage {
        if entry.slot >= target.size {
            return Err(format!(
                "storage slot {} is outside the storage (size {})",
                entry.slot, target.size
            )
            .into());
        }
        let item = item_number(&entry.item)?;
        let mut instance = item_instance(item, entry.count, entry.durability, catalog.resolve(item))?;
        let sequence = serials.next().ok_or("too many items to seed")?;
        instance.serial = (u64::from(character.world) << 48) | sequence;
        slots.push(InventorySlot {
            place: ItemPlace {
                area: target.area,
                index: entry.slot,
            },
            item: instance,
        });
    }
    storage.seed_item_storage(target.owner, &slots, start.storage_gold.unwrap_or_default())?;
    Ok(())
}

/// Q-1735 (REF-020A, FMS-010): the record of the familiar item the character wears in `familiars.slot`, keyed by the
/// serial the item was seeded with, which is where the server looks for it (FMS-020), so a summon has a record. It is
/// the record the server makes for the item's kind (`ContentBundle::familiar_record`: FMS-100's defaults at level 1
/// unless the start's `familiar` gives a level), with the start's name and satiety when it gives them. Without a name
/// the record is named `Familiar<kind ID>` (Q-1740).
fn seed_familiar(
    storage: &SqliteStorage,
    content: &ContentBundle,
    start: &Start,
    character: &cs_storage::Character,
) -> Result<()> {
    let given = start.character.familiar.as_ref();
    let worn = area(
        content.tables.get(INVENTORY_AREAS).map(AsRef::as_ref),
        "worn",
        (0, 1),
    );
    let item = content
        .profile
        .int("familiars.slot")
        .and_then(|slot| u16::try_from(slot).ok())
        .zip(worn)
        .and_then(|(index, (area, _))| {
            character
                .state
                .inventory
                .iter()
                .find(|slot| slot.place == ItemPlace { area, index })
        })
        .map(|slot| &slot.item);
    let Some(item) = item else {
        return worn_familiar_missing(given.is_some());
    };
    let profile = release_items(content)?;
    let catalog = ItemCatalog::open(profile, &ReleaseProfile(&content.resolver), ItemAudience::Server)?;
    let kind = catalog.resolve(item.item).and_then(|row| {
        matches!(
            row.get("familiar"),
            Some(cs_world::items::ItemValue::Enum { name: "familiar", .. })
        )
        .then(|| row.get("familiar_kind")?.as_u32())
        .flatten()
        .and_then(|kind| u16::try_from(kind).ok())
    });
    let Some(kind) = kind else {
        return worn_familiar_missing(given.is_some());
    };
    // Q-1740: without a name the record is `Familiar<kind ID>`, which passes FMS-101's defaults.
    let name = given
        .and_then(|familiar| familiar.name.clone())
        .unwrap_or_else(|| format!("Familiar{kind}"));
    let name = name.as_str();
    let level = given.and_then(|familiar| familiar.level).unwrap_or(1);
    let mut write = content
        .familiar_record(character.id, kind, name, level)
        .ok_or_else(|| {
            format!(
                "the worn familiar {} has no record of kind {kind} at level {level}: the kind is not a familiar \
                 kind of companion_kinds, the level is outside 1 to its level_max, or its template has no NPC row",
                item.item
            )
        })?;
    write.record.serial = item.serial;
    if let Some(satiety) = given.and_then(|familiar| familiar.satiety_hundredths()) {
        write.record.satiety = satiety;
    }
    storage.write_familiar(&write)?;
    Ok(())
}

/// Without a familiar item in `familiars.slot` no record is made, and a start's `familiar` has nothing to set.
fn worn_familiar_missing(given: bool) -> Result<()> {
    if given {
        return Err("session.start.character.familiar needs a familiar item worn in familiars.slot".into());
    }
    Ok(())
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

/// The largest package asset a replay reads. The zone's world and terrain assets are package assets, not profile
/// files, so they take the package's own per-asset limit: `cs_pack_core::Limits`' default `max_asset_size`, 256 MiB,
/// the limit `Content::open` resolves a release with and the one the capture renderer reads textures with. The
/// profile loader's 1 MiB `cs_profile::MAX_FILE_BYTES` is for manifests, value files and rule chunks only.
fn package_asset_limit() -> usize {
    usize::try_from(cs_pack_core::Limits::default().max_asset_size).unwrap_or(usize::MAX)
}

fn terrain(content: &ContentBundle, source: &Content, id: u16) -> Result<cs_world::terrain::Terrain> {
    let zones = content.tables.get("zones").ok_or("release has no zones table")?;
    let row = zones.get(u32::from(id)).ok_or("missing replay zone row")?;
    let Some(Value::Asset(zone)) = row.get("zone") else {
        return Err("replay zone has no world asset".into());
    };
    let limit = package_asset_limit();
    let zone = cs_formats::zone::Zone::from_slice(&source.read(zone, limit)?)?;
    let asset = cs_formats::terrain::read(&source.read(&zone.header.terrain, limit)?)?;
    Ok(cs_world::terrain::Terrain::new(
        asset,
        cs_profile::engine::terrain::TerrainSettings::from_profile(&content.profile),
    )?)
}

/// Q-1733: a nation's ID, given directly or by its name (its text key, or the text in the profile's default language),
/// compared ignoring case, whitespace and ASCII punctuation.
fn nation_id(content: &cs_server::content::ContentBundle, source: &Content, nation: &Nation) -> Option<u8> {
    if let Some(id) = nation.id() {
        return Some(id);
    }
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
        text_matches(source, language, key, |text| nation.names(text))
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
                && text_matches(source, language, tree.label, |text| {
                    text.eq_ignore_ascii_case(name)
                })
        });
    tree_page.map(|tree| tree.page).or_else(|| {
        let row = skills.pages.as_ref()?.iter().find(|row| row.key == name)?;
        u8::try_from(row.id).ok()
    })
}

/// Whether the text `key` names matches: the key itself or its text in `language`.
fn text_matches(source: &Content, language: &str, key: &str, matches: impl Fn(&str) -> bool) -> bool {
    let translated = || {
        let (namespace, _) = key.split_once('.')?;
        let path = strings::asset_path(language, namespace).ok()?;
        let bytes = source.read(&path, strings::MAX_FILE_BYTES).ok()?;
        let text = strings::read(bytes, &path).ok()?;
        text.get(key).map(&matches)
    };
    matches(key) || translated() == Some(true)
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

#[cfg(test)]
#[path = "server/setup_tests.rs"]
mod setup_tests;
