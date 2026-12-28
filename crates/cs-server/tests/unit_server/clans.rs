//! specs/49 clans on the running server (TST-007, TST-040): ports of the `tests/zone/clans.rs`
//! acceptance tests to the in-process harness. Storage is seeded through the storage's own
//! writers before the server loads it, and the zones tick while a test waits for a reply.

use std::sync::{Arc, Mutex as StdMutex};

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, ClanCreate, ClanEventKind, ClanInvite, ClanInviteAnswer,
    ClanNoticeSet, ClanRemove, ClanSetDuty, ClanTransfer, ClientMessage, EnterWorld, ReturnToCharacterSelect,
    SocialAction, SocialCode, SocialResult,
};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{SqliteStorage, Storage, clans as db_clans};

use super::*;

/// One seeded player: name, nation, zone.
pub(super) type Player = (&'static str, u8, u16);

/// The accounts and characters of `players` (one per account, named as it), each at (4, 0, 4) of
/// its zone with 100 hp, 30 mp and 100 money.
fn seed_players(db: &SqliteStorage, players: &[Player]) -> Result<Vec<CharId>, cs_storage::StorageError> {
    let mut list = Vec::new();
    for &(name, nation, zone) in players {
        let hash = cs_storage::password::hash(PASSWORD, &cheap_hash()).unwrap();
        let account = db.create_account(name, &hash)?;
        list.push(
            db.create_character(&NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: name.to_owned(),
                nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    level: 3,
                    zone,
                    position: [4.0, 0.0, 4.0],
                    hp: 100,
                    mp: 30,
                    money: 100,
                    ..CharacterState::default()
                },
            })?
            .id,
        );
    }
    Ok(list)
}

/// A harness whose storage holds the test's accounts and characters (one per account, named as
/// it) and whatever `prepare` wrote, loaded by the server at start.
pub(super) struct Social {
    pub(super) world: World,
    pub(super) ids: Vec<CharId>,
    names: Vec<&'static str>,
}

impl std::ops::Deref for Social {
    type Target = World;

    fn deref(&self) -> &World {
        &self.world
    }
}

impl Social {
    pub(super) async fn launch(
        content: Content,
        players: &[Player],
        prepare: impl FnOnce(&SqliteStorage, &[CharId]) + Send + 'static,
    ) -> Self {
        Self::launch_with(content, players, prepare, |_| ()).await
    }

    pub(super) async fn launch_with(
        content: Content,
        players: &[Player],
        prepare: impl FnOnce(&SqliteStorage, &[CharId]) + Send + 'static,
        configure: impl FnOnce(&mut ServerConfig),
    ) -> Self {
        let created = Arc::new(StdMutex::new(Vec::new()));
        let ids = created.clone();
        let roster = players.to_vec();
        let world = World::start_seeded(content, configure, move |db| {
            let list = seed_players(db, &roster)?;
            prepare(db, &list);
            *ids.lock().unwrap() = list;
            Ok(())
        })
        .await;
        let ids = created.lock().unwrap().clone();
        Self {
            world,
            ids,
            names: players.iter().map(|player| player.0).collect(),
        }
    }

    /// As [`Self::launch_with`], on the database file `db` beside the test (a temporary file is
    /// local I/O, which TST-007 allows), so that a test can make the server's writes fail with a
    /// trigger.
    pub(super) async fn launch_on_file(
        content: Content,
        players: &[Player],
        prepare: impl FnOnce(&SqliteStorage, &[CharId]),
        configure: impl FnOnce(&mut ServerConfig),
        db: &std::path::Path,
    ) -> Self {
        let ids = {
            let store = SqliteStorage::open_default(db).unwrap();
            let ids = seed_players(&store, players).unwrap();
            prepare(&store, &ids);
            ids
        };
        let world = World::start_on_file(content, configure, db).await;
        Self {
            world,
            ids,
            names: players.iter().map(|player| player.0).collect(),
        }
    }

    /// Stops the server started by [`Self::launch_on_file`] and starts it again on the same
    /// database file `db`, with `content`.
    pub(super) async fn restart_on_file(self, content: Content, db: &std::path::Path) -> Self {
        let Self { world, ids, names } = self;
        world.harness.shutdown().await.unwrap();
        Self {
            world: World::start_on_file(content, |_| (), db).await,
            ids,
            names,
        }
    }

    /// Enter the world as player `index`.
    pub(super) async fn enter(&self, index: usize) -> (Bot, EnterWorld) {
        let (bot, entered, _) = self.enter_with_entry(index).await;
        (bot, entered)
    }

    /// As [`Self::enter`], with what arrived while the zone loaded.
    pub(super) async fn enter_with_entry(&self, index: usize) -> (Bot, EnterWorld, ZoneEntry) {
        let (mut bot, _) = self.world_session(self.names[index]).await;
        let entered = bot.select_character(self.ids[index].0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered, entry)
    }

    /// The next message `pick` accepts, skipping the rest; the zones tick while it waits, each
    /// tick run to completion ([`message_ticked`]).
    pub(super) async fn receive<T>(&self, bot: &mut Bot, pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
        message_ticked(&self.world, bot, pick).await
    }

    /// Every message queued for `bot` before a zone round trip that follows `ticks` ticks.
    pub(super) async fn drain(&self, bot: &mut Bot, entity: EntityId, ticks: u64) -> Vec<ServerMessage> {
        let mut seen = zone_barrier(bot, entity).await;
        for _ in 0..ticks {
            self.world.tick(1).await.unwrap();
            seen.extend(zone_barrier(bot, entity).await);
        }
        seen
    }

    pub(super) async fn result(&self, bot: &mut Bot, action: SocialAction, code: SocialCode) -> SocialResult {
        let result = self
            .receive(bot, |message| match message {
                ServerMessage::SocialResult(result) if result.action == action => Some(result),
                _ => None,
            })
            .await;
        assert_eq!(result.code, code, "{result:?}");
        result
    }

    pub(super) async fn clan_event(&self, bot: &mut Bot, kind: ClanEventKind) -> cs_bot::proto::ClanEvent {
        self.receive(bot, |message| match message {
            ServerMessage::ClanEvent(event) if event.kind == kind => Some(event),
            _ => None,
        })
        .await
    }

    pub(super) async fn create(&self, bot: &mut Bot, name: &str) {
        clan_create(bot, name);
        self.result(bot, SocialAction::ClanCreate, SocialCode::Ok).await;
    }

    pub(super) async fn invite(&self, from: &Bot, to: &mut Bot, target: EntityId) -> u32 {
        from.clan_invite(ClanInvite { target }).unwrap();
        self.receive(to, |message| match message {
            ServerMessage::ClanInvited(invite) => Some(invite.invite),
            _ => None,
        })
        .await
    }

    pub(super) async fn members(&self, bot: &mut Bot) -> cs_bot::proto::ClanMembers {
        bot.clan_members_request().unwrap();
        self.receive(bot, |message| match message {
            ServerMessage::ClanMembers(list) => Some(list),
            _ => None,
        })
        .await
    }

    pub(super) fn clans(&self) -> cs_server::clans::api::ClanService {
        self.server().clans(WORLD).unwrap()
    }

    /// The stored clans and memberships of world 1, read behind every queued write.
    pub(super) async fn stored(&self) -> (Vec<db_clans::Clan>, Vec<db_clans::Member>) {
        match self
            .storage()
            .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Load(WORLD))))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::Clan(db_clans::Response::Snapshot { clans, members, .. }) => (clans, members),
            other => panic!("{other:?}"),
        }
    }

    /// The stored clan named `name`, active or disbanded.
    pub(super) async fn stored_clan(&self, name: &str) -> Option<db_clans::Clan> {
        let (clans, _) = self.stored().await;
        if let Some(clan) = clans.into_iter().find(|clan| clan.name == name) {
            return Some(clan);
        }
        match self
            .storage()
            .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Inactive(
                WORLD,
                name.to_owned(),
            ))))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::Clan(db_clans::Response::Inactive(clan)) => clan.map(|clan| *clan),
            other => panic!("{other:?}"),
        }
    }

    /// Whether the clan `name` is stored as disbanded.
    pub(super) async fn disbanded(&self, name: &str) -> bool {
        let (clans, _) = self.stored().await;
        !clans.iter().any(|clan| clan.name == name) && self.stored_clan(name).await.is_some()
    }

    /// The stored pending clan entries of `character`.
    pub(super) async fn pending(&self, character: CharId) -> Vec<db_clans::Pending> {
        match self
            .storage()
            .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Pending(
                character,
            ))))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::Clan(db_clans::Response::Pending(entries)) => entries,
            other => panic!("{other:?}"),
        }
    }
}

/// The cheapest password hash the harness's configuration accepts (as `Harness::config`).
fn cheap_hash() -> cs_storage::password::PasswordHashConfig {
    cs_storage::password::PasswordHashConfig {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
        ..Default::default()
    }
}

pub(super) fn clan_create(bot: &Bot, name: &str) {
    bot.clan_create(ClanCreate { name: name.into() }).unwrap();
}

pub(super) fn answer(bot: &Bot, invite: u32, accept: bool) {
    bot.clan_invite_answer(ClanInviteAnswer { invite, accept })
        .unwrap();
}

pub(super) async fn to_character_select(social: &Social, bot: &mut Bot) {
    bot.send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    social
        .receive(bot, |message| match message {
            ServerMessage::CharacterList(list) => Some(list),
            _ => None,
        })
        .await;
}

/// A clan of `ids` (the first its chief, duty 1; the others duty 2) written by the storage's
/// clan writers, as the server writes a created clan and its joins.
pub(super) fn seed_clan(db: &SqliteStorage, ids: &[CharId], name: &str) -> u32 {
    seed_clan_with(db, ids, name, |_, _| {})
}

/// As [`seed_clan`], with `edit` changing the clan record and the memberships before they are
/// written.
pub(super) fn seed_clan_with(
    db: &SqliteStorage,
    ids: &[CharId],
    name: &str,
    edit: impl FnOnce(&mut db_clans::Clan, &mut Vec<db_clans::Member>),
) -> u32 {
    let mut members: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(index, &id)| db_clans::Member {
            character: id,
            clan: 0,
            name: String::new(),
            level: 3,
            class: 1,
            duty: if index == 0 { 1 } else { 2 },
            joined: 1 + index as i64,
            donated: 0,
            last_online: 1,
            note: String::new(),
        })
        .collect();
    let nation = db.load_character(ids[0]).unwrap().unwrap().nation;
    let mut clan = db_clans::Clan::new(nation, name.into(), ids[0], 1, 5, 1);
    let WorldResponse::Clan(db_clans::Response::Created(id)) = db
        .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Create {
            world: WORLD,
            clan: clan.clone(),
            chief: members[0].clone(),
            payment: None,
        })))
        .unwrap()
    else {
        panic!("the seed clan {name} was not created")
    };
    clan.id = id;
    edit(&mut clan, &mut members);
    for member in &mut members {
        member.clan = id;
    }
    db.world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Change {
        actor: None,
        change: change(clan, members),
    })))
    .unwrap();
    id
}

pub(super) fn change(clan: db_clans::Clan, upsert: Vec<db_clans::Member>) -> db_clans::Change {
    db_clans::Change {
        clan,
        upsert,
        remove: vec![],
        pending: vec![],
        disband: None,
        conflict_end: None,
        alliances: Vec::new(),
    }
}

/// Clans `leader` and `other` in one alliance led by `leader`, written as an alliance change.
pub(super) fn link_alliance(db: &SqliteStorage, leader: u32, other: u32) {
    let WorldResponse::Clan(db_clans::Response::Snapshot { clans, .. }) = db
        .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Load(WORLD))))
        .unwrap()
    else {
        panic!("no clan snapshot")
    };
    let mut clan = clans.into_iter().find(|clan| clan.id == leader).unwrap();
    clan.alliance = leader;
    let mut change = change(clan, Vec::new());
    change.alliances = vec![(leader, leader), (other, leader)];
    db.world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Change {
        actor: None,
        change,
    })))
    .unwrap();
}

/// A seeded GM level for the account named `name`.
pub(super) fn seed_gm(db: &SqliteStorage, name: &str, level: GmLevel) {
    let account = db.get_account_by_name(name).unwrap().unwrap();
    db.set_gm_level(account.id, level).unwrap();
}

/// A seeded change to the saved state of `id`.
pub(super) fn seed_state(db: &SqliteStorage, id: CharId, edit: impl FnOnce(&mut CharacterState)) {
    let mut state = db.load_character(id).unwrap().unwrap().state;
    edit(&mut state);
    db.save_character_state(id, &state).unwrap();
}

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

/// CSS-010, CSS-011, CSS-013, CSS-170 (T-CSS-01): the default duties and member limit, every
/// limit key at its upper bound, a tier's `member_max` overriding `clans.member_max`, and the
/// profile load refusing a missing chief or join duty, out-of-range values and unknown keys.
#[tokio::test]
async fn t_css_01_clan_profile_defaults_bounds_and_tier_limit() {
    let _timed = Timed::start("t_css_01");
    let f = Social::launch(social(""), &[("Alice", 1, 1)], |_, _| {}).await;
    let (mut a, _) = f.enter(0).await;
    f.create(&mut a, "Defaults").await;
    let list = f.members(&mut a).await;
    assert_eq!((list.max, list.members[0].duty), (50, 1));
    f.world.harness.shutdown().await.unwrap();

    let f = Social::launch(
        social("[clans]\nmember_max=250\nnotice_max=1024\ntransfer_rows=8\ninvite_timeout=300\n"),
        &[("Alice", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    f.create(&mut a, "Bounds").await;
    assert_eq!(f.members(&mut a).await.max, 250);
    f.world.harness.shutdown().await.unwrap();

    let f = Social::launch(
        social("[clans]\nmember_max=40\n").file(
            "tables/clan_tiers.toml",
            "[[row]]\nid=1\nmember_max=3\nfeatures=['donate']\n",
        ),
        &[("Alice", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    f.create(&mut a, "Tiered").await;
    assert_eq!(f.members(&mut a).await.max, 3);
    f.world.harness.shutdown().await.unwrap();

    // ARCH-040: the profile load refuses a chief duty without a row, out-of-range values and
    // unknown keys.
    for (text, key) in [
        ("[clans]\nchief_duty=9\n", "clans.chief_duty"),
        ("[clans]\njoin_duty=9\n", "clans.join_duty"),
        ("[clans]\nmember_max=251\n", "clans.member_max"),
        ("[clans]\nnotice_max=1025\n", "clans.notice_max"),
        ("[clans]\nnote_max=33\n", "clans.note_max"),
        ("[clans]\ninvite_timeout=4\n", "clans.invite_timeout"),
        ("[clans]\ntransfer_rows=9\n", "clans.transfer_rows"),
        ("[clans]\nmember_cap=9\n", "member_cap"),
        // CSS-072A (Q-2447).
        ("[alliances]\nofficers=9\n", "alliances.officers"),
        ("[alliances]\nnotice_max=1025\n", "alliances.notice_max"),
        ("[alliances]\nofficer_duties=[0]\n", "alliances.officer_duties"),
        (
            "[alliances]\nofficer_duties=[1, 2, 3, 4, 5, 6, 7, 8, 9]\n",
            "alliances.officer_duties",
        ),
    ] {
        let problems = profile_problems(text);
        assert!(problems.contains(key), "{text}: {problems}");
    }
    assert_eq!(profile_problems("[clans]\nmember_max=1\nnotice_max=1\n"), "");
    assert_eq!(profile_problems("[clans]\nnote_max=0\n"), "");
    assert_eq!(profile_problems("[clans]\nnote_max=32\n"), "");
    assert_eq!(
        profile_problems("[alliances]\nofficers=0\nnotice_max=0\nofficer_duties=[]\n"),
        ""
    );
    assert_eq!(
        profile_problems(
            "[alliances]\nofficers=8\nnotice_max=1024\nofficer_duties=[1, 2, 3, 4, 5, 6, 7, 254]\n"
        ),
        ""
    );
}

/// The problems the real profile loader reports for the synthetic profile with `social` as its
/// `social` values part (empty when it loads).
fn profile_problems(social: &str) -> String {
    use cs_profile::engine::{engine_tables, profile_schema};
    let mut files = cs_testdata::build_files().unwrap();
    files.insert("profile/social.toml".to_owned(), social.as_bytes().to_vec());
    files.insert(
        "profile/profile.toml".to_owned(),
        b"name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'social']\n".to_vec(),
    );
    let mut source = cs_profile::MemorySource::new();
    for (id, bytes) in &files {
        if id.starts_with("profile/") && !id.ends_with(".luau") {
            source.insert(id, bytes.clone());
        }
    }
    match cs_profile::Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()) {
        Ok(_) => String::new(),
        Err(error) => format!("{error:?}"),
    }
}

/// CSS-020, CSS-022, CSS-023, CSS-140, CSS-143 (T-CSS-02): the checks in order with their
/// codes, the cost paid before the answer, folded names unique across nations, and a disbanded
/// clan's name held.
#[tokio::test]
async fn t_css_02_creation_checks_payment_fold_and_hold() {
    let _timed = Timed::start("t_css_02_creation");
    let f = Social::launch(
        social("[clans]\ncreate_cost=40\ncreate_level=3\n[clans.name]\nchars='ascii_alnum'\n"),
        &[("Alice", 1, 1), ("Bobby", 2, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids| {
            seed_state(db, ids[2], |state| state.level = 2);
            seed_state(db, ids[3], |state| state.money = 39);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let (mut d, _) = f.enter(3).await;
    clan_create(&a, "!");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid)
        .await;
    clan_create(&a, "TwentyfiveCharactersLonger");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::NameTooLong)
        .await;
    clan_create(&c, "Young");
    f.result(&mut c, SocialAction::ClanCreate, SocialCode::LevelTooLow)
        .await;
    clan_create(&d, "Poor");
    f.result(&mut d, SocialAction::ClanCreate, SocialCode::NotEnoughMoney)
        .await;
    clan_create(&a, "Blue");
    let paid = f
        .receive(&mut a, |message| match message {
            ServerMessage::InventoryUpdate(update)
                if update.reason == cs_bot::proto::InventoryReason::Clan =>
            {
                Some(update)
            }
            ServerMessage::SocialResult(result) => panic!("reply before payment: {result:?}"),
            _ => None,
        })
        .await;
    assert_eq!(paid.money, Some(60));
    assert_eq!(
        f.result(&mut a, SocialAction::ClanCreate, SocialCode::Ok)
            .await
            .amount,
        Some(40)
    );
    let stored = f.stored_clan("Blue").await.unwrap();
    assert_eq!((stored.tier, stored.points, stored.automatic), (1, 0, false));
    assert_eq!(f.saved(f.ids[0]).await.money, 60);
    // The name is checked before membership.
    clan_create(&a, "!");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid)
        .await;
    clan_create(&a, "Red");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::AlreadyInClan)
        .await;
    // Unique among both nations, ignoring case.
    clan_create(&b, "bLUE");
    f.result(&mut b, SocialAction::ClanCreate, SocialCode::NameTaken)
        .await;
    a.clan_disband().unwrap();
    f.result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    // Held after the disband.
    clan_create(&b, "blue");
    f.result(&mut b, SocialAction::ClanCreate, SocialCode::NameTaken)
        .await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-020 (T-CSS-02): the name matrix of each `clans.name.chars` mode and a word blocked for
/// use `clan`.
#[tokio::test]
async fn t_css_02_name_matrix_for_each_character_mode_and_blocked_words() {
    let _timed = Timed::start("t_css_02_names");
    for (chars, accepted, refused) in [
        (
            "ascii_alnum",
            &["Blue7", "BLUE8"][..],
            &["Bläu", "Синий", "Blue_7", "Blue Sky"][..],
        ),
        (
            "letters_digits",
            &["Bläu7", "Синий", "青色"][..],
            &["BlueСиний", "Blue_7", "Blue!"][..],
        ),
        ("name_rule", &["Blue7"][..], &["Bläu", "Синий", "Blue_7"][..]),
    ] {
        let content = social(&format!("[clans.name]\nchars='{chars}'\n"))
            .file("tables/name_filter.toml", "[[row]]\nword = \"Admin\"\n");
        let f = Social::launch(content, &[("Alice", 1, 1)], |_, _| {}).await;
        let (mut a, _) = f.enter(0).await;
        for name in refused.iter().chain(["aDmIn", "x"].iter()) {
            clan_create(&a, name);
            f.result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid)
                .await;
        }
        f.create(&mut a, accepted[0]).await;
        for name in &accepted[1..] {
            clan_create(&a, name);
            f.result(&mut a, SocialAction::ClanCreate, SocialCode::AlreadyInClan)
                .await;
        }
        f.world.harness.shutdown().await.unwrap();
    }
}

/// CSS-021 (T-CSS-02): with `clans.create_npc`, `ClanCreate` is refused `wrong_place` until an
/// NPC menu choice with action `clan_create` answered `ClanCreateOpen`; then it succeeds. A
/// zone outside `clans.create_zones` is refused `wrong_place` too.
#[tokio::test]
async fn t_css_02_npc_creation_needs_an_opened_offer() {
    let _timed = Timed::start("t_css_02_npc");
    let content = social("[clans]\ncreate_npc=true\n")
        .templates("[[row]]\nid=7\nkind='npc'\nnation=1\nrun_speed=0.0")
        .combat("[[row]]\nid=7\naggression='peaceful'\nsearch_range=0.0\ntalk='auto'\nmenu=1")
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='clan_create',action='clan_create'}]",
        )
        .zone("[[spawn]]\ntemplate=7\nposition=[4.0,0.0,4.0]\nheading=0.0");
    let f = Social::launch(content, &[("Alice", 1, 1)], |_, _| {}).await;
    let (mut a, _, entered) = f.enter_with_entry(0).await;
    let npc = entered.npcs().find(|npc| npc.template == 7).unwrap().id;
    clan_create(&a, "Blue");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::WrongPlace)
        .await;
    a.interact(npc).unwrap();
    let menu = f
        .receive(&mut a, |message| match message {
            ServerMessage::NpcMenu(menu) => Some(menu.menu),
            _ => None,
        })
        .await;
    a.npc_menu_choice(npc, menu, 0).unwrap();
    f.receive(&mut a, |message| match message {
        ServerMessage::ClanCreateOpen(open) => Some(open),
        _ => None,
    })
    .await;
    f.create(&mut a, "Blue").await;
    f.world.harness.shutdown().await.unwrap();

    let f = Social::launch(
        social("[clans]\ncreate_zones=[2]\n"),
        &[("Alice", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    clan_create(&a, "Blue");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::WrongPlace)
        .await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-021: with `clans.create_npc`, an open menu in range with no `clan_create` choice both shown
/// and enabled (here one hidden and one disabled) is no creation offer: `ClanCreate` is refused
/// `wrong_place` while it is open.
#[tokio::test]
async fn css_021_an_open_menu_without_a_live_clan_create_choice_is_no_offer() {
    let _timed = Timed::start("css_021_other_menu");
    let content = social("[clans]\ncreate_npc=true\n")
        .templates("[[row]]\nid=7\nkind='npc'\nnation=1\nrun_speed=0.0")
        .combat("[[row]]\nid=7\naggression='peaceful'\nsearch_range=0.0\ntalk='auto'\nmenu=2")
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='clan_create',action='clan_create'}]\n\
             [[row]]\nid=2\nchoices=[{control='close',action='close'},\
             {control='hidden',action='clan_create',shown=false},\
             {control='off',action='clan_create',enabled=false}]",
        )
        .zone("[[spawn]]\ntemplate=7\nposition=[4.0,0.0,4.0]\nheading=0.0");
    let f = Social::launch(content, &[("Alice", 1, 1)], |_, _| {}).await;
    let (mut a, _, entered) = f.enter_with_entry(0).await;
    let npc = entered.npcs().find(|npc| npc.template == 7).unwrap().id;
    a.interact(npc).unwrap();
    let menu = f
        .receive(&mut a, |message| match message {
            ServerMessage::NpcMenu(menu) => Some(menu.menu),
            _ => None,
        })
        .await;
    assert_eq!(menu, 2);
    clan_create(&a, "Blue");
    f.result(&mut a, SocialAction::ClanCreate, SocialCode::WrongPlace)
        .await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-030, CSS-031 (T-CSS-03): a blocked inviter is declined without asking; a third party's
/// answer is ignored and leaves the invitation pending (`busy` for a second invite); accepting
/// the invitation that holds the last place joins and the new member's tag reaches viewers; the
/// inviter's result comes last; a full clan refuses further invites.
#[tokio::test]
async fn t_css_03_invite_blocks_reservation_and_join_tag() {
    let _timed = Timed::start("t_css_03");
    let f = Social::launch(
        social("[clans]\nmember_max=2\n"),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Dave", 1, 1),
            ("Erin", 2, 1),
        ],
        |db, ids| {
            block(db, ids[2], ids[0]);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    let (mut c, ce) = f.enter(2).await;
    let (mut d, de) = f.enter(3).await;
    let (_e, ee) = f.enter(4).await;
    f.create(&mut a, "Blue").await;
    a.clan_invite(ClanInvite { target: ce.entity }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::Declined)
        .await;
    a.clan_invite(ClanInvite { target: ee.entity }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::OtherNation)
        .await;
    a.clan_invite(ClanInvite { target: 999_999 }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::NotFound)
        .await;
    let id = f.invite(&a, &mut b, be.entity).await;
    // The pending invite holds the last place.
    a.clan_invite(ClanInvite { target: de.entity }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::ClanFull)
        .await;
    answer(&c, id, true);
    a.clan_invite(ClanInvite { target: be.entity }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::Busy).await;
    answer(&b, id, true);
    let mut order = Vec::new();
    f.receive(&mut b, |message| match message {
        ServerMessage::ClanInfo(_) => {
            order.push("info");
            None
        }
        ServerMessage::ClanRelations(_) => {
            order.push("relations");
            None
        }
        ServerMessage::SocialResult(result) if result.action == SocialAction::ClanJoin => {
            assert_eq!(result.code, SocialCode::Ok);
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(order[..2], ["info", "relations"]);
    let tag = f
        .receive(&mut c, |message| match message {
            ServerMessage::EntitySocial(update) if update.id == be.entity => update.social.clan,
            _ => None,
        })
        .await;
    assert_eq!(tag.name, "Blue");
    let joined = f.clan_event(&mut a, ClanEventKind::Joined).await;
    assert_eq!(joined.name.as_deref(), Some("Bobby"));
    assert_eq!(
        f.result(&mut a, SocialAction::ClanInvite, SocialCode::Ok)
            .await
            .name
            .as_deref(),
        Some("Bobby")
    );
    a.clan_invite(ClanInvite { target: de.entity }).unwrap();
    f.result(&mut a, SocialAction::ClanInvite, SocialCode::ClanFull)
        .await;
    assert!(f.clans().membership(f.ids[1]).is_some());
    let _ = &mut d;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-030, CSS-031 (T-CSS-03): a refusal reaches the inviter as `declined` with the target's
/// name and nothing reaches the answerer; an unanswered invite expires after
/// `clans.invite_timeout` with `expired` to the inviter, and a late answer is ignored.
#[tokio::test]
async fn t_css_03_decline_and_invite_timeout() {
    let _timed = Timed::start("t_css_03_timeout");
    let f = Social::launch(
        social("[clans]\ninvite_timeout=5\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    f.create(&mut a, "Blue").await;
    let id = f.invite(&a, &mut b, be.entity).await;
    answer(&b, id, false);
    let declined = f
        .result(&mut a, SocialAction::ClanInvite, SocialCode::Declined)
        .await;
    assert_eq!(declined.name.as_deref(), Some("Bobby"));
    let seen = f.drain(&mut b, be.entity, 2).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::SocialResult(_))),
        "{seen:?}"
    );

    let id = f.invite(&a, &mut b, be.entity).await;
    // The invite's 5 s run on Tokio's clock, held (TST-007) while the zone ticks.
    let expired = paused(async {
        tokio::time::advance(Duration::from_secs(6)).await;
        f.result(&mut a, SocialAction::ClanInvite, SocialCode::Expired)
            .await
    })
    .await;
    assert_eq!(expired.name.as_deref(), Some("Bobby"));
    answer(&b, id, true);
    let seen = f.drain(&mut b, be.entity, 2).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::SocialResult(_))),
        "{seen:?}"
    );
    assert!(f.clans().membership(f.ids[1]).is_none());
    f.world.harness.shutdown().await.unwrap();
}

/// A seeded block: `owner` blocks `other`.
pub(super) fn block(db: &SqliteStorage, owner: CharId, other: CharId) {
    use cs_storage::social::{ContactChange, ContactList, Request};
    let name = db.load_character(other).unwrap().unwrap().name;
    let change = ContactChange {
        owner,
        world: WORLD,
        list: ContactList::Blocks,
        name,
        add: true,
        max: 200,
        cross_nation: true,
        now: 0,
    };
    db.world_request(&WorldRequest::Social(Box::new(Request::ContactChange(change))))
        .unwrap();
}

/// CSS-033, CSS-035, CSS-036, CSS-037, CSS-045 (T-CSS-04): online lines, the member list order
/// with an offline member, transfer candidates, removing an offline member (who gets the
/// pending event at its next entry), the transfer and its interval.
#[tokio::test]
async fn t_css_04_member_list_transfer_and_offline_removal() {
    let _timed = Timed::start("t_css_04_transfer");
    let f = Social::launch(
        social("[clans]\ntransfer_online=false\nlist_interval=0\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..3], "Blue");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut c, _) = f.enter(2).await;
    let (mut d, _) = f.enter(3).await;
    assert_eq!(
        f.clan_event(&mut a, ClanEventKind::Online).await.name.as_deref(),
        Some("Carol")
    );
    let list = f.members(&mut a).await;
    assert_eq!(
        list.members
            .iter()
            .map(|m| (m.name.as_str(), m.online))
            .collect::<Vec<_>>(),
        [("Alice", true), ("Carol", true), ("Bobby", false)]
    );
    assert_eq!(list.max, 50);
    // A requester without a clan.
    let none = f.members(&mut d).await;
    assert_eq!((none.max, none.members.len()), (0, 0));
    a.clan_transfer_candidates_request().unwrap();
    let names = f
        .receive(&mut a, |message| match message {
            ServerMessage::ClanTransferCandidates(list) => Some(list.names),
            _ => None,
        })
        .await;
    assert_eq!(names, ["Bobby", "Carol"]);
    c.clan_transfer_candidates_request().unwrap();
    f.result(&mut c, SocialAction::ClanTransfer, SocialCode::NoPermission)
        .await;
    a.clan_remove(ClanRemove { name: "Alice".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::SelfTarget)
        .await;
    a.clan_remove(ClanRemove { name: "Dave".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::NotMember)
        .await;
    a.clan_remove(ClanRemove { name: "Bobby".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    let removed = f.clan_event(&mut c, ClanEventKind::Removed).await;
    assert_eq!(removed.name.as_deref(), Some("Bobby"));
    assert_eq!(f.pending(f.ids[1]).await.len(), 1);
    let (mut b, entry) = f.enter(1).await;
    assert!(entry.self_state.social.unwrap().clan.is_none());
    let removed = f.clan_event(&mut b, ClanEventKind::Removed).await;
    assert_eq!(
        (removed.name.as_deref(), removed.other.as_deref()),
        (Some("Bobby"), Some("Blue"))
    );
    a.clan_transfer(ClanTransfer { name: "Dave".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanTransfer, SocialCode::NotMember)
        .await;
    a.clan_transfer(ClanTransfer { name: "Carol".into() }).unwrap();
    f.result(&mut a, SocialAction::ClanTransfer, SocialCode::Ok).await;
    let chief = f.clan_event(&mut c, ClanEventKind::Chief).await;
    assert_eq!(
        (chief.name.as_deref(), chief.other.as_deref()),
        (Some("Alice"), Some("Carol"))
    );
    assert_eq!(f.clans().membership(f.ids[2]).unwrap().duty, 1);
    assert_eq!(f.clans().membership(f.ids[0]).unwrap().duty, 2);
    c.clan_transfer(ClanTransfer { name: "Alice".into() }).unwrap();
    f.result(&mut c, SocialAction::ClanTransfer, SocialCode::TooSoon)
        .await;
    c.clan_leave().unwrap();
    f.result(&mut c, SocialAction::ClanLeave, SocialCode::Ok).await;
    assert_eq!(f.clans().membership(f.ids[0]).unwrap().duty, 1);
    assert!(f.pending(f.ids[1]).await.is_empty());
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-032, CSS-040 (T-CSS-04): leaving in each `clans.chief_leave` mode and outside
/// `clans.action_zones`.
#[tokio::test]
async fn t_css_04_chief_leave_modes_and_action_zones() {
    let _timed = Timed::start("t_css_04_leave");
    for mode in ["refuse", "disband", "transfer", "zone"] {
        let text = if mode == "zone" {
            "[clans]\naction_zones=[2]\n".to_owned()
        } else {
            format!("[clans]\nchief_leave='{mode}'\n")
        };
        let f = Social::launch(social(&text), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
            seed_clan(db, ids, "Blue");
        })
        .await;
        let (mut a, _) = f.enter(0).await;
        let (mut b, _) = f.enter(1).await;
        let api = f.clans();
        match mode {
            "zone" => {
                b.clan_leave().unwrap();
                f.result(&mut b, SocialAction::ClanLeave, SocialCode::WrongZone)
                    .await;
                a.clan_leave().unwrap();
                f.result(&mut a, SocialAction::ClanLeave, SocialCode::WrongZone)
                    .await;
                assert!(api.membership(f.ids[1]).is_some());
            }
            "refuse" => {
                a.clan_leave().unwrap();
                f.result(&mut a, SocialAction::ClanLeave, SocialCode::NoPermission)
                    .await;
                b.clan_leave().unwrap();
                let mut info = None;
                f.receive(&mut b, |message| match message {
                    ServerMessage::ClanInfo(update) => {
                        info = Some(update.clan.is_none());
                        None
                    }
                    ServerMessage::SocialResult(result) if result.action == SocialAction::ClanLeave => {
                        assert_eq!(result.code, SocialCode::Ok);
                        Some(())
                    }
                    _ => None,
                })
                .await;
                assert_eq!(info, Some(true), "ClanInfo with no clan before the result");
                let left = f.clan_event(&mut a, ClanEventKind::Left).await;
                assert_eq!(left.name.as_deref(), Some("Bobby"));
                a.clan_leave().unwrap();
                f.result(&mut a, SocialAction::ClanLeave, SocialCode::NoPermission)
                    .await;
                assert_eq!(api.membership(f.ids[0]).unwrap().duty, 1);
                assert!(!f.disbanded("Blue").await);
            }
            "disband" => {
                a.clan_leave().unwrap();
                f.result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
                f.clan_event(&mut b, ClanEventKind::Disbanded).await;
                assert!(api.membership(f.ids[0]).is_none());
                assert!(api.membership(f.ids[1]).is_none());
                assert!(f.disbanded("Blue").await);
            }
            _ => {
                a.clan_leave().unwrap();
                f.result(&mut a, SocialAction::ClanLeave, SocialCode::Ok).await;
                let chief = f.clan_event(&mut b, ClanEventKind::Chief).await;
                assert_eq!(
                    (chief.name.as_deref(), chief.other.as_deref()),
                    (Some("Alice"), Some("Bobby"))
                );
                assert!(api.membership(f.ids[0]).is_none());
                assert_eq!(api.membership(f.ids[1]).unwrap().duty, 1);
                assert!(!f.disbanded("Blue").await);
                b.clan_leave().unwrap();
                f.result(&mut b, SocialAction::ClanDisband, SocialCode::Ok).await;
                assert!(api.membership(f.ids[1]).is_none());
                assert!(f.disbanded("Blue").await);
            }
        }
        f.world.harness.shutdown().await.unwrap();
    }
}

const DUTIES: &str = "
[[row]]
id=1
chief=true
sort=0
permissions=['invite','remove','appoint','notice','disband','transfer','alliance','symbol','points_method','clan_war','donate']
[[row]]
id=2
sort=100
permissions=['donate']
[[row]]
id=3
sort=10
appointable=true
max=1
permissions=['appoint','remove']
[[row]]
id=4
sort=50
appointable=true
[[row]]
id=5
sort=60
[[row]]
id=6
sort=70
appointable=true
external=true
[[row]]
id=7
sort=5
appointable=true
";

async fn set_duty(f: &Social, bot: &mut Bot, name: &str, duty: u8, code: SocialCode) {
    bot.clan_set_duty(ClanSetDuty {
        name: name.into(),
        duty,
    })
    .unwrap();
    f.result(bot, SocialAction::ClanDuty, code).await;
}

/// CSS-010, CSS-033, CSS-034 (T-CSS-04): `ClanSetDuty` permission, appointable and external
/// rows, membership, `duty_offline`, the duty `max`, the `sort` checks and the chief's
/// exemption, the join duty removing an appointment, the updates to the clan, the member and its
/// viewers; a remover may not remove a member of a duty sorted at or above its own.
#[tokio::test]
async fn t_css_04_duty_changes_checks_and_capacity() {
    let _timed = Timed::start("t_css_04_duty");
    let f = Social::launch(
        social("[clans]\nduty_offline=false\n").file("tables/clan_duties.toml", DUTIES),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids| {
            seed_clan(db, ids, "Blue");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, bob) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let api = f.clans();
    let duty = |index: usize| api.membership(f.ids[index]).unwrap().duty;

    set_duty(&f, &mut b, "Carol", 4, SocialCode::NoPermission).await;
    set_duty(&f, &mut a, "Bobby", 5, SocialCode::NoPermission).await;
    set_duty(&f, &mut a, "Bobby", 6, SocialCode::NoPermission).await;
    set_duty(&f, &mut a, "Nobody", 4, SocialCode::NotMember).await;
    set_duty(&f, &mut a, "Dave", 4, SocialCode::Offline).await;
    assert_eq!((duty(1), duty(2), duty(3)), (2, 2, 2));

    set_duty(&f, &mut a, "Bobby", 3, SocialCode::Ok).await;
    let event = f.clan_event(&mut c, ClanEventKind::Duty).await;
    assert_eq!((event.name.as_deref(), event.value), (Some("Bobby"), Some(3)));
    let info = f
        .receive(&mut b, |message| match message {
            ServerMessage::ClanInfo(info) if info.duty == 3 => Some(info),
            _ => None,
        })
        .await;
    assert!(info.clan.is_some());
    let tag = f
        .receive(&mut c, |message| match message {
            ServerMessage::EntitySocial(update) if update.id == bob.entity => update.social.clan,
            _ => None,
        })
        .await;
    assert_eq!(tag.duty, 3);

    set_duty(&f, &mut a, "Carol", 3, SocialCode::ClanFull).await;
    set_duty(&f, &mut b, "Alice", 4, SocialCode::NoPermission).await;
    // Bobby (sort 10) appoints below both the old (100) and the new (50) duty.
    set_duty(&f, &mut b, "Carol", 4, SocialCode::Ok).await;
    assert_eq!(duty(2), 4);
    set_duty(&f, &mut b, "Carol", 7, SocialCode::NoPermission).await;
    set_duty(&f, &mut a, "Carol", 7, SocialCode::Ok).await;
    set_duty(&f, &mut b, "Carol", 2, SocialCode::NoPermission).await;
    // CSS-033: Bobby (sort 10) may not remove Carol (sort 5); the chief may.
    b.clan_remove(ClanRemove { name: "Carol".into() }).unwrap();
    f.result(&mut b, SocialAction::ClanRemove, SocialCode::NoPermission)
        .await;
    // The join duty is not appointable but removes an appointment.
    set_duty(&f, &mut a, "Carol", 2, SocialCode::Ok).await;
    assert_eq!((duty(1), duty(2)), (3, 2));
    b.clan_remove(ClanRemove { name: "Carol".into() }).unwrap();
    f.result(&mut b, SocialAction::ClanRemove, SocialCode::Ok).await;
    let mut cleared = false;
    let own = f
        .receive(&mut c, |message| match message {
            ServerMessage::ClanInfo(info) if info.clan.is_none() => {
                cleared = true;
                None
            }
            ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Removed => Some(event),
            _ => None,
        })
        .await;
    assert!(cleared);
    assert_eq!(own.name.as_deref(), Some("Carol"));
    f.world.harness.shutdown().await.unwrap();
}

/// Clan events received before the answer to a member-list request.
async fn events_before_members(
    f: &Social,
    bot: &mut Bot,
) -> (Vec<cs_bot::proto::ClanEvent>, cs_bot::proto::ClanMembers) {
    bot.clan_members_request().unwrap();
    let mut events = Vec::new();
    let list = f
        .receive(bot, |message| match message {
            ServerMessage::ClanEvent(event) => {
                events.push(event);
                None
            }
            ServerMessage::ClanMembers(list) => Some(list),
            _ => None,
        })
        .await;
    (events, list)
}

/// CSS-036 (T-CSS-04): online and offline lines reach the other online members, and
/// `clans.online_lines = false` suppresses both.
#[tokio::test]
async fn t_css_04_online_offline_lines_and_suppression() {
    let _timed = Timed::start("t_css_04_lines");
    for lines in [true, false] {
        let text = format!("[clans]\nonline_lines={lines}\nlist_interval=0\n");
        let f = Social::launch(social(&text), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
            seed_clan(db, ids, "Blue");
        })
        .await;
        let (mut a, _) = f.enter(0).await;
        let (mut b, _) = f.enter(1).await;
        let (events, list) = events_before_members(&f, &mut a).await;
        assert!(list.members.iter().all(|member| member.online));
        let kinds: Vec<_> = events
            .iter()
            .map(|event| (event.kind, event.name.clone()))
            .collect();
        if lines {
            assert_eq!(kinds, [(ClanEventKind::Online, Some("Bobby".to_owned()))]);
        } else {
            assert!(kinds.is_empty(), "{kinds:?}");
        }
        to_character_select(&f, &mut b).await;
        let (events, list) = events_before_members(&f, &mut a).await;
        assert!(
            list.members
                .iter()
                .any(|member| member.name == "Bobby" && !member.online)
        );
        let kinds: Vec<_> = events
            .iter()
            .map(|event| (event.kind, event.name.clone()))
            .collect();
        if lines {
            assert_eq!(kinds, [(ClanEventKind::Offline, Some("Bobby".to_owned()))]);
        } else {
            assert!(kinds.is_empty(), "{kinds:?}");
        }
        f.world.harness.shutdown().await.unwrap();
    }
}

/// CSS-012, CSS-040, CSS-041, CSS-045, CSS-071 (T-CSS-05): a disband with online and offline
/// members deletes every membership, dissolves the alliance the clan led, tells the online
/// members and the ally, and leaves each offline member one `disbanded` entry for its next
/// entry, after which it can found a clan.
#[tokio::test]
async fn t_css_05_disband_reaches_online_and_offline_members() {
    let _timed = Timed::start("t_css_05_disband");
    let players: Vec<Player> = vec![
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Allied", 1, 2),
        ("Offline0", 1, 1),
        ("Offline1", 1, 1),
        ("Offline2", 1, 1),
    ];
    let f = Social::launch(social(""), &players, |db, ids| {
        let members: Vec<_> = ids
            .iter()
            .enumerate()
            .filter_map(|(i, &id)| (i != 2).then_some(id))
            .collect();
        let leader = seed_clan(db, &members, "Blue");
        let other = seed_clan(db, &ids[2..3], "Gold");
        link_alliance(db, leader, other);
    })
    .await;
    let blue = f.stored_clan("Blue").await.unwrap();
    assert_eq!((blue.nation, blue.tier, blue.alliance), (1, 1, blue.id));
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut allied, _) = f.enter(2).await;
    a.clan_disband().unwrap();
    f.result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    let (mut event, mut info, mut relations) = (false, None, None);
    f.receive(&mut b, |message| {
        match message {
            ServerMessage::ClanEvent(update) if update.kind == ClanEventKind::Disbanded => event = true,
            ServerMessage::ClanInfo(update) => info = Some(update.clan.is_none()),
            ServerMessage::ClanRelations(update) => relations = Some(update.relations.is_empty()),
            _ => {}
        }
        (event && info.is_some() && relations.is_some()).then_some(())
    })
    .await;
    assert_eq!((info, relations), (Some(true), Some(true)));
    let relations = f
        .receive(&mut allied, |message| match message {
            ServerMessage::ClanRelations(relations) => Some(relations.relations),
            _ => None,
        })
        .await;
    assert!(relations.is_empty());
    let (clans, members) = f.stored().await;
    assert_eq!(
        members.len(),
        1,
        "only the allied clan's member remains: {members:?}"
    );
    assert!(clans.iter().all(|clan| clan.alliance == 0), "{clans:?}");
    assert!(f.disbanded("Blue").await);
    for index in 3..6 {
        assert_eq!(f.pending(f.ids[index]).await.len(), 1);
        let (mut member, entry) = f.enter(index).await;
        assert!(entry.self_state.social.unwrap().clan.is_none());
        assert_eq!(
            f.clan_event(&mut member, ClanEventKind::Disbanded)
                .await
                .other
                .as_deref(),
            Some("Blue")
        );
        if index == 3 {
            f.create(&mut member, "Green").await;
        }
    }
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-050, CSS-051 (T-CSS-06): notices with their limit, cleaning and clearing; clan chat in
/// `world` and `zone` scope reaches exactly its audience; a clanless sender gets `no_channel`.
#[tokio::test]
async fn t_css_06_notice_limits_and_chat_scopes() {
    let _timed = Timed::start("t_css_06");
    for scope in ["world", "zone"] {
        let text = format!("[clans]\nnotice_max=12\nchat_scope={scope:?}\n");
        let f = Social::launch(
            social(&text),
            &[("Alice", 1, 1), ("Bobby", 1, 2), ("Carol", 1, 1)],
            |db, ids| {
                seed_clan(db, &ids[..2], "Blue");
            },
        )
        .await;
        let (mut a, _) = f.enter(0).await;
        let (mut b, be) = f.enter(1).await;
        let (mut c, _) = f.enter(2).await;
        a.clan_notice_set(ClanNoticeSet {
            text: "0123456789abc".into(),
        })
        .unwrap();
        f.result(&mut a, SocialAction::ClanNotice, SocialCode::TooLong)
            .await;
        for (text, expected) in [("Hi\r\nthere", "Hi\nthere"), ("", "")] {
            a.clan_notice_set(ClanNoticeSet { text: text.into() }).unwrap();
            f.clan_event(&mut b, ClanEventKind::Notice).await;
            let notice = f
                .receive(&mut b, |message| match message {
                    ServerMessage::ClanInfo(info) => info.clan.map(|record| record.notice),
                    _ => None,
                })
                .await;
            assert_eq!(notice, expected);
            f.result(&mut a, SocialAction::ClanNotice, SocialCode::Ok).await;
        }
        assert_eq!(f.stored_clan("Blue").await.unwrap().notice, "");
        let line = ChatSend {
            channel: ChatChannel::Clan,
            to: None,
            text: "Hello clan".into(),
        };
        c.send_chat(line.clone()).unwrap();
        let reason = f
            .receive(&mut c, |message| match message {
                ServerMessage::ChatFail(failure) => Some(failure.reason),
                _ => None,
            })
            .await;
        assert_eq!(reason, ChatFailReason::NoChannel);
        a.send_chat(line).unwrap();
        let own = f
            .receive(&mut a, |message| match message {
                ServerMessage::ChatReceive(line) => Some(line),
                _ => None,
            })
            .await;
        assert_eq!(own.text, "Hello clan");
        let seen = f.drain(&mut b, be.entity, 2).await;
        let heard: Vec<_> = seen
            .iter()
            .filter_map(|message| match message {
                ServerMessage::ChatReceive(line) => Some(line.from.as_str()),
                _ => None,
            })
            .collect();
        if scope == "world" {
            assert_eq!(heard, ["Alice"]);
        } else {
            assert!(heard.is_empty(), "{heard:?}");
        }
        f.world.harness.shutdown().await.unwrap();
    }
}

/// CSS-080, CSS-081 (T-CSS-10): the tag in `EntitySpawn` and `CharState` carries the clan grade
/// and the 32-bit cloak colour; a cloak change reaches the viewers.
#[tokio::test]
async fn t_css_10_spawn_self_state_and_cloak_updates() {
    let _timed = Timed::start("t_css_10_spawn");
    let f = Social::launch(
        social(""),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
        },
    )
    .await;
    let (_a, ae) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let api = f.clans();
    let membership = api.membership(f.ids[0]).unwrap();
    api.set_cloak(membership.clan, 42, 0x123456).await.unwrap();
    let update = f
        .receive(&mut b, |message| match message {
            ServerMessage::EntitySocial(update) if update.id == ae.entity => {
                update.social.clan.filter(|clan| clan.cloak == 42)
            }
            _ => None,
        })
        .await;
    assert_eq!(
        (update.grade, update.cloak_colour, update.name.as_str()),
        (5, 0x123456, "Blue")
    );
    let (_c, _, zone) = f.enter_with_entry(2).await;
    let tag = zone
        .entities
        .iter()
        .find(|spawn| spawn.id == ae.entity)
        .unwrap()
        .social
        .as_ref()
        .unwrap();
    assert_eq!(tag.clan.as_ref().unwrap().cloak_colour, 0x123456);
    to_character_select(&f, &mut b).await;
    let entry = b.select_character(f.ids[1].0).await.unwrap();
    b.zone_ready(entry.zone).await.unwrap();
    let own = entry.self_state.social.unwrap().clan.unwrap();
    assert_eq!(
        (own.id, own.cloak, own.cloak_colour),
        (membership.clan, 42, 0x123456)
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-081 (T-CSS-10): three tag changes in one tick send one `EntitySocial` per online member
/// to each viewer, carrying the last state.
#[tokio::test]
async fn t_css_10_one_social_update_per_tick() {
    let _timed = Timed::start("t_css_10_tick");
    let f = Social::launch(social(""), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan(db, ids, "Blue");
    })
    .await;
    let (mut a, ae) = f.enter(0).await;
    let (mut b, be) = f.enter(1).await;
    // Settle the entry traffic first.
    f.drain(&mut a, ae.entity, 1).await;
    f.drain(&mut b, be.entity, 0).await;
    let api = f.clans();
    let clan = api.membership(f.ids[0]).unwrap().clan;
    for (cloak, colour) in [(40, 0xabcdef), (41, 0xbbccdd), (42, 0x12abcd)] {
        api.set_cloak(clan, cloak, colour).await.unwrap();
    }
    f.world.tick(1).await.unwrap();
    for (bot, entity) in [(&mut a, ae.entity), (&mut b, be.entity)] {
        let seen = zone_barrier(bot, entity).await;
        let updates: Vec<_> = seen
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntitySocial(update) => Some(update),
                _ => None,
            })
            .collect();
        let mut ids: Vec<_> = updates.iter().map(|update| update.id).collect();
        ids.sort_unstable();
        let mut expected = vec![ae.entity, be.entity];
        expected.sort_unstable();
        assert_eq!(ids, expected, "{updates:?}");
        for update in updates {
            let tag = update.social.clan.as_ref().unwrap();
            assert_eq!((tag.cloak, tag.cloak_colour), (42, 0x12abcd));
        }
    }
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-160 (T-CSS-18): `clan disband` and `clan restore` need level 3. A restore brings back a
/// disbanded clan with its chief alone, refused while the chief is in another clan
/// (`AlreadyInClan`) and for a name with no disbanded clan (`NotFound`); the chief is told.
#[tokio::test]
async fn css_160_gm_restore_brings_back_a_disbanded_clan_with_its_chief_alone() {
    let _timed = Timed::start("css_160_restore");
    let f = Social::launch(
        social(""),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Gamer", 1, 1),
            ("Admin", 1, 1),
        ],
        |db, ids| {
            seed_clan(db, &ids[..2], "Red");
            seed_clan(db, &ids[2..3], "Green");
            seed_gm(db, "Gamer", GmLevel::GameMaster);
            seed_gm(db, "Admin", GmLevel::Administrator);
        },
    )
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut gamer, _) = f.enter(3).await;
    let (mut admin, _) = f.enter(4).await;
    let api = f.clans();

    assert!(!gm_reply(&mut gamer, "clan disband Red").await.ok);
    gm(&mut admin, "clan disband Red").await;
    assert!(api.membership(f.ids[0]).is_none());
    assert!(!gm_reply(&mut gamer, "clan restore Red").await.ok);
    for (line, refusal) in [
        ("clan restore Nobody", "NotFound"),
        ("clan restore Green", "NotFound"),
    ] {
        let reply = gm_reply(&mut admin, line).await;
        assert!(!reply.ok && reply.text.contains(refusal), "{line}: {reply:?}");
    }
    gm(&mut admin, "clan add Green Alice").await;
    let reply = gm_reply(&mut admin, "clan restore Red").await;
    assert!(!reply.ok && reply.text.contains("AlreadyInClan"), "{reply:?}");
    gm(&mut admin, "clan remove Alice").await;
    assert!(api.membership(f.ids[0]).is_none());

    let text = gm(&mut admin, "clan restore Red").await;
    let chief = api.membership(f.ids[0]).expect("chief restored");
    assert_eq!(text, format!("restored clan {}", chief.clan));
    assert!(api.membership(f.ids[1]).is_none());
    f.receive(&mut alice, |message| match message {
        ServerMessage::ClanInfo(info) if info.clan.as_ref().is_some_and(|clan| clan.name == "Red") => {
            Some(())
        }
        _ => None,
    })
    .await;
    let reply = gm_reply(&mut admin, "clan restore Red").await;
    assert!(!reply.ok && reply.text.contains("NotFound"), "{reply:?}");
    f.world.harness.shutdown().await.unwrap();
}
