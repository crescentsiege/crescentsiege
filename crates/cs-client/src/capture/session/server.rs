//! Disposable loopback server for a packaged reference run.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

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
    server::{
        CombatTestCommand, CombatTestReply, DropOutcome, ReplayHookError, ReplayHookErrorKind, ReplayLoot,
        Server,
    },
};
use cs_storage::{
    CharId, CharacterState, Clock, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter,
    SqliteStorage, Storage, SystemClock, password,
};
use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile, ItemView};
use rcgen::PublicKeyData as _;
use tracing::dispatcher::{self, DefaultGuard};

use self::clock::ServerRuntime;
use super::{
    Content, Endpoint,
    bots::{Goods, Login, PlayerBot, SeededBot},
    model::Recording,
    setup::{
        self, ClanRole, Cloak, Event, Loot, MoveKind, Placement, PlacementKind, SelectedWindow, TimedEvent,
        ZoneGround,
    },
    start::{Equipment, Id, Inventory, Nation, ServerProfile, Slot, Start, UNSPENT, Zone},
    traffic::{Pump, SYNC_MARK},
    walk::WalkStep,
};

pub(super) struct Embedded {
    server: Arc<Server>,
    /// A replay's server runs on the replay's virtual clock (Q-2023); the smoke run's on real time.
    runtime: Arc<ServerRuntime>,
    _files: tempfile::TempDir,
    pub endpoint: Endpoint,
    pub account_name: String,
    pub character_name: String,
    pub notes: Vec<String>,
    world: u16,
    replay: Option<(cs_storage::CharId, u16)>,
    /// The replay character's own GM level (Q-1726 `gm`), restored after each scoped GM command.
    gm: GmLevel,
    /// The replay zone's ground, where a setup has placements or a party to place (REF-020A, Q-2236).
    zone_ground: Option<ZoneGround>,
    pub players: BTreeMap<String, PlayerBot>,
    /// Q-2312 (REF-020A): the entities of the placed players with no position, whom the replay's client is never
    /// shown.
    pub hidden_players: BTreeSet<EntityId>,
    /// REF-020A: the placed party members' IDs, in the setup's placement order, seeded members last.
    party_members: Vec<String>,
    /// Q-1890 (REF-020A): the placed member that leads the start's party; `None` when the character leads.
    pub party_leader: Option<String>,
    /// Q-1975 (REF-020A): whether the start's party holds the character (`party.character`, default true).
    pub party_character: bool,
    /// Q-1731: the war each `war_open` without `war` opens, by its `server_events` index.
    war_opens: BTreeMap<usize, u16>,
    /// Q-2305: the war timer each `war_timer` sends, by its `server_events` index.
    war_timers: BTreeMap<usize, WarTimer>,
    /// Q-1733: the start's `war`, open before the character entered.
    war: Option<u16>,
    /// REF-020A: the npc and monster placements that are alive, by ID and template, in the setup's order, with the
    /// `item_services` id the server's routing gives the NPC ([`offered_service`]): the NPCs a `quest_menu` opens at, and a
    /// `select_window` of the familiar service (Q-2187).
    npcs: Vec<(String, u32, Option<u16>)>,
    /// Q-2352 (REF-020A): the monster placements, whose `remote_attack` at the character is one fixed blow.
    monsters: BTreeSet<String>,
    /// Q-1905 (REF-020A): the PKG-042 digest of the release the server runs, where the start's `[server]` values made
    /// it a copy of the client's; `None` when the server runs the client's release.
    pub release_hash: Option<[u8; 32]>,
    /// Q-1967: the copy of the release the replay's client mounts, when a replaced constants table is the client's
    /// too (role `both`).
    pub client_release: Option<PathBuf>,
    /// Q-2029 (REF-033): the place [x, z] of the NPC each of the start's `[[npc_pose]]` entries names (a placement's,
    /// or a spawn row's fixed point, Q-2032), in entry order, where the replay's client finds the NPC it pins.
    pub npc_pose_points: Vec<[f32; 2]>,
    /// Q-2032 (Q-1993): the heading, in CS radians, each placement an `[[npc_facing]]` entry faces is spawned at, by
    /// placement ID.
    pub faced_placements: BTreeMap<String, f32>,
    /// Q-2210 (REF-020A): the zone object each `object` placement names, by placement ID: the start zone's placed
    /// object with its `service` and `nation` nearest the character's start ([`object_placements`]).
    pub objects: BTreeMap<String, ZoneObject>,
    /// Q-2157 (REF-030): the client's settings and cache folders of the realm, under the server's own files, holding
    /// the start's `[[symbol_files]]` in `symbols/`; `None` when the start lists none.
    pub client_folders: Option<cs_platform::paths::RealmPaths>,
}

/// Setup a smoke server's storage takes before the server starts: the storage, the content it serves, the world and
/// the accounts' password hash.
pub(super) type Seed<'a> =
    &'a dyn Fn(&SqliteStorage, &ContentBundle, u16, &password::EncodedPasswordHash) -> Result<()>;

impl Embedded {
    /// Starts the replay server for `recording`; `reference` is the reference repository's root, which the setup's
    /// paths (a clan `symbol`, Q-1806; a `[[symbol_files]]` `from`, Q-2157) name files from.
    pub fn start(recording: &Recording, source: &Content, release: &Path, reference: &Path) -> Result<Self> {
        Self::open(Some((recording, reference)), source, release, &[], None)
    }

    pub fn start_smoke(source: &Content, release: &Path, accounts: &[String]) -> Result<Self> {
        Self::open(None, source, release, accounts, None)
    }

    /// The smoke server with `seed` run on its storage after the accounts are created and before the server starts,
    /// for setup the running server would not take later (TST-056: a clan, which the server loads at start).
    pub fn start_smoke_seeded(
        source: &Content,
        release: &Path,
        accounts: &[String],
        setup: Seed<'_>,
    ) -> Result<Self> {
        Self::open(None, source, release, accounts, Some(setup))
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
        replay: Option<(&Recording, &Path)>,
        source: &Content,
        release: &Path,
        accounts: &[String],
        setup: Option<Seed<'_>>,
    ) -> Result<Self> {
        let recording = replay.map(|(recording, _)| recording);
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
                    ..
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
        // Q-2157 (REF-030): the start's `[[symbol_files]]` are written to the client's symbols folder before it starts.
        let client_folders = match (start, replay) {
            (Some(start), Some((_, reference))) if !start.symbol_files.is_empty() => {
                Some(super::symbol_files::stage(
                    &start.symbol_files,
                    reference,
                    realm,
                    &files.path().join("client"),
                )?)
            }
            _ => None,
        };
        let (account, _, world) = start.map_or((None, None, None), |start| start.login());
        let random = ring::rand::generate::<[u8; 8]>(&ring::rand::SystemRandom::new())
            .map_err(|_| "cannot generate a session identity")?
            .expose();
        let random = u64::from_ne_bytes(random);
        let account_name = account.map_or_else(|| format!("Run{:09x}", random >> 28), str::to_owned);
        let world = world.unwrap_or(1);
        let mut config = replay_config(world, recording.is_some())?;
        // Q-1802 (REF-020A): the report names the seed the replay's server ran with.
        let seed_note = config
            .worlds
            .iter()
            .find_map(|entry| entry.simulation_seed)
            .map(|seed| format!("embedded server world.simulation_seed = {seed} (Q-1802)"));
        config.content.realm = realm.parse()?;
        config.content.path = release.canonicalize()?;
        config.storage.path = files.path().join("capture.sqlite");
        config.storage.busy_timeout = Duration::from_secs(10);
        config.tls.cert_path = cert;
        config.tls.key_file = key;
        // Q-2023 (REF-030): a replay's server keeps the replay's virtual clock; the smoke run's keeps real time.
        let runtime = if recording.is_some() {
            ServerRuntime::virtual_clock()?
        } else {
            let mut runtime = tokio::runtime::Builder::new_multi_thread();
            runtime.worker_threads(2).enable_all();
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
            ServerRuntime::real(runtime.build()?)
        };
        let runtime = Arc::new(runtime);
        let mut content = content::load_content(&config.content)?;
        // Q-1905 (REF-020A): the start's `[server]` values replace the release's in the profile the server loads,
        // through a copy of the release that holds them; the seeding below reads that profile too.
        let mut release_hash = None;
        let mut client_release = None;
        let mut profile_notes = Vec::new();
        // Q-1993 (REF-030): the start's `[[npc_facing]]` headings replace the matching spawns' random draws through
        // the same copy, whose start zone server file holds them.
        let server = start
            .and_then(|start| start.server.as_ref())
            .filter(|server| !server.values.is_empty());
        // Q-2032: an entry of either may name an NPC the start places, which stands on the start zone's ground.
        let pin_ground = start
            .filter(|start| super::facing::names_placements(start))
            .map(|start| zone_ground(&content, source, zone_id(&content, &start.character.zone)?))
            .transpose()?;
        let facings = start
            .map(|start| super::facing::npc_facings(&content, start, pin_ground.as_ref()))
            .transpose()?
            .flatten();
        // Q-2029 (REF-033): each of the start's `[[npc_pose]]` entries names one NPC of the start zone, as a facing
        // does; the pose itself is the client's.
        let poses = start
            .map(|start| super::pose::npc_poses(&content, start, pin_ground.as_ref()))
            .transpose()?
            .flatten();
        drop(pin_ground);
        // Q-2032: a faced placement's NPC is spawned at its heading; only faced spawn rows need the copy.
        let faced_placements = facings
            .as_ref()
            .map(|facings| facings.placements.clone())
            .unwrap_or_default();
        let (facings, facing_notes) = match facings {
            Some(facings) if facings.rows.is_empty() => (None, facings.notes),
            facings => (facings, Vec::new()),
        };
        // Q-2002 (REF-035): the start's `quests_held` offer nothing by themselves and run no scripts of their own in
        // the same copy.
        let held = start
            .map(|start| super::held::quests_held(&content, start))
            .transpose()?
            .flatten();
        // Q-2064, Q-2066 (REF-035): a shared-setup recording's server reports nation 2 as the realm's last war winner
        // in `CharacterList`; the replay's server starts with that `war.start_last_winner` through the same copy.
        let last_winner = shared_last_winner(recording.is_some_and(|recording| recording.shared), server);
        // Q-2355, Q-2644 (REF-020A, TST-050): the server of a replay whose recording begins in the world (a played
        // start, a recorded session's) begins without the protection on entry.
        let protection = world_start_protection(
            &content,
            recording.is_some_and(Recording::begins_in_world),
            server,
        );
        // Q-2388 (TST-050): and with the played defaults the release does not give yet.
        let played_values = played_defaults(
            &content,
            recording.is_some_and(|recording| recording.played),
            server,
        );
        if server.is_some()
            || facings.is_some()
            || held.is_some()
            || last_winner.is_some()
            || protection.is_some()
            || !played_values.is_empty()
        {
            let copy = server_profile(
                &content,
                (
                    server,
                    facings.as_ref(),
                    held.as_ref(),
                    last_winner,
                    protection.as_ref(),
                    &played_values,
                ),
                release,
                &files.path().join("release"),
                &config.content.limits,
            )?;
            config.content.path = copy.release;
            let loaded = content::load_content(&config.content)?;
            check_server_profile(&content.profile, &loaded.profile, &copy.values)?;
            check_constants(&loaded, &copy.constants)?;
            if let Some(facings) = &facings {
                super::facing::check(&loaded, facings)?;
            }
            if let Some(held) = &held {
                super::held::check(&loaded, held)?;
            }
            content = loaded;
            release_hash = Some(*copy.hash.as_bytes());
            if copy.client {
                client_release = Some(config.content.path.clone());
            }
            profile_notes = copy.notes;
        }
        if let Some(start) = start {
            // Q-1793: a strip style the release does not name is refused before the replay logs in.
            entry_strip_items(&content.profile, &start.strip)?;
            // Q-1828: a `quest_menu` text or portrait the release lacks too.
            quest_menu_ids(&content, source, &start.server_events)?;
            // Q-2304: and a `notice_top` kind the profile does not define.
            notice_kinds(&content.profile, &start.server_events)?;
            // Q-1940: and a placement `service` the release has no service of.
            for placement in &start.placements {
                placement_service(&content, placement)?;
            }
        }
        // Q-2210: each `object` placement names its zone object before the replay logs in; none is a missing
        // prerequisite.
        let (objects, object_notes) = start
            .map(|start| object_placements(&content, source, start))
            .transpose()?
            .unwrap_or_default();
        // Q-1965, Q-1966: and a `nation_tax` or `castle_tax` entry the release has no nation, castle or rate for.
        let taxes = start
            .map(|start| super::tax::check(&content, source, start))
            .transpose()?
            .unwrap_or_default();
        let war_opens = start
            .map(|start| war_opens(&content, &start.server_events))
            .transpose()?
            .unwrap_or_default();
        let war = start
            .map(|start| start_war(&content, start))
            .transpose()?
            .flatten();
        // Q-2309: each `war_timer`'s timer, before the replay logs in.
        let war_timers = start
            .map(|start| war_timers(&content, start))
            .transpose()?
            .unwrap_or_default();
        let clock = Arc::new(SystemClock);
        let storage = SqliteStorage::open(
            &config.storage.path,
            config.storage_config(content.retention_config()),
            clock.clone(),
        )?;
        // REF-030 (Q-1980): the start's `character.name`, checked as the server's character creation checks a name.
        let character_name = replay_character_name(
            &CreationNames::new(&content, &storage),
            start.and_then(|start| start.character.name.as_deref()),
            random,
        )?;
        let hash = password::hash(&secret, &config.login.password_hash)?;
        let (npc_pose_points, pose_notes) =
            poses.map_or_else(Default::default, |rows| (rows.points, rows.notes));
        let mut notes: Vec<String> = seed_note
            .into_iter()
            .chain(profile_notes)
            .chain(facing_notes)
            .chain(pose_notes)
            .chain(object_notes)
            .chain(start.and_then(premium_note))
            .collect();
        for account in accounts {
            storage.create_account(account, &hash)?;
        }
        // REF-030 (Q-1987): the start's `rank_mark`, which the running server takes as the character's tag mark.
        let mut rank_mark = None;
        // Q-2645 (REF-020A): the start zone's spawn rows the start's `clear_spawns` clear.
        let mut cleared_rows = Vec::new();
        let (replay, zone_ground, seeded, gm) = if let Some((recording, reference)) = replay {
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
            let clan = seed_social(
                &storage,
                &content,
                (recording, reference),
                &character,
                clock.now_unix_secs(),
            )?;
            let zone = character.state.zone;
            let (rows, note) = cleared_spawns(&content, zone, start)?;
            cleared_rows = rows;
            notes.extend(note);
            let needs_ground =
                !start.placements.is_empty() || start.party.as_ref().is_some_and(|party| party.size > 1);
            let ground = needs_ground
                .then(|| zone_ground(&content, source, zone))
                .transpose()?;
            let mut kings = Kings::default();
            if start.character.king == Some(true) || start.king == Some(true) {
                kings.add(character.nation, "character.king".into(), character.id)?;
            }
            let seeded = seed_players(
                &storage,
                &content,
                recording,
                source,
                &character,
                (&hash, ground.as_ref(), clan.as_ref()),
                (&mut notes, &mut kings),
            )?;
            seed_nations(
                &storage,
                &content,
                character.world,
                (&kings, &taxes.nations),
                clock.now_unix_secs(),
            )?;
            // Q-1966: the castles' town rates, whoever owns them.
            super::tax::seed_castles(&storage, character.world, &taxes)?;
            notes.extend(taxes.notes);
            if let Some(mark) = start.character.rank_mark {
                rank_mark = Some(super::rankings::seed(
                    &storage,
                    &content,
                    &character,
                    clan.as_ref(),
                    mark,
                    clock.now_unix_secs(),
                )?);
            }
            // Q-1897, Q-1899: last, so the copies' names avoid every name seeded before them.
            seed_sealed(
                &storage,
                &content,
                start,
                &character,
                clock.now_unix_secs(),
                &mut notes,
            )?;
            (Some((character.id, zone)), ground, seeded, gm)
        } else {
            if let Some(setup) = setup {
                setup(&storage, &content, world, &hash)?;
            }
            (None, None, Vec::new(), GmLevel::Player)
        };
        drop(storage);
        drop(content);
        // Q-1890 (REF-020A): the party's leader invites the other members, so they accept its invitations; the
        // character leads unless the start's `party.leader` names a placed member.
        let party_members: Vec<String> = seeded
            .iter()
            .filter(|seed| seed.party)
            .map(|seed| seed.placement.clone())
            .collect();
        let party_leader = start
            .and_then(|start| start.party.as_ref()?.leader())
            .map(str::to_owned);
        let party_character = start
            .and_then(|start| start.party.as_ref())
            .is_none_or(setup::Party::character);
        let inviter = match &party_leader {
            Some(id) => Some(
                seeded
                    .iter()
                    .find(|seed| seed.party && seed.placement == *id)
                    .map(|seed| seed.character)
                    .ok_or_else(|| {
                        format!("party.leader {id:?} is not a placed party member in the world (Q-1890)")
                    })?,
            ),
            None => replay.map(|(character, _)| character),
        };
        replay_limits(&mut config.limits, accounts.len().saturating_add(seeded.len()));
        // The server starts at its clock's time 0, whatever its start-up takes in real time.
        let server = Arc::new(runtime.block_on_held(Server::start(config))?);
        // #255 (Q-2643): the placed players' traffic with the server, which the clock settles with the server's work.
        let placed_traffic = Arc::new(std::sync::atomic::AtomicU64::new(0));
        if runtime.is_virtual() {
            runtime.set_barrier(
                server_barrier(Arc::clone(&server)),
                server_activity(Arc::clone(&server), Arc::clone(&placed_traffic)),
            );
        }
        // Q-1770 (REF-020A): the replay's server offers the premium store unless the start gives `mall = false`,
        // whatever the package's own `mall.enabled`; set before anyone enters. The smoke server keeps the package's.
        if let Some(start) = start
            && !server.set_mall_enabled_for_test(start.mall_enabled())
        {
            let _ = stop(&runtime, server);
            return Err("embedded server has no running world to set mall.enabled on".into());
        }
        // Q-1824 (REF-020A): the start's `mail_capacity` is the character's mailbox capacity, before it logs in.
        if let (Some(start), Some((character, _))) = (start, replay)
            && let Some(capacity) = start.mail_capacity
            && let Err(error) = server.set_mail_capacity_for_test(world, character, Some(capacity))
        {
            let _ = stop(&runtime, server);
            return Err(format!("mail_capacity {capacity}: {error}").into());
        }
        // REF-030 (Q-1035, Q-1987): the start's `rank_mark` is the character's tag mark from its entry on, with no
        // place in a ranking list (CSS-090): the ranking's next computation sets it as the server's own.
        if let (Some(seeded), Some((character, _))) = (rank_mark, replay)
            && let Err(error) = server
                .clans(world)
                .ok_or_else(|| "the embedded server has no clan service".to_owned())
                .and_then(|clans| clans.seed_rank_mark_for_test(character, seeded.ranking, seeded.mark))
        {
            let _ = stop(&runtime, server);
            return Err(format!("session.start.character.rank_mark {}: {error}", seeded.mark).into());
        }
        // Q-1733: the start's war opens before anyone enters, so the server sends its state on entry and admits the
        // character to the zones it holds.
        if let Some(war) = war
            && let Err(error) = runtime.block_on(open_war(&server, world, war))
        {
            let _ = stop(&runtime, server);
            return Err(error);
        }
        // Q-2645 (REF-020A): the cleared rows' monsters are removed before anyone enters, so no client is shown them.
        if let Some((_, zone)) = replay
            && !cleared_rows.is_empty()
            && let Err(error) = runtime.block_on(server.clear_zone_spawns_for_test(world, zone, cleared_rows))
        {
            let _ = stop(&runtime, server);
            return Err(hook_refusal("session.start.clear_spawns", &error, "no such zone spawn").into());
        }
        // Q-1801 (REF-020A): a quest the start gives as `none` counts as already offered for the replay's login, so
        // the entry does not offer it automatically (NQS-051) and it keeps having no record.
        if let (Some(start), Some((character, _))) = (start, replay) {
            let none = start
                .character
                .quests
                .iter()
                .filter(|quest| quest.state.is_none());
            if let Err(error) =
                server.offer_on_next_login_for_test(world, character, none.map(|quest| quest.id))
            {
                let _ = stop(&runtime, server);
                return Err(format!("embedded server refused the start's none quests: {error}").into());
            }
        }
        // Q-2212, Q-2224 (REF-030): a start that is no first session replays a character that has seen the entry's
        // story scene, so the replay's login runs its own triggers (`on_login`, the automatic quest offer or start)
        // without their `story_scene`; later scenes and logins are the server's as usual.
        if let (Some(start), Some((character, _))) = (start, replay)
            && skips_login_story_scenes(start)
            && let Err(error) = server.skip_login_story_scenes_for_test(world, character)
        {
            let _ = stop(&runtime, server);
            return Err(format!("embedded server refused to skip the login's story scenes: {error}").into());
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
                inviter: inviter.ok_or("missing replay character")?,
                traffic: placed_traffic,
            };
            let logged_in: Result<_> = runtime.block_on(async {
                let mut players = BTreeMap::new();
                for seed in seeded {
                    let id = seed.placement.clone();
                    // Q-1906: a placement's hp_fraction and mp_fraction are set as its player enters.
                    let bars = start
                        .and_then(|start| start.placements.iter().find(|placement| placement.id == id))
                        .and_then(Placement::fractions)
                        .map(|fractions| (fractions, server.storage()));
                    let bot = login
                        .enter_with_bars(seed, bars)
                        .await
                        .map_err(|error| format!("bot {id:?}: {error}"))?;
                    players.insert(id, bot);
                }
                Ok(players)
            });
            match logged_in {
                Ok(players) => players,
                Err(error) => {
                    let _ = stop(&runtime, server);
                    return Err(error);
                }
            }
        };
        if let (Some(start), Some((_, zone))) = (start, replay)
            && let Err(error) = runtime.block_on(check_zone_spawns(&server, world, zone, &start.placements))
        {
            let _ = stop(&runtime, server);
            return Err(error);
        }
        // Q-2312 (REF-020A): a player with no position stands out of the replay's view, wherever the character
        // stands; the replay's link keeps it from the client.
        let hidden_players = start
            .into_iter()
            .flat_map(|start| &start.placements)
            .filter(|placement| placement.kind == PlacementKind::Player && !placement.has_position())
            .filter_map(|placement| players.get(&placement.id).map(|bot| bot.enter.entity))
            .collect();
        let monsters = start
            .into_iter()
            .flat_map(|start| &start.placements)
            .filter(|placement| placement.kind == PlacementKind::Monster)
            .map(|placement| placement.id.clone())
            .collect();
        let npcs = start
            .into_iter()
            .flat_map(|start| &start.placements)
            .filter(|placement| placement.kind != PlacementKind::Player && !placement.dead)
            .filter_map(|placement| {
                Some((
                    placement.id.clone(),
                    placement.template?,
                    offered_service(server.content(), placement),
                ))
            })
            .collect();
        Ok(Self {
            server,
            runtime,
            _files: files,
            world,
            replay,
            gm,
            zone_ground,
            players,
            hidden_players,
            party_members,
            party_leader,
            party_character,
            war_opens,
            war_timers,
            war,
            npcs,
            monsters,
            account_name,
            character_name,
            notes,
            release_hash,
            client_release,
            npc_pose_points,
            faced_placements,
            objects,
            client_folders,
            endpoint: Endpoint {
                host: addr.ip().to_string(),
                port: addr.port(),
                realm: Some(realm.clone()),
                password: Some(secret),
                pin: Some(pin),
            },
        })
    }

    /// Q-2023 (REF-030): the replay server's virtual clock, for the replay's client to run before each of its steps;
    /// `None` for the smoke run's server, on real time.
    pub fn pump(&self) -> Option<Rc<dyn Pump>> {
        self.runtime.is_virtual().then(|| {
            Rc::new(ReplayClock {
                runtime: Arc::clone(&self.runtime),
                server: Arc::clone(&self.server),
                character: self.replay.map(|(character, _)| character),
                marks: Cell::new(0),
            }) as Rc<dyn Pump>
        })
    }

    /// REF-033 (Q-1888): whether this server sends a start in `zone` home at login ([`released_home`]); the start's
    /// `war` is the only war open before the character enters.
    pub fn releases_home(&self, zone: u16) -> bool {
        released_home(&self.content().profile, zone, self.war)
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
    /// (`spawn_npc_typed_for_test`, or `adopt_zone_npc_typed_for_test` for the zone's own spawn), and its `feature`
    /// then gives it that routing feature (Q-1819, `set_npc_feature_for_test`); a `dead`
    /// placement is a corpse to be: the NPC is held and stays alive until [`Self::kill_corpse`] (Q-1764). Q-1761: a
    /// `monster` placement is always held, so it does not attack on its own; only the events (`remote_attack`,
    /// `die`) drive its fight. Q-2645: a placement with a `walk` is held too, and [`Self::walk_step`] moves it; so is
    /// one with `moves` (Q-2681).
    pub fn spawn(&self, placement: &Placement, origin: [f32; 3], heading: f32) -> Result<Placed> {
        if is_zone_spawn(placement) {
            self.runtime.block_on(self.bind_zone_spawn(placement))
        } else {
            self.spawn_new(placement, origin, heading)
        }
    }

    /// Q-2645 (REF-020A): the steps the replay's server sends for `placement`'s `walk` ([`super::walk::steps`]) from
    /// where `placed` stands, one each `npc.step_time` seconds of the server's profile, each at ZON-044's ground height
    /// with `origin`'s y (the start's) as the reference height, as the placement itself stands (Q-2236). Q-2681: for
    /// `moves`, one step per row at its own time, point and speed ([`super::walk::move_steps`]), on the same ground.
    /// Empty without a walk or moves.
    pub fn walk(&self, placement: &Placement, origin: [f32; 3], placed: &Placed) -> Result<Vec<WalkStep>> {
        if let Some(rows) = placement.move_rows()? {
            let ground = self
                .zone_ground
                .as_ref()
                .ok_or("the replay zone has no ground for moves (Q-2681)")?;
            return super::walk::move_steps(&placement.id, &rows, |at| ground.height(at, origin[1]));
        }
        let Some(points) = placement.walk_points()? else {
            return Ok(Vec::new());
        };
        let ground = self
            .zone_ground
            .as_ref()
            .ok_or("the replay zone has no ground for a walk (Q-2645)")?;
        let step_time = self
            .content()
            .profile
            .float("npc.step_time")
            .ok_or("the server profile has no npc.step_time for a walk (Q-2645)")?;
        let [x, _, z] = placed.position;
        super::walk::steps(&placement.id, [x, z], &points, step_time, |at| {
            ground.height(at, origin[1])
        })
    }

    /// Q-2645 (REF-020A): sends the walk step `step` of the placed NPC `placed` as the NPC's own steps are sent
    /// (`npc_step_for_test`): a move at the step's speed that faces the way it goes, in the walk mode below the
    /// client's `entities.run_threshold` and the run mode from it, so the walk or run clip follows from the speed, and
    /// the stop mode on the step after which it stands. False when the NPC is no longer alive: its death ends the walk.
    /// Q-2681: a `moves` row is sent the same way, the stop mode for its speed 0.
    pub fn walk_step(&self, placed: &mut Placed, step: &WalkStep) -> Result<bool> {
        let zone = self.replay.ok_or("missing replay zone")?.1;
        let run_threshold =
            cs_profile::engine::entities::EntitySettings::from_profile(&self.content().profile).run_threshold;
        let mode = if step.stop {
            cs_proto::MoveMode::Stop
        } else if step.speed < run_threshold {
            cs_proto::MoveMode::Walk
        } else {
            cs_proto::MoveMode::Run
        };
        let sent = self.runtime.block_on(
            self.server
                .npc_step_for_test(self.world, zone, placed.id, step.to, step.speed, mode),
        );
        match sent {
            Ok(()) => {
                let [from_x, _, from_z] = placed.position;
                let [x, _, z] = step.to;
                if (x, z) != (from_x, from_z) {
                    placed.heading = (x - from_x).atan2(z - from_z);
                }
                placed.position = step.to;
                Ok(true)
            }
            Err(error) if error.kind() == ReplayHookErrorKind::NoEntity => Ok(false),
            Err(error) => {
                Err(hook_refusal("the walk step", &error, "the NPC is not alive in the replay zone").into())
            }
        }
    }

    /// REF-020A (Q-1764): kills the `dead` placement `id`, held alive since setup, with no killer. The replay never
    /// releases it, so its corpse stays and it does not respawn. Returns the note for a corpse the character, at
    /// `character` (its zone and position, None when it is not in the world), cannot see (Q-1749): one beyond its
    /// view range or outside its zone. None means the replay waits for the corpse.
    pub fn kill_corpse(
        &self,
        id: &str,
        corpse: &Placed,
        character: Option<(u16, [f32; 3])>,
    ) -> Result<Option<String>> {
        let zone = self.replay.ok_or("missing replay zone")?.1;
        self.runtime
            .block_on(self.server.kill_npc_for_test(self.world, zone, corpse.id, None))
            .map_err(|error| {
                format!(
                    "placement {id:?}: {}",
                    hook_refusal("the corpse", &error, "the NPC is not alive in the replay zone")
                )
            })?;
        Ok(match character {
            Some((at, position)) if at == zone => self.corpse_out_of_view(id, position, corpse),
            _ => Some(corpse_unseen(id)),
        })
    }

    fn spawn_new(&self, placement: &Placement, origin: [f32; 3], heading: f32) -> Result<Placed> {
        let (position, heading) = self
            .zone_ground
            .as_ref()
            .and_then(|ground| placed_at(placement, ground, origin, heading))
            .ok_or("placement is outside the replay zone terrain")?;
        // Q-2032 (Q-1993): a placement an `[[npc_facing]]` entry faces stands where it is placed, at the entry's
        // heading.
        let heading = self
            .faced_placements
            .get(&placement.id)
            .copied()
            .unwrap_or(heading);
        let template = placement.template.ok_or("NPC placement needs template")?;
        let zone = self.replay.ok_or("missing replay zone")?.1;
        // A corpse is held, so its corpse stays. Q-1761: a placed monster is held, so it never attacks on its own (a
        // held NPC runs no AI: no search, pursuit or reaction to a strike); the events drive any fight. TST-050: so is
        // a `peaceful` one, which takes hits and never strikes back. Q-2645: and a walking monster or npc, which has
        // no AI of its own: only its walk moves it. Q-2681: so is one with `moves`.
        let hold = placement.hold
            || placement.follows_path()
            || placement.peaceful
            || placement.dead
            || placement.kind == PlacementKind::Monster;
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
        self.runtime.block_on(self.set_feature(placement, zone, id))?;
        self.runtime.block_on(self.set_service(placement, zone, id))?;
        self.runtime.block_on(self.set_hp_and_loot(placement, zone, id))?;
        Ok(Placed {
            id,
            position,
            heading,
            seq: 0,
        })
    }

    /// REF-020A (Q-2054): gives the placed NPC `id` its placement's `hp_fraction` (`set_npc_hp_fraction_for_test`) and,
    /// for a monster, its `loot` (`set_npc_loot_for_test`). Full HP and the table's roll are the spawn's own, so they
    /// call nothing.
    async fn set_hp_and_loot(&self, placement: &Placement, zone: u16, id: EntityId) -> Result<()> {
        if let Some(fraction) = placement.npc_hp_fraction().filter(|&fraction| fraction != 1.0) {
            self.server
                .set_npc_hp_fraction_for_test(self.world, zone, id, fraction)
                .await
                .map_err(|error| {
                    let what = format!("placement {:?}: the hp_fraction {fraction}", placement.id);
                    hook_refusal(&what, &error, "the NPC is not alive in the replay zone")
                })?;
        }
        if let Some(loot) = placement.loot.filter(|&loot| loot != Loot::Table) {
            let replay = match loot {
                Loot::Table => ReplayLoot::Table,
                Loot::None => ReplayLoot::None,
                Loot::Chest => ReplayLoot::Chest,
            };
            self.server
                .set_npc_loot_for_test(self.world, zone, id, replay)
                .await
                .map_err(|error| {
                    let what = format!("placement {:?}: the loot {:?}", placement.id, loot.name());
                    hook_refusal(&what, &error, "the NPC is not alive in the replay zone")
                })?;
        }
        Ok(())
    }

    /// REF-020A (Q-1819): gives the placed NPC `id` its placement's `feature`, after its `type`'s routing
    /// (`set_npc_feature_for_test`). The server uses it only while no template of the release has that type.
    async fn set_feature(&self, placement: &Placement, zone: u16, id: EntityId) -> Result<()> {
        let Some(feature) = placement.routing_feature()? else {
            return Ok(());
        };
        self.server
            .set_npc_feature_for_test(self.world, zone, id, feature)
            .await
            .map_err(|error| {
                let what = format!(
                    "placement {:?}: the feature {:?}",
                    placement.id,
                    placement.feature.as_deref().unwrap_or_default()
                );
                hook_refusal(&what, &error, "the NPC is not alive in the replay zone").into()
            })
    }

    /// REF-020A (Q-1940): gives the placed NPC `id` its placement's `service`, the release's `item_services` row of
    /// that key, after its `type`'s routing (`set_npc_service_for_test`). The server uses it only while no template
    /// of the release has that type.
    async fn set_service(&self, placement: &Placement, zone: u16, id: EntityId) -> Result<()> {
        let Some(service) = placement_service(self.content(), placement)? else {
            return Ok(());
        };
        self.server
            .set_npc_service_for_test(self.world, zone, id, service)
            .await
            .map_err(|error| {
                let what = format!(
                    "placement {:?}: the service {:?}",
                    placement.id,
                    placement.service.as_deref().unwrap_or_default()
                );
                hook_refusal(&what, &error, "the NPC is not alive in the replay zone").into()
            })
    }

    /// Q-1731: an npc with a template and no position is the zone's own spawn of it, at its own place: the
    /// placement binds to that NPC, so events and entity clicks reach it, and nothing new is spawned. The server
    /// adopts the NPC as a held replay NPC, so the NPC remotes drive it; it keeps its own heading unless the
    /// placement gives one, and without `hold` it is released to its own behaviour, as a replay spawn without
    /// `hold` is. REF-020A (Q-1749): a placement's `type` is given to the adopted NPC, which its viewers get again
    /// with that type, and then its `feature` (Q-1819).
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
        self.set_feature(placement, zone, id).await?;
        self.set_service(placement, zone, id).await?;
        self.set_hp_and_loot(placement, zone, id).await?;
        let heading = match placement.heading {
            Some(degrees) => {
                let heading = radians(degrees);
                self.server.npc_turn_for_test(world, zone, id, heading).await?;
                heading
            }
            None => own,
        };
        // A corpse stays held (`kill_corpse`), and so does a walking NPC (Q-2645) or one with moves (Q-2681).
        if !placement.hold && !placement.dead && !placement.follows_path() {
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
        (!self.in_view(character, corpse.position)).then(|| corpse_unseen(id))
    }

    fn ground(&self, x: f32, z: f32) -> Result<[f32; 3]> {
        let height = self
            .zone_ground
            .as_ref()
            .and_then(|ground| ground.terrain().height_at([x, z].into()))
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

    /// Q-1735 (REF-020A): the start's `strip` as WAR-112's entry `StripItems { set }` ([`entry_strip_items`]). A
    /// `clear` before it removes the release's own entry items, so the strip holds the start's items only.
    pub fn send_entry_strip(&self, entries: &[super::start::StripEntry]) -> Result<()> {
        let items = entry_strip_items(&self.content().profile, entries)?;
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
                ..
            } if !setup::is_own(victim)
                && !self.players.contains_key(victim)
                && placed.contains_key(victim) =>
            {
                self.kill_npc(victim, killer.as_deref(), lookup(victim)?).await?;
            }
            // Q-2343: a placed monster leaves the world without a death.
            Event::Despawn { entity } => {
                let what = format!("despawn of {entity:?}");
                server
                    .despawn_npc_for_test(world, zone, lookup(entity)?)
                    .await
                    .map_err(|error| {
                        hook_refusal(&what, &error, "the monster is not alive in the replay zone")
                    })?;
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
            Event::QuestMenu {
                greeting, npc, text, ..
            } => {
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
                    .quest_menu_for_test(world, player_zone, player, *greeting, at, text.clone())
                    .await
                    .map_err(|error| {
                        hook_refusal(
                            &what,
                            &error,
                            "the character or the NPC is not alive in the character's zone",
                        )
                    })?;
            }
            // Q-2305: a kept HP is the link's to hold from the client (`traffic::KeptHp`); the death is the same.
            Event::Die { killer, entity, .. } => {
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
                if !server.content().hosted_zones.contains_key(&zone) {
                    return Err("missing replay destination zone".into());
                }
                match position {
                    Some(position) => {
                        server
                            .place_character_for_test(
                                player,
                                zone,
                                *position,
                                facing.map_or(heading, radians),
                            )
                            .await?;
                    }
                    // REF-030: without a position it lands where the zone's own arrival rule puts the character's
                    // nation, facing the arrival's heading unless the event gives one.
                    None => {
                        server
                            .arrive_character_for_test(player, zone, facing.map(radians))
                            .await?;
                    }
                }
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
                if self.monsters.contains(entity) {
                    // Q-2352: a monster's one blow at the character, which always lands and takes `MONSTER_BLOW_HP`.
                    server
                        .npc_blow_for_test(world, zone, lookup(entity)?, target, setup::MONSTER_BLOW_HP)
                        .await?;
                } else if let Some(bot) = self.players.get(entity) {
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
            // Q-2187: the familiar service, the fortune and the form chooser through the server's own openings.
            Event::SelectWindow { .. } => match event.selected_window() {
                Some(SelectedWindow::FamiliarService) => {
                    self.familiar_service(player, placed, (zone, player_zone)).await?;
                }
                Some(SelectedWindow::Fortune) => {
                    let what = "select_window kind 16 (the fortune)";
                    server
                        .open_fortune_for_test(world, player_zone, player)
                        .await
                        .map_err(|error| opening_refusal(what, &error))?;
                }
                Some(SelectedWindow::FormChoice(skill)) => {
                    let what = format!("select_window disguise (magic {skill})");
                    server
                        .form_choice_for_test(world, player_zone, player, skill)
                        .await
                        .map_err(|error| opening_refusal(&what, &error))?;
                }
                _ => self.send_item_extra_window(event, player).await?,
            },
            Event::ShowIcon { .. } => self.send_item_extra_window(event, player).await?,
            // Q-2575 (WAR-011): the server's own opening of the war, with the setup's `minutes` as its `max_minutes`:
            // its state, `opened` notice and timer reach the character as the server sends them.
            Event::WarOpen { war, minutes } => {
                let war = event_war(
                    &server.content().profile,
                    player_zone,
                    war.or_else(|| self.war_opens.get(&index).copied()),
                    self.war,
                )?;
                server
                    .open_war_for_test(world, war, *minutes)
                    .await
                    .map_err(|error| format!("war_open: the server did not open war {war}: {error}"))?;
            }
            event => {
                let sender = match event {
                    Event::NoticeTop { from: Some(from), .. } => self.sender(from),
                    _ => None,
                };
                self.replay_war_state(event, player_zone)?;
                let opened = Opened {
                    timer: self.war_timers.get(&index).copied(),
                };
                let message = presentation(
                    event,
                    &server.content().profile,
                    player_zone,
                    (sender, opened, self.war),
                )?;
                if !server.send_to_character_for_test(player, message).await {
                    return Err("the server refused the timed replay message".into());
                }
            }
        }
        Ok(None)
    }

    /// Sends the character the message of [`Self::item_extra_window`].
    async fn send_item_extra_window(&self, event: &Event, player: cs_storage::CharId) -> Result<()> {
        let message = self.item_extra_window(event)?;
        if !self.server.send_to_character_for_test(player, message).await {
            return Err(format!("the server refused {}'s message", event.name()).into());
        }
        Ok(())
    }

    /// REF-020A: the item-extra window a `select_window` or `show_icon` opens (specs/2K) where it keeps no server
    /// state, as the server's own openings send it. `select_window` kind 11 is the preview at its first tab with no
    /// NPC (MAP-854, IXC-020: `Zone::feature_open`'s message); `show_icon` is the server's showcase of the item
    /// (IXS-020, IXC-030, as the GM `showcase` command sends it): no durability, so the client shows the item's
    /// maximum, the profile's `showcase.delay`, and no text, so the item's name. An item the release lacks is refused
    /// as that command refuses it. A kind with no window mapping is a missing feature; the windows whose session the
    /// server holds open through its hooks instead (Q-2187).
    fn item_extra_window(&self, event: &Event) -> Result<ServerMessage> {
        use cs_proto::{FeatureOpen, FeatureWindow, ItemShowcase};
        match event {
            Event::SelectWindow { .. } if event.selected_window() == Some(SelectedWindow::Preview) => {
                Ok(ServerMessage::FeatureOpen(FeatureOpen {
                    window: FeatureWindow::Preview,
                    npc: None,
                    arg: 0,
                }))
            }
            Event::ShowIcon { item } => {
                let content = self.content();
                let catalog = ItemCatalog::open(
                    release_items(content)?,
                    &ReleaseProfile(&content.resolver),
                    ItemAudience::Server,
                )?;
                if catalog.resolve(*item).is_none() {
                    return Err(format!("show_icon names item {item}, which the release lacks").into());
                }
                Ok(ServerMessage::ItemShowcase(ItemShowcase {
                    item: *item,
                    durability: None,
                    delay: content.profile.float("showcase.delay").unwrap_or_default() as f32,
                    text: None,
                }))
            }
            event => Err(PrerequisiteMissing(
                event
                    .missing_feature()
                    .unwrap_or_else(|| format!("{} opens no item-extra window", event.name())),
            )
            .into()),
        }
    }

    /// Q-2187 (REF-020A, MAP-755): a `select_window` of kind 9 opens the release's `familiar` service through the
    /// server's own opening of a service at an NPC (`open_service_anywhere_for_test`: alive, not trading, a live NPC,
    /// then `ServiceOpen` and the service window; no range check, as the recorded select message opens the window
    /// wherever the character stands), at the first live npc placement whose routing gives it that
    /// service ([`offered_service`]), else the zone's own spawn of the lowest template whose `service` it is, as a `quest_menu` finds its NPC
    /// ([`Self::quest_npc`]). A release without the service, or a zone with no such NPC, is a missing prerequisite.
    async fn familiar_service(
        &self,
        player: cs_storage::CharId,
        placed: &BTreeMap<String, Placed>,
        (start, current): (u16, u16),
    ) -> Result<()> {
        const WHAT: &str = "select_window kind 9 (the familiar service, MAP-755)";
        let content = self.content();
        let service = service_id(content, FAMILIAR_SERVICE).ok_or_else(|| {
            PrerequisiteMissing(format!("{WHAT}: the release has no {FAMILIAR_SERVICE:?} service"))
        })?;
        let mut npc = None;
        if start == current {
            for (id, _, _) in self
                .npcs
                .iter()
                .filter(|(_, _, offered)| *offered == Some(service))
            {
                if let Some(placed) = placed.get(id)
                    && npc_alive(&self.server, self.world, current, placed.id).await
                {
                    npc = Some(placed.id);
                    break;
                }
            }
        }
        if npc.is_none() {
            for template in service_templates(content, service) {
                if let Some((id, _)) = zone_spawn(&self.server, self.world, current, template).await {
                    npc = Some(id);
                    break;
                }
            }
        }
        let npc = npc.ok_or_else(|| {
            PrerequisiteMissing(format!(
                "{WHAT}: no live NPC offering the {FAMILIAR_SERVICE:?} service is placed or spawned in the \
                 character's zone"
            ))
        })?;
        match self
            .server
            .open_service_anywhere_for_test(self.world, current, player, npc, service)
            .await
        {
            cs_proto::ItemCode::Ok => Ok(()),
            code => Err(format!("{WHAT}: the server refused the service at NPC {npc} ({code:?})").into()),
        }
    }

    /// Q-1926 (REF-020A): `warmap_flags`, `warmap_score` and `warmap_flag_change` also set the server's war state for
    /// the event's war, so its answers to later requests (the world map's own `WarInfoRequest`) carry the same owners
    /// and score. The event's own message is still sent; other events change nothing here.
    fn replay_war_state(&self, event: &Event, zone: u16) -> Result<()> {
        let war = |id: Option<u16>| event_war(&self.content().profile, zone, id, self.war);
        match event {
            Event::WarmapFlags { war: id, owners } => self.server.set_replay_war_state_for_test(
                self.world,
                war(*id)?,
                Some((0..=u8::MAX).zip(owners.iter().copied()).collect()),
                None,
            )?,
            Event::WarmapScore {
                war: id,
                nation1,
                nation2,
            } => self.server.set_replay_war_state_for_test(
                self.world,
                war(*id)?,
                None,
                Some(BTreeMap::from([(1, *nation1), (2, *nation2)])),
            )?,
            Event::WarmapFlagChange { war: id, flag, owner } => {
                self.server
                    .set_replay_war_owner_for_test(self.world, war(*id)?, *flag, *owner)?;
            }
            _ => {}
        }
        Ok(())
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

    /// REF-020A (Q-1890, Q-1894): the placed members the start party's leader invites, in the setup's placement
    /// order, seeded members last: every member when the character leads, the others after the character when a
    /// placed member does.
    pub fn party_invitees(&self) -> Vec<&PlayerBot> {
        self.party_members
            .iter()
            .filter(|id| self.party_leader.as_ref() != Some(*id))
            .filter_map(|id| self.players.get(id))
            .collect()
    }

    /// Q-1890 (REF-020A): the placed members the start party's leader invites after the character, in the setup's
    /// placement order, seeded members last; empty when the character leads.
    pub fn led_party_invitees(&self) -> Vec<&PlayerBot> {
        if self.party_leader.is_none() {
            return Vec::new();
        }
        self.party_invitees()
    }

    /// Q-1890 (REF-020A): the placed member leading the start's party invites the character called `name` (the
    /// replay's character or another placed member) with its client's `PartyInvite` (NQS-061); returns the leader,
    /// to which the server sends its refusals.
    pub fn leader_invite(&self, name: &str) -> Result<&PlayerBot> {
        let leader = self
            .party_leader
            .as_deref()
            .ok_or("the character leads the start's party")?;
        let bot = self.bot(leader)?;
        bot.send(cs_proto::ClientMessage::PartyInvite(cs_proto::PartyInvite {
            name: name.to_owned(),
        }))?;
        Ok(bot)
    }

    /// Q-1975 (REF-020A): forms a start party without the character (`party.character = false`): its placed leader
    /// invites the other placed members in the setup's placement order, and each accepts, as it accepts the leader's
    /// invitations. The character is in no party, so its client is told nothing. The placed players' party messages
    /// are not watched, so once all are invited the leader invites each member again: the server refuses a player in
    /// a party as `Busy` (NQS-061), or every invitation as `Full` once the party has no room, which confirms the join.
    /// NQS-061 ignores the same name again within 3 s, so each member's second invitation waits that long.
    pub fn form_placed_party(&self, pacing: &mut InvitePacing) -> Result<()> {
        const SAME_NAME: Duration = Duration::from_millis(3100);
        let invitees = self.led_party_invitees();
        let Some(leader) = self.party_leader.as_deref() else {
            return Err("the character leads the start's party".into());
        };
        let leader = self.bot(leader)?;
        let mut invited = Vec::new();
        for bot in &invitees {
            pacing.wait()?;
            self.leader_invite(&bot.name)?;
            invited.push(self.runtime.now());
        }
        let refused = leader.refusals();
        if !refused.is_empty() {
            return Err(format!(
                "the start party's leader was refused while forming the party: {}",
                refused.join("; ")
            )
            .into());
        }
        for (bot, at) in invitees.iter().zip(invited) {
            // On the server's clock: virtual for a replay (Q-2023).
            self.runtime
                .advance_by((at + SAME_NAME).saturating_sub(self.runtime.now()))?;
            pacing.wait()?;
            let request = cs_proto::ClientMessage::PartyInvite(cs_proto::PartyInvite {
                name: bot.name.clone(),
            });
            let code = self
                .runtime
                .block_on(async {
                    leader.drain().await;
                    leader
                        .request(request, |message| match message {
                            ServerMessage::PartyRefused(refused) => Some(Ok(refused.code)),
                            _ => None,
                        })
                        .await
                })
                .map_err(|error| format!("{:?} did not join the start's party: {error}", bot.name))?;
            if !matches!(code, cs_proto::PartyCode::Busy | cs_proto::PartyCode::Full) {
                return Err(format!("{:?} did not join the start's party: {code:?}", bot.name).into());
            }
        }
        // The confirming invitations' refusals are expected.
        leader.refusals();
        Ok(())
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
            clock: Arc::clone(&self.runtime),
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
            for (id, _, _) in self.npcs.iter().filter(|(_, of, _)| *of == template) {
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
        stop(&self.runtime, self.server)
    }
}

/// Shuts the server down on its runtime. On the replay's virtual clock the clock then runs freely, as a paused Tokio
/// clock does, so the shutdown's own waits end (Q-2023).
fn stop(runtime: &ServerRuntime, server: Arc<Server>) -> Result<()> {
    runtime.clear_barrier();
    let server =
        Arc::try_unwrap(server).map_err(|_| "the embedded server is still in use by the replay's client")?;
    runtime.release();
    runtime.block_on_held(server.shutdown())?;
    Ok(())
}

/// Q-2023: the server's work outside its runtime that its virtual clock waits for before it moves on: the password
/// hashing of a login, and every request submitted to the storage thread, answered, with no write waiting for a retry
/// (a write put back after a busy database waits out a delay in real time). The wait submits nothing of its own, so
/// the storage's submitted count ([`server_activity`]) moves only with the server's own work (#255).
fn server_barrier(server: Arc<Server>) -> clock::Barrier {
    const WAIT: Duration = Duration::from_secs(30);
    Box::new(move || {
        let deadline = std::time::Instant::now() + WAIT;
        while server.password_jobs_for_test() > 0 {
            if std::time::Instant::now() >= deadline {
                return Err("the embedded server's password hashing did not finish".into());
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        while !server.storage().is_idle() {
            if std::time::Instant::now() >= deadline {
                return Err("the embedded server's storage work did not finish".into());
            }
            std::thread::sleep(Duration::from_micros(20));
        }
        Ok(())
    })
}

/// #255 (Q-2023, Q-2643): the reading of the server's work its virtual clock compares between settling passes: the
/// storage requests submitted so far, the messages the placed players' connections have taken or sent so far
/// (`placed`, [`Login::traffic`]) and the password hashing jobs pending.
fn server_activity(server: Arc<Server>, placed: Arc<std::sync::atomic::AtomicU64>) -> clock::Activity {
    Box::new(move || clock::Outside {
        storage: server.storage().submitted(),
        placed: placed.load(std::sync::atomic::Ordering::SeqCst),
        pending_jobs: server.password_jobs_for_test(),
    })
}

/// Q-2023 (REF-030): the replay server's virtual clock as the replay's client runs it ([`Pump`]).
struct ReplayClock {
    runtime: Arc<ServerRuntime>,
    server: Arc<Server>,
    character: Option<CharId>,
    marks: Cell<u64>,
}

impl Pump for ReplayClock {
    fn settle(&self) -> Result<()> {
        self.runtime.settle()
    }

    fn advance_to(&self, front: Duration) -> Result<()> {
        self.runtime.advance_to(front)
    }

    fn stall(&self) -> Result<()> {
        self.runtime.advance_by(clock::QUANTUM)
    }

    fn now(&self) -> Duration {
        self.runtime.now()
    }

    fn mark(&self) -> Option<String> {
        let character = self.character?;
        let mark = self.marks.get() + 1;
        self.marks.set(mark);
        let line = format!("{SYNC_MARK}{mark}");
        let message = ServerMessage::NoticeLines(cs_proto::NoticeLines {
            lines: vec![line.clone()],
        });
        self.runtime
            .block_on_held(self.server.send_to_character_for_test(character, message))
            .then_some(line)
    }
}

/// Spaces the replay's own party invitations by the server's `party.invite_interval` (NQS-061).
pub(super) struct InvitePacing {
    interval: Duration,
    /// When the last invitation went out, on the server's clock.
    last: Option<Duration>,
    /// The server's clock: the replay's virtual clock (Q-2023), which the wait runs on instead of sleeping.
    clock: Arc<ServerRuntime>,
}

impl InvitePacing {
    /// Waits until the next invitation is due, and counts it as sent.
    pub fn wait(&mut self) -> Result<()> {
        if let Some(last) = self.last {
            self.clock
                .advance_by((last + self.interval).saturating_sub(self.clock.now()))?;
        }
        self.last = Some(self.clock.now());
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
    /// The replay character's level and experience as the client last received them.
    pub progress: (u16, u64),
    pub heading: f32,
    pub own: EntityId,
    pub tick: u32,
    pub placed: &'a mut BTreeMap<String, Placed>,
    /// The event's index in `server_events`.
    pub index: usize,
}

/// Q-1735 (REF-020A): a start's `strip` entries as WAR-112's entry items, built as the server builds its
/// `strip_file` items: one item per entry, keyed `notice.<n>` in order, with the literal title as its label and the
/// literal text as its body. Q-1793: an entry's `style` names a `wkc.strip.styles` entry (default `notice`, or the
/// first style when the list has none), and its `order` is WKC-050's. Q-1796: without `order` an entry takes 0; the
/// entries are server items, so at equal order they stack above NQP-050's quest notices, and among themselves by
/// arrival, which is list order.
fn entry_strip_items(
    profile: &cs_profile::Profile,
    entries: &[super::start::StripEntry],
) -> Result<Vec<cs_proto::StripItem>> {
    let styles = profile.list("wkc.strip.styles").unwrap_or_default();
    let style_index = |name: &str| {
        styles
            .iter()
            .position(|value| matches!(value, cs_profile::ProfileValue::Str(style) if style == name))
            .and_then(|index| u8::try_from(index).ok())
    };
    let notice = style_index("notice").unwrap_or_default();
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let style = match &entry.style {
                Some(name) => style_index(name).ok_or_else(|| {
                    format!(
                        "session.start.strip item {}: style {name:?} is not a wkc.strip.styles name (Q-1793)",
                        index + 1
                    )
                })?,
                None => notice,
            };
            Ok(cs_proto::StripItem {
                key: format!("notice.{}", index + 1),
                style,
                order: entry.order.unwrap_or(0),
                label: cs_proto::Text::Literal(entry.title.clone()),
                text: cs_proto::Text::Literal(entry.text.clone()),
                minutes: None,
            })
        })
        .collect()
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

/// REF-020A: where a new npc or monster placement stands on `ground`, and its heading: its `ground`, `ahead` or
/// `within` position from the character at `origin` facing `heading` (radians), or along the placement's own
/// `heading` where it gives one, which it then faces; at ZON-044's ground height with `origin`'s height as the
/// reference height (Q-2236). None off the terrain.
pub(super) fn placed_at(
    placement: &Placement,
    ground: &ZoneGround,
    origin: [f32; 3],
    heading: f32,
) -> Option<([f32; 3], f32)> {
    let heading = placement.heading.map_or(heading, radians);
    Some((placement.position(ground, origin, heading)?, heading))
}

/// Q-1733: the war of an event in `zone` that names `id`, else the start's war (`started`) where it holds the zone,
/// else the profile's war for the zone, else the start's war.
fn event_war(profile: &cs_profile::Profile, zone: u16, id: Option<u16>, started: Option<u16>) -> Result<u16> {
    let holds_zone = |war: u16| profile_wars(profile).any(|row| row.id == war && row.zones.contains(&zone));
    id.or(started.filter(|&war| holds_zone(war)))
        .or_else(|| crate::m12::war_status::Status::default().war_for_zone(profile, zone))
        .or(started)
        .ok_or_else(|| format!("no profile war for replay zone {zone}").into())
}

/// The notice a `logos_shout` server event sends (Q-2209, HUD-138): the profile's `show = "ticker"` kind, the first by
/// name when there are several (`hud.notices` reads its kinds in name order), else the literal `logos_shout`, as
/// `notice_top` falls back to `top`, so a profile without a ticker shows the shout as an unknown kind would be shown.
/// The replay's server composes the whole line, `<name> : <text>`, or the text alone without a sender, and sends no
/// `from`: the ticker draws the line as sent, and a `from` would have a `named` kind add the name a second time.
/// A line over `Notice.literal`'s bound was refused when the setup loaded (Q-2222); it is refused here too, for an
/// event that reaches the replay another way, and never cut.
fn shout_notice(profile: &cs_profile::Profile, from: Option<&str>, text: &str) -> Result<(String, String)> {
    use cs_profile::engine::hud::{self, NoticeShow};
    use setup::NOTICE_LITERAL_MAX;
    let kind = hud::notices(profile)
        .into_iter()
        .find(|(_, kind)| kind.show == NoticeShow::Ticker)
        .map_or_else(|| "logos_shout".into(), |(name, _)| name);
    let line = setup::shout_line(from, text);
    if line.len() > NOTICE_LITERAL_MAX {
        return Err(format!(
            "logos_shout line is {} bytes, over the notice's {NOTICE_LITERAL_MAX}",
            line.len()
        )
        .into());
    }
    Ok((kind, line))
}

/// The message a presentation event sends. `sender` is a `notice_top` sender's name; `opened` the timer a `war_timer`
/// sends (Q-2305); `started` the start's `war` (Q-1733). A `war_open` sends none: the server's own opening sends
/// its messages (Q-2575).
fn presentation(
    event: &Event,
    profile: &cs_profile::Profile,
    zone: u16,
    (sender, opened, started): (Option<String>, Opened, Option<u16>),
) -> Result<ServerMessage> {
    use cs_proto::*;
    let war_id = |id: Option<u16>| event_war(profile, zone, id, started);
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
        // Q-2304: the text whole, as the setup gives it, in the setup's kind, else an unnamed top kind; the sender
        // travels with the notice.
        Event::NoticeTop { text, kind, .. } => {
            notice(notice_top_kind(profile, kind.as_deref())?, text, sender)
        }
        Event::LogosShout { from, text } => {
            let (kind, line) = shout_notice(profile, from.as_deref(), text)?;
            notice(kind, &line, None)
        }
        Event::Whisper { from, text } => ServerMessage::ChatReceive(ChatReceive {
            channel: ChatChannel::Whisper,
            from: from.clone(),
            text: text.clone(),
            from_id: None,
            sender: None,
            to: None,
        }),
        // Q-2305: the war's WKC-020 timer slot alone, as the war's own opening sends it (WAR-001 `timer`); no war
        // opens, on the client or the server.
        Event::WarTimer { seconds, .. } => {
            let timer = opened.timer.ok_or("war_timer has no war timer resolved")?;
            ServerMessage::Timer(Timer {
                slot: timer.slot,
                kind: timer.kind,
                seconds: Some(*seconds),
                value: None,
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

/// REF-020A (Q-1749): the note for the `dead` placement `id` whose corpse the character cannot see.
fn corpse_unseen(id: &str) -> String {
    format!(
        "placement {id:?}: its corpse lies beyond the character's view range, so the replay does not wait for it"
    )
}

/// The npc or monster placement `id` names, if any.
fn npc_placement<'a>(placements: &'a [Placement], id: &str) -> Option<&'a Placement> {
    placements.iter().find(|placement| {
        placement.id == id && matches!(placement.kind, PlacementKind::Npc | PlacementKind::Monster)
    })
}

/// Q-2210 (REF-020A): the zone object an `object` placement names: its ZON-101 `[[object]]` `event_id` and
/// `position`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ZoneObject {
    pub event_id: u32,
    pub position: [f32; 3],
}

/// Q-2210 (REF-020A): the object of `objects` (a zone server file's `[[object]]` entries) with `service` and `nation`
/// nearest `start` (the character's start position), by distance on the ground (x and z), ties to the lower
/// `event_id`; `None` when no object has both.
pub(super) fn nearest_object(
    objects: &[cs_formats::zone_server::Object],
    service: cs_formats::zone_server::ObjectService,
    nation: u8,
    [x, _, z]: [f32; 3],
) -> Option<ZoneObject> {
    let distance = |object: &cs_formats::zone_server::Object| {
        let [ox, _, oz] = object.position;
        (ox - x).hypot(oz - z)
    };
    objects
        .iter()
        .filter(|object| object.service == service && object.nation == nation)
        .min_by(|a, b| {
            distance(a)
                .total_cmp(&distance(b))
                .then(a.event_id.cmp(&b.event_id))
        })
        .map(|object| ZoneObject {
            event_id: object.event_id,
            position: object.position,
        })
}

/// Q-2210 (REF-020A): the zone object each of `start`'s `object` placements names ([`nearest_object`] in the start
/// zone's server file, from `character.position`), by placement ID, with a note naming each. A placement whose
/// service and nation no object of the zone has is a missing prerequisite naming them; a nation name the release has
/// no nation of is a setup error.
fn object_placements(
    content: &ContentBundle,
    source: &Content,
    start: &Start,
) -> Result<(BTreeMap<String, ZoneObject>, Vec<String>)> {
    let mut objects = BTreeMap::new();
    let mut notes = Vec::new();
    let placements = start
        .placements
        .iter()
        .filter(|placement| placement.kind == PlacementKind::Object);
    for placement in placements {
        let id = &placement.id;
        let service = placement
            .object_service()
            .ok_or_else(|| format!("object placement {id:?} needs a zone object service (Q-2210)"))?;
        let service_name = placement.service.as_deref().unwrap_or_default();
        let nation = match &placement.nation {
            None => 0,
            Some(nation) => nation_id(content, source, nation).ok_or_else(|| {
                format!("object placement {id:?}: the release has no nation {nation} (Q-2210)")
            })?,
        };
        let zone = zone_id(content, &start.character.zone)?;
        let hosted = content.hosted_zones.get(&zone).ok_or_else(|| {
            format!("object placement {id:?}: the replay zone {zone} is not hosted (Q-2210)")
        })?;
        let Some(object) = nearest_object(&hosted.data.objects, service, nation, start.character.position)
        else {
            return Err(PrerequisiteMissing(format!(
                "object placement {id:?}: zone {zone} has no placed object with service {service_name:?} and \
                 nation {nation} (Q-2210)"
            ))
            .into());
        };
        let [x, y, z] = object.position;
        notes.push(format!(
            "object placement {id:?}: zone {zone}'s {service_name} object of nation {nation} nearest the \
             character's start is event id {} at [{x}, {y}, {z}]; its steps act where CS draws that object's shape, \
             with no selecting click (Q-2210)",
            object.event_id
        ));
        objects.insert(id.clone(), object);
    }
    Ok((objects, notes))
}

/// Q-2645 (REF-020A): the rows of the start zone `zone`'s spawn list that `start`'s `clear_spawns` clear
/// ([`super::clear_spawns::cleared_rows`]): monster rows whose area, widened by the profile's `wander.max_from_home`
/// for a wandering row, touches a circle; with the setup note naming them. None without circles.
fn cleared_spawns(content: &ContentBundle, zone: u16, start: &Start) -> Result<(Vec<usize>, Option<String>)> {
    let circles = start.clear_circles()?;
    if circles.is_empty() {
        return Ok((Vec::new(), None));
    }
    let hosted = content
        .hosted_zones
        .get(&zone)
        .ok_or("session.start.clear_spawns: the replay's server does not host the start zone (Q-2645)")?;
    let [x, _, z] = hosted.data.start.position;
    let wander = content.profile.float("wander.max_from_home").unwrap_or(0.0) as f32;
    let is_monster = |template| {
        content
            .server_data
            .npc(template)
            .is_some_and(|npc| npc.template.kind == cs_server::data::NpcKind::Monster)
    };
    let rows = super::clear_spawns::cleared_rows(&hosted.data.spawns, [x, z], wander, is_monster, &circles);
    let note = if rows.is_empty() {
        format!("clear_spawns: no monster spawn row of zone {zone} reaches a circle (Q-2645)")
    } else {
        format!(
            "clear_spawns: zone {zone}'s monster spawn rows {} create nothing for the capture (Q-2645)",
            rows.iter()
                .map(|row| (row + 1).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok((rows, Some(note)))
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

/// A `war.definitions` entry of the profile, as far as a `war_open` and a `war_timer` read it.
struct ProfileWar {
    id: u16,
    nation: bool,
    zones: Vec<u16>,
    /// WAR-001's `timer`: the WKC-020 slot and kind that show the time left.
    timer: Option<WarTimer>,
}

/// Q-2305: a war's timer (WAR-001 `timer`), the `Timer` slot and `timer_kinds` kind that show its time left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WarTimer {
    pub slot: u8,
    pub kind: u16,
}

/// What [`presentation`] sends for an event beyond its fields: the timer a `war_timer` sends (Q-2305).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Opened {
    pub timer: Option<WarTimer>,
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
            let timer = match fields.get("timer") {
                Some(V::Record(timer)) => match (timer.get("slot"), timer.get("kind")) {
                    (slot, Some(V::Int(kind))) => Some(WarTimer {
                        // The profile's timer slot defaults to 0.
                        slot: match slot {
                            Some(V::Int(slot)) => u8::try_from(*slot).ok()?,
                            _ => 0,
                        },
                        kind: u16::try_from(*kind).ok()?,
                    }),
                    _ => None,
                },
                _ => None,
            };
            Some(ProfileWar {
                id: u16::try_from(*id).ok()?,
                // The profile's war kind defaults to a nation war.
                nation: fields
                    .get("kind")
                    .is_none_or(|kind| *kind == V::Str("nation".into())),
                zones,
                timer,
            })
        })
}

/// REF-033 (Q-1888, WAR-020 to WAR-022): whether the server sends a character entering the world in `zone` home before
/// `EnterWorld`: `zone` is a war zone of the profile and no war holding it is open (`open` is the war open at entry).
/// A game master's level does not keep it there, as the entry check admits one only while a war is open. The server's
/// own rule is private to it, so the replay reads the same war definitions.
pub(super) fn released_home(profile: &cs_profile::Profile, zone: u16, open: Option<u16>) -> bool {
    let mut holders = profile_wars(profile)
        .filter(|war| war.zones.contains(&zone))
        .peekable();
    holders.peek().is_some() && !holders.any(|war| open == Some(war.id))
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

/// Q-2309 (REF-020A): the timer each `war_timer` sends, by its `server_events` index: the WAR-001 `timer` of the war
/// it names with `war`, else of the profile's only war that has a timer, wherever the character stands. A named war
/// that is no profile war or has no timer, and without `war` a profile with no timed war or more than one, are refused
/// before the replay logs in.
fn war_timers(content: &ContentBundle, start: &Start) -> Result<BTreeMap<usize, WarTimer>> {
    let wars: Vec<_> = profile_wars(&content.profile).collect();
    let mut timers = BTreeMap::new();
    for (index, timed) in start.server_events.iter().enumerate() {
        let Event::WarTimer { war, .. } = &timed.event else {
            continue;
        };
        let what = format!("server_events entry {} at t={}: war_timer", index + 1, timed.t);
        let timer = match war {
            Some(war) => wars
                .iter()
                .find(|row| row.id == *war)
                .ok_or_else(|| format!("{what}: war {war} is no war of the profile (Q-2309)"))?
                .timer
                .ok_or_else(|| {
                    format!("{what}: profile war {war} has no timer (WAR-001) to send (Q-2309)")
                })?,
            None => {
                let mut timed_wars = wars
                    .iter()
                    .filter_map(|row| row.timer.map(|timer| (row.id, timer)));
                match (timed_wars.next(), timed_wars.next()) {
                    (Some((_, timer)), None) => timer,
                    (None, _) => {
                        return Err(
                            format!("{what}: no war of the profile has a timer (WAR-001) (Q-2309)").into(),
                        );
                    }
                    (Some((first, _)), Some((second, _))) => {
                        return Err(format!(
                            "{what}: profile wars {first} and {second} both have a timer; name one with war (Q-2309)"
                        )
                        .into());
                    }
                }
            }
        };
        timers.insert(index, timer);
    }
    Ok(timers)
}

/// Q-2304 (REF-020A): the notice kind a `notice_top` is sent as: its `kind`, which must be a notice kind of
/// `profile` (`hud.notices`), else the profile's first unnamed `show = "top"` kind, else the literal `top`.
fn notice_top_kind(profile: &cs_profile::Profile, kind: Option<&str>) -> Result<String> {
    use cs_profile::engine::hud::{self, NoticeShow};
    let kinds = hud::notices(profile);
    match kind {
        Some(kind) if kinds.iter().any(|(name, _)| name == kind) => Ok(kind.to_owned()),
        Some(kind) => {
            Err(format!("notice_top.kind {kind:?} is no notice kind of the profile (Q-2304)").into())
        }
        None => Ok(kinds
            .into_iter()
            .find(|(_, definition)| definition.show == NoticeShow::Top && !definition.named)
            .map_or_else(|| "top".into(), |(kind, _)| kind)),
    }
}

/// Q-2304 (REF-020A): a `notice_top` whose `kind` the profile does not define is a setup error, refused before the
/// replay logs in, naming the entry and the key.
fn notice_kinds(profile: &cs_profile::Profile, events: &[TimedEvent]) -> Result<()> {
    for (index, timed) in events.iter().enumerate() {
        if let Event::NoticeTop { kind, .. } = &timed.event {
            notice_top_kind(profile, kind.as_deref())
                .map_err(|error| format!("server_events entry {} at t={}: {error}", index + 1, timed.t))?;
        }
    }
    Ok(())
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
    seed_stats(content, c, zone, &mut state)?;
    let listed = |id: &u32| c.quests.iter().any(|quest| quest.id == *id);
    if c.first_session != Some(true) {
        // Q-1726: a character past its first session has had the quests a first login starts. Q-1734: a quest the
        // start lists keeps the listed state, so only the unlisted ones are done; Q-1800: one listed as `none` has no
        // record at all.
        // Q-2002 (REF-035): a held quest is not one of them (Q-2228 seeds it below).
        for id in first_login_quests(content, &start.quests_held)
            .into_iter()
            .filter(|id| !listed(id))
        {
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
    // Q-2228 (REF-035): in a start that is no first session, a held quest the start does not list is seeded active at
    // its first step, started and never complete, as the rig's character has it (so NQP-051's intro sees a record of
    // it); one the start lists keeps that state. Q-2229: a first-session start seeds no record of it, as the rig's new
    // character has none; its intro plays and the replay closes it (Q-2136).
    let seeds_held = c.first_session != Some(true);
    for &id in start.quests_held.iter().filter(|id| seeds_held && !listed(id)) {
        state.events.quests.insert(
            id,
            cs_storage::QuestRecord {
                status: cs_storage::QuestStatus::Active,
                step: 1,
                variant: 0,
                counters: [0; 4],
                completions: 0,
                started_at: None,
                completed_at: None,
            },
        );
    }
    for quest in c.quests.iter().filter(|quest| !quest.state.is_none()) {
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
    // Q-1934 (REF): with the quests and the bag seeded, the server's quest readiness runs once, as an inventory change
    // would, so an `auto_ready` step whose needs the seeded bag meets starts `ready`.
    Server::run_quest_readiness_for_test(content, &mut state);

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

/// Q-1897, Q-1899 (REF-020A `[[sealed]]`): gives each listed bag slot's `char_seal.sealed_items` item a seal record
/// before entry, so the server's seal lookup answers with it. For each slot the replay creates a copy of the
/// start character on its account, in the lowest free character slot and under another name (a sealed character
/// keeps its name reserved): the same nation, race, class, appearance, level, stats and worn items (new serials), at
/// the start's zone and position. It then seals the copy into the item through the store's seal write, the commit the
/// server's seal path makes ([`Storage::commit_item_seal`]): the holder's unchanged holdings, an item log `seal`
/// entry and the seal change, which moves the copy off the account into the item. The copy's name is the start's
/// name with a number from 2 added (shortened to fit), or `Sealed` and the number, the first the release's name rules
/// accept that no character holds.
fn seed_sealed(
    storage: &SqliteStorage,
    content: &ContentBundle,
    start: &Start,
    player: &cs_storage::Character,
    now: i64,
    notes: &mut Vec<String>,
) -> Result<()> {
    use cs_storage::{
        ItemHoldings, ItemLogEntry, ItemLogKind, ItemParty, ItemTransfer,
        seals::{Action, Change},
    };

    if start.sealed.is_empty() {
        return Ok(());
    }
    let c = &start.character;
    let account = player.account_id.ok_or("replay character has no account")?;
    let world = player.world;
    let profile = &content.profile;
    let sealed_items: std::collections::BTreeSet<u32> = profile
        .list("char_seal.sealed_items")
        .into_iter()
        .flatten()
        .filter_map(|value| match value {
            cs_profile::ProfileValue::Int(id) => u32::try_from(*id).ok(),
            _ => None,
        })
        .collect();
    let (bag, _) = area(
        content.tables.get(INVENTORY_AREAS).map(AsRef::as_ref),
        "bag",
        (1, 32),
    )
    .ok_or("release has no bag inventory area")?;
    let slots = cs_profile::engine::front::character_slots(profile);
    let names = CreationNames::new(content, storage);
    for entry in &start.sealed {
        let holder = storage
            .load_character(player.id)?
            .ok_or("replay character is missing from the store")?;
        let held = holder
            .state
            .inventory
            .iter()
            .find(|held| held.place.area == bag && held.place.index == entry.slot)
            .ok_or_else(|| {
                format!(
                    "session.start.sealed slot {} holds no item in the bag (Q-1897)",
                    entry.slot
                )
            })?
            .item
            .clone();
        if !sealed_items.contains(&held.item) {
            return Err(format!(
                "session.start.sealed slot {} holds item {}, which is not a char_seal.sealed_items item (Q-1897)",
                entry.slot, held.item
            )
            .into());
        }
        let taken: Vec<u8> = storage
            .list_characters(account, world)?
            .iter()
            .map(|summary| summary.slot)
            .collect();
        let slot = (0..slots).find(|slot| !taken.contains(slot)).ok_or_else(|| {
            format!(
                "session.start.sealed slot {}: the character's account has no free character slot for its sealed \
                 copy (characters.slots = {slots}) (Q-1899)",
                entry.slot
            )
        })?;
        let worn = seed_items(
            storage,
            content,
            world,
            start.equipment.iter().chain(&c.equipment),
            std::iter::empty(),
        )?;
        let mut copy = None;
        'names: for number in 2..100_u32 {
            for name in [
                sealed_name(&player.name, number, names.max_bytes),
                format!("Sealed{number}"),
            ] {
                let Ok(name) = names.check(&name) else { continue };
                match storage.create_character(&NewCharacter {
                    account_id: account,
                    world,
                    slot,
                    name,
                    nation: player.nation,
                    race: player.race,
                    class: player.class,
                    appearance: player.appearance.clone(),
                    state: CharacterState {
                        zone: player.state.zone,
                        inventory: worn.clone().into(),
                        ..Default::default()
                    },
                }) {
                    Ok(created) => {
                        copy = Some(created);
                        break 'names;
                    }
                    Err(error) if error.is_character_name_unavailable() => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let copy = copy.ok_or_else(|| {
            format!(
                "session.start.sealed slot {}: no name for the sealed copy fits the release's name rules (Q-1899)",
                entry.slot
            )
        })?;
        let mut state = copy.state.clone();
        state.position = player.state.position;
        state.heading = player.state.heading;
        state.level = player.state.level;
        state.hp = player.state.hp;
        state.mp = player.state.mp;
        seed_stats(content, c, player.state.zone, &mut state)?;
        storage.save_character_state(copy.id, &state)?;
        let transfer = ItemTransfer {
            characters: vec![(
                holder.id,
                ItemHoldings {
                    slots: holder.state.inventory.to_vec(),
                    money: holder.state.money,
                    revision: holder.state.item_revision,
                },
            )],
            storage: None,
            log: vec![ItemLogEntry {
                time: now,
                kind: ItemLogKind::Seal,
                item: Some(held.clone()),
                related_serial: None,
                from: Some(ItemParty::Character {
                    id: copy.id,
                    name: copy.name.clone(),
                }),
                to: Some(ItemParty::Character {
                    id: holder.id,
                    name: holder.name.clone(),
                }),
                zone: holder.state.zone,
                money: 0,
            }],
            quests: Default::default(),
        };
        storage
            .commit_item_seal(
                &transfer,
                &Change {
                    account,
                    world,
                    character: copy.id,
                    serial: held.serial,
                    action: Action::Seal {
                        name: copy.name.clone(),
                        enrolment: None,
                        departure: None,
                    },
                },
            )
            .map_err(|error| {
                format!(
                    "session.start.sealed slot {}: the seal write failed: {error}",
                    entry.slot
                )
            })?;
        notes.push(format!(
            "session.start.sealed slot {}: item {} holds a copy of the character named {:?} (Q-1899)",
            entry.slot, held.item, copy.name
        ));
    }
    Ok(())
}

/// The names the server's character creation accepts (CHA-003): the release's name rule (STR-031), the bytes the
/// creation bounds a name to (the rule's, 32 and the store's limit) and the word filter (STR-032).
struct CreationNames {
    rule: strings::player::NameRule,
    filter: strings::player::NameFilter,
    max_bytes: usize,
}

impl CreationNames {
    fn new(content: &ContentBundle, storage: &SqliteStorage) -> Self {
        let rule = content.name_rule();
        let max_bytes = rule.max_bytes.min(32).min(storage.limits().max_name_bytes);
        Self {
            rule,
            filter: content.name_filter(),
            max_bytes,
        }
    }

    /// The normalized name, or why creation would refuse `raw`.
    fn check(&self, raw: &str) -> std::result::Result<String, String> {
        let name = self.rule.check(raw).map_err(|error| error.to_string())?;
        if name.len() > self.max_bytes {
            Err(format!("name is longer than {} bytes", self.max_bytes))
        } else if self.filter.is_blocked(strings::player::NameUse::Character, &name) {
            Err("name contains a blocked word".into())
        } else {
            Ok(name)
        }
    }
}

/// REF-030 (Q-1980): the name the replay creates and logs in its character with: the start's `character.name`
/// (REF-035's synthetic name both sides give the character), which must be one the server's character creation
/// accepts, else any name (`R` and 11 hex digits of `random`).
fn replay_character_name(names: &CreationNames, given: Option<&str>, random: u64) -> Result<String> {
    match given {
        Some(given) => names.check(given).map_err(|error| {
            format!(
                "session.start.character.name {given:?} is not a name the release's character creation accepts: \
                 {error} (REF-030, Q-1980)"
            )
            .into()
        }),
        None => Ok(format!("R{:011x}", random & 0xfff_ffff_ffff)),
    }
}

/// Q-1899: the start character's `name` with `number` added, shortened by whole characters to fit `max_bytes`.
fn sealed_name(name: &str, number: u32, max_bytes: usize) -> String {
    let suffix = number.to_string();
    let mut base = name.to_owned();
    while !base.is_empty() && base.len() + suffix.len() > max_bytes {
        base.pop();
    }
    base + &suffix
}

/// Q-1002: seeds the recorded stat values and free points over the created character's, before entry. Q-1836
/// (REF-020A): a start without `stats` starts from what creation gives instead: the race and class creation base
/// stats, with the stat points its level earned left unspent as `free_stat_points` (the start's own
/// `free_stat_points` wins). The server clamps `hp` and `mp` to the maximums derived from them when it enters.
fn seed_stats(
    content: &cs_server::content::ContentBundle,
    c: &super::start::Character,
    zone: u16,
    state: &mut CharacterState,
) -> Result<()> {
    let free_skill_points = c
        .free_skill_points
        .or_else(|| c.skill_points.get(UNSPENT).copied().map(u32::from));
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
    let mut free_stat_points = c.free_stat_points;
    if c.stats.is_empty() {
        let base = creation_base(content, c.race, c.class);
        let earned = match c.free_stat_points {
            Some(_) => None,
            None => level_stat_points(content, c, zone, &ids, &base)?,
        };
        for stat in base {
            match state.stats.iter_mut().find(|held| held.id == stat.id) {
                Some(held) => held.value = stat.value,
                None => state.stats.push(stat),
            }
        }
        free_stat_points = free_stat_points.or(earned.filter(|&points| points != 0));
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
    if let Some(free) = free_stat_points {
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

/// Q-1836 (REF-020A): the creation base stats of `race` and `class` as character creation stores them before any
/// point is spent (CHA-002): the `creation` row's `base` values, one per creation stat in `creation_stats` `order`
/// (GST-110), as NQS-091's default stat reset also restores them; for a class without a creation row, its line's.
/// Empty when neither has a creation row. Mirrors the server's
/// own creation lookup, which it does not export.
fn creation_base(content: &ContentBundle, race: u16, class: u16) -> Vec<cs_storage::StatValue> {
    let creation = &content.profile.front_data().creation;
    // A class no creation row names (one reached by a class change) starts from its line's base class, the class its
    // `classes` row names as `line` (GST-110, as GST-111 finds looks by line).
    let line = || {
        creation
            .table("classes")
            .and_then(|table| table.get(u32::from(class)))
            .and_then(|row| match row.get("line") {
                Some(Value::UInt(line)) => u32::try_from(line).ok(),
                _ => None,
            })
    };
    let Some(row) = creation
        .creation(race.into(), class.into())
        .or_else(|| line().and_then(|line| creation.creation(race.into(), line)))
    else {
        return Vec::new();
    };
    let mut order: Vec<_> = creation
        .table("creation_stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            let Some(Value::UInt(order)) = row.get("order") else {
                return None;
            };
            Some((order, u16::try_from(id).ok()?))
        })
        .collect();
    order.sort_unstable();
    order
        .into_iter()
        .zip(row.base)
        .map(|((_, id), value)| cs_storage::StatValue { id, value })
        .collect()
}

/// Q-1836 (REF-020A): the stat points a character of the start's level has earned since creation, as WLD-094 awards
/// them: the profile's `level_rewards` rule once for each level from 2 to the start's, each call seeing the pools the
/// earlier ones filled (GM-002's `level`, Q-1578). The character view is the partial one WLD-110 allows: race, class,
/// level, zone, the stored stats by name (the creation base and both pools) and no equipment, statuses or skill pages.
/// `None` when the profile has no `free_stat_points` stat to hold them.
fn level_stat_points(
    content: &ContentBundle,
    c: &super::start::Character,
    zone: u16,
    ids: &BTreeMap<String, u16>,
    base: &[cs_storage::StatValue],
) -> Result<Option<u32>> {
    use cs_script::{Value as RuleValue, View};

    const POOLS: [(&str, &str); 2] = [
        ("stat_points", "free_stat_points"),
        ("skill_points", "free_skill_points"),
    ];
    if !ids.contains_key("free_stat_points") {
        return Ok(None);
    }
    let Some(host) = content.test_rule_host().filter(|_| c.level >= 2) else {
        return Ok(Some(0));
    };
    let mut host = host.map_err(|error| format!("the profile rules did not load: {error}"))?;
    if !host
        .signatures()
        .any(|signature| signature.name == "level_rewards")
    {
        return Ok(Some(0));
    }
    let names = stat_names(content);
    let stats: BTreeMap<_, _> = base
        .iter()
        .filter_map(|stat| Some((names.get(&stat.id)?.clone(), i64::from(stat.value))))
        .collect();
    let mut pools = [0_i64; 2];
    for level in 2..=c.level {
        let mut held = stats.clone();
        for ((_, pool), points) in POOLS.iter().zip(pools) {
            held.insert((*pool).to_owned(), points);
        }
        let view = RuleValue::record([
            ("race", RuleValue::Int(c.race.into())),
            ("class", RuleValue::Int(c.class.into())),
            ("level", RuleValue::Int(level.into())),
            ("zone", RuleValue::Int(zone.into())),
            ("hp", RuleValue::Nil),
            (
                "stats",
                RuleValue::map(
                    stats
                        .iter()
                        .map(|(key, &value)| (key.clone(), RuleValue::Int(value))),
                ),
            ),
            ("equipment", RuleValue::map::<&str>([])),
            ("statuses", RuleValue::List(Vec::new())),
            (
                "base_stats",
                RuleValue::View(View::new(
                    held.into_iter().map(|(key, value)| (key, RuleValue::Int(value))),
                )),
            ),
            ("skill_pages", RuleValue::map::<&str>([])),
        ]);
        let rewards = host
            .call("level_rewards", &[view, RuleValue::Int(level.into())])
            .map_err(|error| format!("level_rewards at level {level}: {error}"))?;
        // As the server adds a reward to its pool: only when the profile has the pool's stat, capped at u16.
        for ((reward, pool), held) in POOLS.iter().zip(&mut pools) {
            if let Some(points) = rewards.field(reward).and_then(|points| points.as_int())
                && points != 0
                && ids.contains_key(*pool)
            {
                *held = (*held + points).min(i64::from(u16::MAX));
            }
        }
    }
    Ok(Some(u32::try_from(pools[0]).unwrap_or(0)))
}

/// Each stat's name as the server's rules see it: its `stats` row key, or its creation `ui_key` when no `stats` row
/// names it. A creation `ui_key` that differs from the `stats` key (an id with two names) never replaces the key.
fn stat_names(content: &ContentBundle) -> BTreeMap<u16, String> {
    let mut names = BTreeMap::new();
    for (table, column) in [
        (cs_profile::engine::server::STATS, "key"),
        ("creation_stats", "ui_key"),
    ] {
        for row in content
            .tables
            .get(table)
            .into_iter()
            .flat_map(|table| table.rows())
        {
            if let (KeyRef::U32(id), Some(Value::Str(key) | Value::Text(key))) = (row.key(), row.get(column))
                && let Ok(id) = u16::try_from(id)
            {
                names.entry(id).or_insert_with(|| key.to_owned());
            }
        }
    }
    names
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
    (hash, ground, clan): (
        &cs_storage::EncodedPasswordHash,
        Option<&ZoneGround>,
        Option<&cs_storage::clans::Clan>,
    ),
    (notes, kings): (&mut Vec<String>, &mut Kings),
) -> Result<Vec<SeededBot>> {
    let start = &recording.manifest.session.start;
    let placements = start
        .placements
        .iter()
        .filter(|placement| placement.kind == PlacementKind::Player);
    let explicit_party = placements.clone().filter(|placement| placement.party).count();
    // Q-1975: `size` counts the start's party, the character among them unless `party.character` is false.
    let required = start.party.as_ref().map_or(explicit_party, |party| {
        usize::from(party.size).saturating_sub(usize::from(party.character()))
    });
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
    // Q-2245 (REF-020A): the placements' reference height is the height INP-097 gives for the start, picked once from
    // its given y, as the client places itself and the NPC placements stand from.
    let origin = ground.map(|ground| ground.start_height(player.state.zone, player.state.position));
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
        let race = placement.race.unwrap_or(player.race);
        let class = placement.class.unwrap_or(player.class);
        let character = storage.create_character(&NewCharacter {
            account_id: created.id,
            world: player.world,
            slot: 0,
            name: name.clone(),
            nation,
            race,
            class,
            appearance: vec![0, 0],
            state: CharacterState {
                zone: player.state.zone,
                inventory: inventory.into(),
                // Q-1836 (REF-020A): a placed player starts from what creation gives, as the character does: its
                // race and class creation base stats, so the maximum HP and MP derived from them are not 0 and
                // its party row shows its bars (NQP-060 keeps a row's bars for a member with mp_max 0).
                stats: creation_base(content, race, class),
                ..Default::default()
            },
        })?;
        let mut state = character.state;
        if placement.has_position() {
            state.position = ground
                .zip(origin)
                .and_then(|(ground, origin)| placement.position(ground, origin, player.state.heading))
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
            change_clan(
                storage,
                clan,
                vec![clan_member(
                    character.id,
                    &name,
                    state.level,
                    character.class,
                    (clan.id, duty),
                    now,
                )],
            )?;
        }
        if placement.king {
            kings.add(
                character.nation,
                format!("placement {:?}.king", placement.id),
                character.id,
            )?;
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

/// REF-020A: the kings a start makes (the character's `king` and each placement's), by nation, each with the start
/// field that names it. A nation has at most one ruler (WAR-090), so a second king of a nation is refused.
#[derive(Default)]
struct Kings(BTreeMap<u8, (String, CharId)>);

impl Kings {
    fn add(&mut self, nation: u8, field: String, character: CharId) -> Result<()> {
        if let Some((earlier, _)) = self.0.get(&nation) {
            return Err(format!(
                "{earlier} and {field} both make a king of nation {nation}; a nation has one ruler (WAR-090)"
            )
            .into());
        }
        self.0.insert(nation, (field, character));
        Ok(())
    }
}

/// REF-020A: each king becomes its nation's ruler in the stored ruler state (WAR-090, WAR-130), which the server
/// restores when it starts, so its ruler checks (WAR-093's `not_ruler`) and the ruler's title (WAR-073) take the
/// character as king; and (Q-1965) each nation of the start's `nation_tax` gets its rate there (WAR-094). The
/// nation's other values are a new nation's: the start's rate or `ruler.tax_default`, an empty treasury and fund, and
/// for a king a term starting now.
fn seed_nations(
    storage: &SqliteStorage,
    content: &ContentBundle,
    world: u16,
    (kings, rates): (&Kings, &BTreeMap<u8, u8>),
    now: i64,
) -> Result<()> {
    use cs_storage::{
        rulers,
        world::{WorldRequest, WorldResponse},
    };
    let default = u8::try_from(content.profile.int("ruler.tax_default").unwrap_or_default())?;
    let nations: std::collections::BTreeSet<u8> = kings.0.keys().chain(rates.keys()).copied().collect();
    for nation in nations {
        let ruler = kings.0.get(&nation).map(|&(_, ruler)| ruler);
        let rows = rulers::NationRows {
            nation: rulers::Nation {
                ruler,
                rate: rates.get(&nation).copied().unwrap_or(default),
                term_started: if ruler.is_some() { now } else { 0 },
                ..Default::default()
            },
            ..Default::default()
        };
        let change = rulers::Change {
            nation: Some((nation, rows)),
            ..Default::default()
        };
        let reply = storage.world_request(&WorldRequest::Rulers(rulers::Request::Commit(
            world,
            Box::new(change),
        )))?;
        if !matches!(reply, WorldResponse::Done) {
            return Err(format!("nation setup for nation {nation} refused: {reply:?}").into());
        }
    }
    Ok(())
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
    (recording, reference): (&Recording, &Path),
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
        if let Some(symbol) = &clan.symbol {
            record.symbol = clan_symbol(&content.profile, reference, symbol)?;
        }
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
        // The create stores the clan's name, tier and grade; the change writes the rest of the record (points, cloak
        // and, Q-1806, the symbol) with the character's membership when it is not the chief.
        let upsert = (player.id != chief.id).then(|| member(player, id, member_duty));
        change_clan(storage, &record, upsert.into_iter().collect())?;
        Some(record)
    } else {
        None
    };
    // Q-1823: `letters` lists letters in the order they were sent, so each entry is sent after the one before it
    // and the last is the newest.
    let last = start.letters.len().saturating_sub(1);
    // Q-1824: each letter expires as CSS-111 would post it: `mail.unread_days`, or for a read letter `mail.read_days`
    // when `mail.read_extends`.
    let profile = &content.profile;
    let days = |name: &str| profile.int(name).unwrap_or(7).max(0);
    let unread_age = days("mail.unread_days") * cs_storage::SECS_PER_DAY;
    let read_age = if profile.bool("mail.read_extends") == Some(true) {
        days("mail.read_days") * cs_storage::SECS_PER_DAY
    } else {
        unread_age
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
            sent: now - (last - index) as i64,
            read: entry.read,
            expires: now + if entry.read { read_age } else { unread_age },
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

/// REF-020A (Q-1802): the fixed `world.simulation_seed` a replay's server runs with, so the server's rolls (zone
/// weather among them) repeat from run to run. It fits the setting's signed range.
pub(super) const REPLAY_SIMULATION_SEED: u64 = 0x5eed_1802;

/// REF-030 (Q-2023, #255): the rule scripts' wall-clock limit a replay's server runs with, the largest the setting
/// takes. A call over the limit falls back to its default rule (ARCH-052), and the limit is the one failure that
/// depends on the host rather than the script and its inputs; at the default 50 ms a busy machine could change a
/// replay's damage rolls and monster decisions run to run. The instruction budget still bounds every call.
pub(super) const REPLAY_SCRIPT_TIME_LIMIT_MS: u32 = cs_script::MAX_TIME_LIMIT_MS;

/// The embedded server's loopback configuration for `world`. A `replay` (a run with a recording) runs with
/// [`REPLAY_SIMULATION_SEED`] (Q-1802) and [`REPLAY_SCRIPT_TIME_LIMIT_MS`]; the smoke server draws its seed at startup
/// and keeps the default limit, as a default server does.
fn replay_config(world: u16, replay: bool) -> Result<ServerConfig> {
    let world_setting = format!("world.id={world}");
    let seed_setting = format!("world.simulation_seed={REPLAY_SIMULATION_SEED}");
    let time_limit_setting = format!("script.time_limit_ms={REPLAY_SCRIPT_TIME_LIMIT_MS}");
    let mut settings = vec![
        OsStr::new("login.address=127.0.0.1"),
        OsStr::new("login.port=0"),
        OsStr::new("login.open_registration=false"),
        OsStr::new("world.address=127.0.0.1"),
        OsStr::new("world.port=0"),
        OsStr::new(&world_setting),
        OsStr::new("server.status_socket="),
        OsStr::new("server.shutdown_countdown=0s"),
    ];
    if replay {
        settings.push(OsStr::new(&seed_setting));
        settings.push(OsStr::new(&time_limit_setting));
    }
    Ok(ServerConfig::load_with_env(None, &BTreeMap::new(), &settings)?)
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
        note: String::new(),
    }
}

/// Writes the seeded `clan`'s record, with `upsert` joining it.
fn change_clan(
    storage: &SqliteStorage,
    clan: &cs_storage::clans::Clan,
    upsert: Vec<cs_storage::clans::Member>,
) -> Result<()> {
    use cs_storage::{
        clans,
        world::{WorldRequest, WorldResponse},
    };
    let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Change {
        actor: None,
        change: clans::Change {
            clan: clan.clone(),
            upsert,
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

/// REF-020A (Q-1806): the approved symbol a start's `[clan]` `symbol` names: a PNG at `symbol`, a path from the
/// reference repository's root `reference` that stays inside it, of `clans.symbol.size` (the server's
/// [`cs_server::clans::seed_symbol`]).
fn clan_symbol(
    profile: &cs_profile::Profile,
    reference: &Path,
    symbol: &str,
) -> Result<cs_storage::clans::ClanSymbol> {
    let root = reference.canonicalize()?;
    let path = root
        .join(symbol)
        .canonicalize()
        .map_err(|error| format!("clan.symbol {symbol:?}: {error}"))?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err(format!("clan.symbol {symbol:?} must be a file inside the reference repository").into());
    }
    let (image, _) = cs_engine::capture::images::read_png(&path)
        .map_err(|error| format!("clan.symbol {symbol:?}: {error}"))?;
    Ok(
        cs_server::clans::seed_symbol(profile, image.width, image.height, image.rgba)
            .map_err(|error| format!("clan.symbol {symbol:?}: {error}"))?,
    )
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

/// The quests a first login starts by itself (`auto_offer = start`), but for the start's `held` ones (Q-2002).
/// Q-2212, Q-2224 (REF-030): whether the replay's login skips its own story scenes: a start whose `first_session` is
/// false or absent.
fn skips_login_story_scenes(start: &Start) -> bool {
    start.character.first_session != Some(true)
}

fn first_login_quests(content: &ContentBundle, held: &[u32]) -> Vec<u32> {
    content
        .tables
        .get("quests")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            matches!(row.get("auto_offer"), Some(Value::Enum { name, .. }) if name == "start").then_some(id)
        })
        .filter(|id| !held.contains(id))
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

pub(super) fn zone_id(content: &ContentBundle, zone: &Zone) -> Result<u16> {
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

/// The replay zone `id`'s ground (REF-020A, Q-2236): its terrain and its zone asset's collision faces.
fn zone_ground(content: &ContentBundle, source: &Content, id: u16) -> Result<ZoneGround> {
    let zones = content.tables.get("zones").ok_or("release has no zones table")?;
    let row = zones.get(u32::from(id)).ok_or("missing replay zone row")?;
    let Some(Value::Asset(zone)) = row.get("zone") else {
        return Err("replay zone has no world asset".into());
    };
    let limit = package_asset_limit();
    let zone = cs_formats::zone::Zone::from_slice(&source.read(zone, limit)?)?;
    let asset = cs_formats::terrain::read(&source.read(&zone.header.terrain, limit)?)?;
    let terrain = cs_world::terrain::Terrain::new(
        asset,
        cs_profile::engine::terrain::TerrainSettings::from_profile(&content.profile),
    )?;
    ZoneGround::new(terrain, &zone, &content.profile)
}

/// Q-1733: a nation's ID, given directly or by its name (its text key, or the text in the profile's default language),
/// compared ignoring case, whitespace and ASCII punctuation.
pub(super) fn nation_id(
    content: &cs_server::content::ContentBundle,
    source: &Content,
    nation: &Nation,
) -> Option<u8> {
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

/// REF-020A (Q-1828): each `quest_menu`'s `text` is a string key of the release (in the profile's default language)
/// and its `portrait` a row of its client `portraits` table; one the release lacks is refused, naming the event.
fn quest_menu_ids(content: &ContentBundle, source: &Content, events: &[TimedEvent]) -> Result<()> {
    let language = fonts::default_language(&content.profile);
    let portraits = source
        .read(&cs_profile::compiled_table_id("portraits"), package_asset_limit())
        .ok()
        .and_then(|bytes| cs_formats::table::Table::from_bytes(&bytes).ok());
    for timed in events {
        let Event::QuestMenu {
            greeting,
            npc,
            text,
            portrait,
        } = &timed.event
        else {
            continue;
        };
        let what = format!("quest_menu (greeting {greeting}, NPC {npc})");
        if let Some(key) = text
            && !release_text(source, language, key)
        {
            return Err(format!("{what}: the release has no text {key:?}").into());
        }
        if let Some(portrait) = portrait
            && portraits
                .as_ref()
                .and_then(|table| table.get(*portrait))
                .is_none()
        {
            return Err(format!("{what}: the release has no portrait {portrait}").into());
        }
    }
    Ok(())
}

/// REF-020A (Q-1940): the `item_services` id of the release's row whose `key` is the placement's `service`; None
/// without a `service`. One the release lacks is refused, naming the placement.
fn placement_service(content: &ContentBundle, placement: &Placement) -> Result<Option<u16>> {
    // Q-2210: an `object` placement's `service` is its zone object's, not an `item_services` key.
    let Some(key) = placement
        .service
        .as_ref()
        .filter(|_| placement.kind != PlacementKind::Object)
    else {
        return Ok(None);
    };
    service_id(content, key).map(Some).ok_or_else(|| {
        format!(
            "placement {:?}: the release has no service {key:?} (Q-1940)",
            placement.id
        )
        .into()
    })
}

/// MAP-749: the `item_services` key of the familiar service, which a `select_window` of kind 9 opens (Q-2187).
const FAMILIAR_SERVICE: &str = "familiar";

/// The id of the release's `item_services` row whose `key` is `key`.
fn service_id(content: &ContentBundle, key: &str) -> Option<u16> {
    content
        .tables
        .get(cs_profile::engine::companion_tables::ITEM_SERVICES)
        .into_iter()
        .flat_map(|table| table.rows())
        .find_map(|row| match (row.key(), row.get("key")) {
            (KeyRef::U32(id), Some(Value::Str(name) | Value::Text(name))) if name == key => {
                u16::try_from(id).ok()
            }
            _ => None,
        })
}

/// Q-2187 (REF-020A): the `item_services` id the server's routing gives the talk of `placement`'s NPC (Q-1749,
/// Q-1940): the placement's `service` while no template of the release has its `type`, else the `service` column
/// of its routing template, the lowest template of its `type` or its own.
fn offered_service(content: &ContentBundle, placement: &Placement) -> Option<u16> {
    let routing = placement.npc_type.and_then(|kind| type_template(content, kind));
    if placement.npc_type.is_some()
        && routing.is_none()
        && let Ok(Some(service)) = placement_service(content, placement)
    {
        return Some(service);
    }
    let template = routing.or(placement.template)?;
    let combat = content.tables.get(cs_profile::engine::npcs::NPC_COMBAT)?;
    match combat.get(template)?.get("service")? {
        Value::UInt(service) => u16::try_from(service).ok(),
        _ => None,
    }
}

/// Q-1749: the lowest-id NPC template of the release whose `type` is `kind`.
fn type_template(content: &ContentBundle, kind: u16) -> Option<u32> {
    content
        .tables
        .get("npc_templates")?
        .rows()
        .filter_map(|row| match (row.key(), row.get("type")) {
            (KeyRef::U32(id), Some(Value::UInt(of))) if of == u64::from(kind) => Some(id),
            _ => None,
        })
        .min()
}

/// Q-2187: the NPC templates whose own `service` column is `service`, lowest id first: the zone spawns a
/// `select_window` of kind 9 opens at when no placement offers it.
fn service_templates(content: &ContentBundle, service: u16) -> Vec<u32> {
    let mut templates: Vec<u32> = content
        .tables
        .get(cs_profile::engine::npcs::NPC_COMBAT)
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| match (row.key(), row.get("service")) {
            (KeyRef::U32(id), Some(Value::UInt(of))) if of == u64::from(service) => Some(id),
            _ => None,
        })
        .collect();
    templates.sort_unstable();
    templates
}

/// Q-2187 (REF-020A): a refusal of the server's fortune or form-choice opening. The opening's own refusal (the
/// fortune off or used up, a skill without a choice list) is a missing prerequisite of the setup; the rest keep
/// [`hook_refusal`]'s reasons.
fn opening_refusal(what: &str, error: &ReplayHookError) -> Box<dyn std::error::Error + Send + Sync> {
    let reason = hook_refusal(what, error, "the character is not alive in its zone");
    match error.kind() {
        ReplayHookErrorKind::Refused => PrerequisiteMissing(reason).into(),
        _ => reason.into(),
    }
}

/// Whether the release has a text for the string key `key` in `language`.
fn release_text(source: &Content, language: &str, key: &str) -> bool {
    let found = || {
        let (namespace, _) = key.split_once('.')?;
        let path = strings::asset_path(language, namespace).ok()?;
        let bytes = source.read(&path, strings::MAX_FILE_BYTES).ok()?;
        let text = strings::read(bytes, &path).ok()?;
        Some(text.get(key).is_some())
    };
    found() == Some(true)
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
    // ISV-012 (Q-2024), as the server makes an instance: an unstated durability is the item's `server_durability`
    // when set, else `durability_max`; a stated one may reach the larger of the two.
    let server_durability = row.get("server_durability").and_then(|value| value.as_u32());
    let durability =
        durability.unwrap_or_else(|| server_durability.unwrap_or_else(|| limit("durability_max")));
    if durability > limit("durability_max").max(server_durability.unwrap_or_default()) {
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

/// What [`server_profile`] writes into the copy: the start's `[server]` values, its NPC facings, its held quests, the
/// shared setup's last war winner, (Q-2355, Q-2644) the `respawn.protect_on` with its file of a replay whose recording
/// begins in the world and (Q-2388) the
/// played defaults that change the release's values.
type CopyInputs<'a> = (
    Option<&'a ServerProfile>,
    Option<&'a super::facing::Facings>,
    Option<&'a super::held::Held>,
    Option<u8>,
    Option<&'a (String, toml::Value)>,
    &'a [PlayedValue],
);

/// Q-1905 (REF-020A): the copy of a release that [`server_profile`] writes for the replay's server.
struct ProfileCopy {
    /// The copy's release file.
    release: PathBuf,
    /// Its PKG-042 digest.
    hash: cs_pack_core::BlobHash,
    /// The start's values as the profile reads them, by key.
    values: BTreeMap<String, cs_profile::ProfileValue>,
    /// Q-1967: the constants rows replaced: table, row name and value.
    constants: Vec<(String, String, f64)>,
    /// Q-1967, Q-2002: whether a replaced table is the client's too, so the replay's client mounts the copy.
    client: bool,
    /// A setup note per key.
    notes: Vec<String>,
}

/// Q-1905 (REF-020A): the start's `[server]` values for the replay's server. Each key must be one the release's
/// server profile (`content`, the release as the server loads it) sets in one of its files. The replay writes under
/// `dir` a copy of `release` whose profile files hold the start's values in place of the release's, and whose other
/// blobs link to the release's store. Q-1993: with `facings`, the copy's start zone server file holds the start's
/// `[[npc_facing]]` headings on the spawn rows they match. Q-2002: with `held`, the copy's `quests` table gives each
/// held quest `auto_offer = none` and its `quest_scripts` table has no row for one. Q-2066: with `last_winner`, the
/// copy's `profile/war.toml` sets `war.start_last_winner` to it ([`set_start_last_winner`]). Q-2355: with
/// `protection` ([`world_start_protection`]), the copy's file of `respawn.protect_on` holds that list. Q-2388: each of
/// `played` ([`played_defaults`]) is set in its file.
fn server_profile(
    content: &ContentBundle,
    (server, facings, held, last_winner, protection, played): CopyInputs<'_>,
    release: &Path,
    dir: &Path,
    limits: &cs_pack_core::Limits,
) -> Result<ProfileCopy> {
    let schema = profile_schema()?;
    let mut files: BTreeMap<String, Vec<(&str, &toml::Value)>> = BTreeMap::new();
    let mut tables: BTreeMap<String, Vec<(&str, f64)>> = BTreeMap::new();
    let mut constants = Vec::new();
    let mut values = BTreeMap::new();
    let mut notes = Vec::new();
    for (key, value) in server.into_iter().flat_map(|server| &server.values) {
        let Some(entry) = schema.entry(key) else {
            // Q-1967: a key that is no profile key replaces the value of the `<namespace>/constants` row it names.
            let row = super::constants::find(content, key)?.ok_or_else(|| {
                format!(
                    "session.start.server {key:?} is neither a server profile key nor a row of a constants table of \
                     the release (Q-1905, Q-1967)"
                )
            })?;
            let given = super::constants::given(key, value)?;
            notes.push(format!(
                "session.start.server {key:?} = {given} (was {}) in {} (Q-1967)",
                row.was, row.table
            ));
            tables.entry(row.asset.clone()).or_default().push((key, given));
            constants.push((row.table, key.clone(), given));
            continue;
        };
        let given = entry
            .ty
            .from_toml(value)
            .map_err(|problem| format!("session.start.server {key:?}: {problem} (Q-1905)"))?;
        let (Some(cs_profile::Origin::File(file)), Some(was)) =
            (content.profile.origin(key), content.profile.get(key))
        else {
            return Err(format!(
                "session.start.server {key:?}: the release's server profile does not set it (Q-1905)"
            )
            .into());
        };
        notes.push(format!(
            "session.start.server {key:?} = {given} (was {was}) (Q-1905)"
        ));
        files.entry(file.clone()).or_default().push((key, value));
        values.insert(key.clone(), given);
    }
    if let Some((file, value)) = protection {
        let given = schema
            .entry(PROTECT_ON)
            .ok_or("the profile schema has no respawn.protect_on (Q-2355)")?
            .ty
            .from_toml(value)
            .map_err(|problem| format!("{PROTECT_ON}: {problem} (Q-2355)"))?;
        let was = content
            .profile
            .get(PROTECT_ON)
            .map_or_else(|| "unset".to_owned(), ToString::to_string);
        notes.push(format!(
            "{PROTECT_ON} = {given} (was {was}): a replay whose recording begins in the world begins without the \
             protection on entry (Q-2355, Q-2644)"
        ));
        files.entry(file.clone()).or_default().push((PROTECT_ON, value));
        values.insert(PROTECT_ON.into(), given);
    }
    for edit in played {
        let key = edit.key;
        let given = schema
            .entry(key)
            .ok_or_else(|| format!("the profile schema has no {key} ({})", edit.question))?
            .ty
            .from_toml(&edit.value)
            .map_err(|problem| format!("{key}: {problem} ({})", edit.question))?;
        let was = content
            .profile
            .get(key)
            .map_or_else(|| "unset".to_owned(), ToString::to_string);
        notes.push(format!(
            "{key} = {given} (was {was}): a played start's default until the release gives it ({})",
            edit.question
        ));
        files
            .entry(edit.file.clone())
            .or_default()
            .push((key, &edit.value));
        values.insert(key.into(), given);
    }
    if let Some(winner) = last_winner {
        let given = schema
            .entry(START_LAST_WINNER)
            .ok_or("the profile schema has no war.start_last_winner (Q-2066)")?
            .ty
            .from_toml(&toml::Value::Integer(winner.into()))
            .map_err(|problem| format!("war.start_last_winner: {problem} (Q-2066)"))?;
        let was = content
            .profile
            .get(START_LAST_WINNER)
            .map_or_else(|| "unset".to_owned(), ToString::to_string);
        notes.push(format!(
            "{START_LAST_WINNER} = {given} (was {was}) in {WAR_PROFILE}: the shared setup's last war winner \
             (Q-2066, REF-035)"
        ));
        values.insert(START_LAST_WINNER.into(), given);
    }

    let release = release.canonicalize()?;
    let manifest = cs_pack_core::ReleaseManifest::decode_zstd(&fs::read(&release)?, limits)?;
    let directory = release
        .parent()
        .ok_or("release manifest has no parent directory")?;
    let source_root = if directory.ends_with("channels") {
        directory
            .parent()
            .ok_or("release manifest has no store directory")?
    } else {
        directory
    };
    let source = cs_pack_core::BlobStore::new(source_root, *limits);
    let store = cs_pack_core::BlobStore::new(dir, *limits);
    let mut packages = Vec::new();
    // Q-1967: whether a rewritten constants table reaches the client (role `both`), so the client mounts the copy.
    let mut client = false;
    // Q-1993: the start zone's server file, until the copy rewrites it.
    let mut zone_file = facings;
    // Q-2002: the held quests, until the copy rewrites the `quests` table; the `quest_scripts` table is rewritten if
    // the release has one.
    let held_quests = held.map(|held| held.quests.as_slice());
    let mut quests_table = held_quests;
    let quests_asset = super::held::asset(super::held::QUESTS);
    let scripts_asset = super::held::asset(super::held::QUEST_SCRIPTS);
    // Q-2066: the last war winner, until the copy rewrites `profile/war.toml`.
    let mut war_file = last_winner;
    for package in manifest.packages() {
        let mut package = package.clone();
        let parsed = cs_pack_core::PackageManifest::read(&source, package.manifest_hash)?;
        let mut json: Option<serde_json::Value> = None;
        for (index, asset) in parsed.assets().iter().enumerate() {
            let war_winner = war_file.take_if(|_| asset.id.as_str() == WAR_PROFILE);
            let bytes = if let Some(edits) = files.remove(asset.id.as_str()) {
                let mut doc: toml::Table = toml::from_slice(&source.read_asset(asset)?)?;
                for (key, value) in edits {
                    if !set_profile_value(&mut doc, key, value.clone()) {
                        return Err(format!(
                            "session.start.server {key:?}: {} does not hold it (Q-1905)",
                            asset.id.as_str()
                        )
                        .into());
                    }
                }
                if let Some(winner) = war_winner {
                    set_start_last_winner(&mut doc, winner);
                }
                toml::to_string(&doc)?.into_bytes()
            } else if let Some(winner) = war_winner {
                let mut doc: toml::Table = toml::from_slice(&source.read_asset(asset)?)?;
                set_start_last_winner(&mut doc, winner);
                toml::to_string(&doc)?.into_bytes()
            } else if let Some(edits) = tables.remove(asset.id.as_str()) {
                client |= matches!(asset.role, cs_pack_core::Role::Both | cs_pack_core::Role::Client);
                super::constants::rewrite(&source.read_asset(asset)?, &edits)?
            } else if let Some(facings) = zone_file.take_if(|facings| facings.asset == asset.id.as_str()) {
                super::facing::face_spawns(&source.read_asset(asset)?, &facings.rows)?
            } else if let Some(held) = quests_table.take_if(|_| asset.id.as_str() == quests_asset) {
                // Q-2002: the `quests` table is the client's too (role `both`), so the client mounts the copy.
                client |= matches!(asset.role, cs_pack_core::Role::Both | cs_pack_core::Role::Client);
                super::held::hold_offers(&source.read_asset(asset)?, held)?
            } else if let Some(held) = held_quests.filter(|_| asset.id.as_str() == scripts_asset) {
                super::held::drop_scripts(&source.read_asset(asset)?, held)?
            } else {
                continue;
            };
            let blob = store.write(&bytes, false)?;
            let rewritten = cs_pack_core::AssetEntry {
                hash: blob.hash,
                size: blob.size,
                stored_size: blob.stored_size,
                ..asset.clone()
            };
            let json = match &mut json {
                Some(json) => json,
                None => json.insert(serde_json::from_slice(&parsed.encode_json(limits)?)?),
            };
            *json
                .get_mut("assets")
                .and_then(|assets| assets.get_mut(index))
                .ok_or("package manifest has no asset list")? = serde_json::to_value(rewritten)?;
        }
        if let Some(json) = json {
            let bytes = cs_pack_core::PackageManifest::decode_json(&serde_json::to_vec(&json)?, limits)?
                .encode_json(limits)?;
            package.manifest_hash = store.write(&bytes, false)?.hash;
        }
        packages.push(package);
    }
    if let Some(file) = files.keys().chain(tables.keys()).next() {
        return Err(format!("session.start.server: the release has no {file} (Q-1905, Q-1967)").into());
    }
    if let Some(facings) = zone_file {
        return Err(format!(
            "session.start.npc_facing: the release has no {} (Q-1993)",
            facings.asset
        )
        .into());
    }
    if quests_table.is_some() {
        return Err(format!("session.start.quests_held: the release has no {quests_asset} (Q-2002)").into());
    }
    // Q-2066: a release with no `profile/war.toml` keeps its own last war winner; the replay notes it and goes on.
    if war_file.is_some() {
        values.remove(START_LAST_WINNER);
        let set = format!("{START_LAST_WINNER} = ");
        notes.retain(|note| !note.starts_with(&set));
        notes.push(format!(
            "{START_LAST_WINNER}: the release has no {WAR_PROFILE}, so the replay's server lists the release's last \
             war winner, not the shared setup's 2 (Q-2066, REF-035)"
        ));
    }
    notes.extend(
        facings
            .into_iter()
            .flat_map(|facings| facings.notes.iter().cloned()),
    );
    notes.extend(held.into_iter().flat_map(|held| held.notes.iter().cloned()));
    let identity = manifest.identity();
    let path = dir.join("channels").join(format!("{}.release", identity.channel));
    let bytes = cs_pack_core::ReleaseManifest::new(
        identity,
        manifest.created(),
        packages,
        manifest.client().clone(),
    )?
    .encode_zstd(limits)?;
    link_blobs(&source_root.join("blobs"), &dir.join("blobs"))?;
    fs::create_dir_all(dir.join("channels"))?;
    fs::write(&path, &bytes)?;
    Ok(ProfileCopy {
        release: path,
        hash: cs_pack_core::BlobHash::digest(&bytes),
        values,
        constants,
        client,
        notes,
    })
}

/// Q-1905: sets `key` in a profile value file to `value` where the file holds it: at the longest tail of the key's
/// segments that names a value in `doc` (a file holds its group's keys whole or without the group's segments).
fn set_profile_value(doc: &mut toml::Table, key: &str, value: toml::Value) -> bool {
    let segments: Vec<&str> = key.split('.').collect();
    let mut tail = segments.as_slice();
    while let Some((last, path)) = tail.split_last() {
        let mut table = Some(&mut *doc);
        for segment in path {
            table = table.and_then(|table| table.get_mut(*segment)?.as_table_mut());
        }
        if let Some(slot) = table.and_then(|table| table.get_mut(*last)) {
            *slot = value;
            return true;
        }
        tail = tail.split_first().map_or(&[], |(_, rest)| rest);
    }
    false
}

/// Q-2355 (WLD-097): the server profile key listing the arrivals that protect a character.
const PROTECT_ON: &str = "respawn.protect_on";

/// Q-2355, Q-2644 (REF-020A, TST-050): the server of a replay whose recording begins in the world (`in_world`: a played
/// start, and every setup that does not start at character select, a recorded session's included,
/// [`Recording::begins_in_world`]) begins without the protection on entry: when the release's profile file gives
/// `respawn.protect_on` with `enter` and the start's own `[server]` does not set the key, the file and the list less
/// `enter` that the replay's copy holds instead. `None` for a recording that enters the world itself (from character
/// select, as the recorded client did), which runs with the release's.
fn world_start_protection(
    content: &ContentBundle,
    in_world: bool,
    server: Option<&ServerProfile>,
) -> Option<(String, toml::Value)> {
    if !in_world || server.is_some_and(|server| server.values.contains_key(PROTECT_ON)) {
        return None;
    }
    let Some(cs_profile::Origin::File(file)) = content.profile.origin(PROTECT_ON) else {
        return None;
    };
    let names: Vec<&str> = content
        .profile
        .list(PROTECT_ON)?
        .iter()
        .filter_map(|value| match value {
            cs_profile::ProfileValue::Str(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    names.contains(&"enter").then(|| {
        let kept = names
            .into_iter()
            .filter(|&name| name != "enter")
            .map(|name| toml::Value::String(name.into()))
            .collect();
        (file.clone(), toml::Value::Array(kept))
    })
}

/// TST-050: the profile values a played start's server runs with in place of the release's, until a converted
/// release gives them itself, each with the question that set it; a start's own `[server]` value for a key wins.
/// `hud.combat.missed_skills` (false for a converted package, Q-2387) is not here: it waits for the release, as it
/// changes only the printed line and the event line reads a miss from the results either way (TST-051A item 4),
/// and this copy reaches the server only.
pub(super) const PLAYED_DEFAULTS: [(&str, bool, &str); 1] = [
    // Q-2388 (MAP-526): a skill that missed keeps its cooldown.
    ("skills.miss_resets_cooldown", false, "Q-2388"),
];

/// A [`PLAYED_DEFAULTS`] value that changes the release's: the profile file that sets it, its key, the value and the
/// question that set it.
#[derive(Debug)]
struct PlayedValue {
    file: String,
    key: &'static str,
    value: toml::Value,
    question: &'static str,
}

/// Q-2388 (TST-050): the [`PLAYED_DEFAULTS`] a played start's copy sets: each whose key a profile file of the release
/// sets to another value and the start's own `[server]` does not set. A key the release leaves unset keeps the
/// schema's default, which is the played value. None for any other start, which runs with the release's values.
fn played_defaults(
    content: &ContentBundle,
    played: bool,
    server: Option<&ServerProfile>,
) -> Vec<PlayedValue> {
    if !played {
        return Vec::new();
    }
    PLAYED_DEFAULTS
        .iter()
        .filter(|(key, ..)| !server.is_some_and(|server| server.values.contains_key(*key)))
        .filter_map(|&(key, value, question)| {
            let Some(cs_profile::Origin::File(file)) = content.profile.origin(key) else {
                return None;
            };
            (content.profile.bool(key) != Some(value)).then(|| PlayedValue {
                file: file.clone(),
                key,
                value: toml::Value::Boolean(value),
                question,
            })
        })
        .collect()
}

/// Q-2066 (SES-011): the server profile key giving the realm's last war winner while no war has finished.
const START_LAST_WINNER: &str = cs_profile::engine::server::WAR_START_LAST_WINNER;
/// Q-2066: the profile file that holds [`START_LAST_WINNER`], in its `[war]` table.
const WAR_PROFILE: &str = "profile/war.toml";

/// Q-2064, Q-2066 (REF-035): the `war.start_last_winner` the replay's server starts with: nation 2, the last war
/// winner the shared setup's server reports, for a shared-setup recording; none for another recording, or when the
/// start's `[server]` sets the key itself (that value is used, as any Q-1905 value is).
fn shared_last_winner(shared: bool, server: Option<&ServerProfile>) -> Option<u8> {
    let explicit = server.is_some_and(|server| server.values.contains_key(START_LAST_WINNER));
    (shared && !explicit).then_some(2)
}

/// Q-2066: sets `war.start_last_winner` in a `profile/war.toml` to `winner`, keeping the rest of the file: where the
/// file holds the key, else in its `[war]` table (added when absent). A file whose `war` is the `[[war]]` array of
/// definitions has no `[war]` table, so the key goes at its root, where the file's group reads it too.
fn set_start_last_winner(doc: &mut toml::Table, winner: u8) {
    let value = toml::Value::Integer(winner.into());
    if set_profile_value(doc, START_LAST_WINNER, value.clone()) {
        return;
    }
    match doc
        .entry("war")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
    {
        toml::Value::Table(war) => war.insert("start_last_winner".into(), value),
        _ => doc.insert("start_last_winner".into(), value),
    };
}

/// Q-1905: the server profile loaded from the copy of the release differs from the release's in the start's values
/// alone, each as given.
fn check_server_profile(
    before: &cs_profile::Profile,
    after: &cs_profile::Profile,
    values: &BTreeMap<String, cs_profile::ProfileValue>,
) -> Result<()> {
    for (key, value) in after.values() {
        let expected = values.get(key).or_else(|| before.get(key));
        if expected != Some(value) {
            return Err(format!(
                "session.start.server: the replay's profile gives {key:?} = {value}, not {} (Q-1905)",
                expected.map_or_else(|| "unset".to_owned(), ToString::to_string)
            )
            .into());
        }
    }
    Ok(())
}

/// Q-1967: the server loaded from the copy reads each replaced constants row as given.
fn check_constants(loaded: &ContentBundle, constants: &[(String, String, f64)]) -> Result<()> {
    for (table, key, given) in constants {
        let row = super::constants::find(loaded, key)?;
        if row.as_ref().map(|row| (&row.table, row.was)) != Some((table, *given)) {
            return Err(format!(
                "session.start.server {key:?}: the replay's {table} gives {:?}, not {given} (Q-1967)",
                row.map(|row| row.was)
            )
            .into());
        }
    }
    Ok(())
}

/// Q-1905: links each blob of the release's store `from` into the copy's store `to`, beside the blobs the copy wrote:
/// a prefix folder the copy has none of is linked whole.
fn link_blobs(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for prefix in fs::read_dir(from)? {
        let prefix = prefix?;
        let target = to.join(prefix.file_name());
        if target.is_dir() {
            for blob in fs::read_dir(prefix.path())? {
                let blob = blob?;
                let link = target.join(blob.file_name());
                if !link.exists() {
                    link_path(&blob.path(), &link, false)?;
                }
            }
        } else {
            link_path(&prefix.path(), &target, true)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link_path(from: &Path, to: &Path, _folder: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}

#[cfg(not(unix))]
fn link_path(from: &Path, to: &Path, folder: bool) -> std::io::Result<()> {
    if folder {
        fs::create_dir(to)?;
        for blob in fs::read_dir(from)? {
            let blob = blob?;
            link_path(&blob.path(), &to.join(blob.file_name()), false)?;
        }
        Ok(())
    } else {
        fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(drop))
    }
}

#[path = "server/clock.rs"]
mod clock;

#[cfg(test)]
#[path = "server/clock_tests.rs"]
mod clock_tests;

#[cfg(test)]
#[path = "server/net_clock_tests.rs"]
mod net_clock_tests;

#[cfg(test)]
#[path = "server/rank_mark_tests.rs"]
mod rank_mark_tests;

#[cfg(test)]
#[path = "server/setup_tests.rs"]
mod setup_tests;
