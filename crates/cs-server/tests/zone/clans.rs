use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, ClanCreate, ClanEventKind, ClanInvite, ClanInviteAnswer,
    ClanNoticeSet, ClanRemove, ClanTransfer, SocialAction, SocialCode, SocialResult,
};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{CharacterState, NewCharacter, clans as db_clans};

use super::{ground::receive, *};

pub(super) struct Fixture {
    pub(super) server: Server,
    pub(super) tls: BotTls,
    pub(super) database: PathBuf,
    pub(super) ids: Vec<CharId>,
    _directory: TempDir,
}

impl Fixture {
    pub(super) async fn launch(
        social: &str,
        names: &[(&str, u8, u16)],
        prepare: impl FnOnce(&SqliteStorage, &[CharId], &std::path::Path),
    ) -> Self {
        Self::launch_with(social, names, prepare, |_| {}, None).await
    }

    pub(super) async fn launch_with(
        social: &str,
        names: &[(&str, u8, u16)],
        prepare: impl FnOnce(&SqliteStorage, &[CharId], &std::path::Path),
        configure: impl FnOnce(&mut ServerConfig),
        delay: Option<cs_storage::WriteDelayHandle>,
    ) -> Self {
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("social", social)),
            ..Default::default()
        });
        Self::launch_release(&release, names, prepare, configure, delay).await
    }

    pub(super) async fn launch_release(
        release: &BuiltRelease,
        names: &[(&str, u8, u16)],
        prepare: impl FnOnce(&SqliteStorage, &[CharId], &std::path::Path),
        configure: impl FnOnce(&mut ServerConfig),
        delay: Option<cs_storage::WriteDelayHandle>,
    ) -> Self {
        let (_directory, _, mut config, tls) = fixture(release);
        config.worlds[0].simulation_seed = Some(11);
        config.limits.rate_social_burst = 32;
        config.login.password_hash.memory_kib = 1024;
        configure(&mut config);
        seed(&config, &names.iter().map(|entry| entry.0).collect::<Vec<_>>());
        let database = config.storage.path.clone();
        let db = SqliteStorage::open_default(&database).unwrap();
        let ids: Vec<_> = names
            .iter()
            .map(|&(name, nation, zone)| {
                let account = db.get_account_by_name(name).unwrap().unwrap();
                db.create_character(&NewCharacter {
                    account_id: account.id,
                    world: WORLD,
                    slot: 0,
                    name: name.into(),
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
                        ..Default::default()
                    },
                })
                .unwrap()
                .id
            })
            .collect();
        prepare(&db, &ids, &database);
        drop(db);
        #[cfg(feature = "test-hooks")]
        let server = match delay {
            Some(delay) => Server::start_with_write_delay(config, delay).await.unwrap(),
            None => Server::start(config).await.unwrap(),
        };
        #[cfg(not(feature = "test-hooks"))]
        let server = {
            assert!(delay.is_none());
            Server::start(config).await.unwrap()
        };
        Self {
            server,
            tls,
            database,
            ids,
            _directory,
        }
    }

    pub(super) async fn enter(&self, name: &str, index: usize) -> (Bot, EnterWorld) {
        enter(&self.server, self.tls.clone(), name, self.ids[index]).await
    }

    /// Enter the world and keep what arrived while the zone loaded.
    pub(super) async fn enter_with_entry(&self, name: &str, index: usize) -> (Bot, cs_bot::ZoneEntry) {
        let mut bot = world(&self.server, self.tls.clone(), name).await;
        let enter = timeout(WAIT, bot.select_character(self.ids[index].0))
            .await
            .unwrap()
            .unwrap();
        let entry = timeout(WAIT, bot.zone_ready(enter.zone)).await.unwrap().unwrap();
        (bot, entry)
    }

    pub(super) fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.database).unwrap()
    }
}

fn clan_create(bot: &Bot, name: &str) {
    bot.clan_create(ClanCreate { name: name.into() }).unwrap();
}

pub(super) async fn result(
    bot: &mut Bot,
    expected_action: SocialAction,
    expected_code: SocialCode,
) -> SocialResult {
    let result = receive(bot, |message| match message {
        ServerMessage::SocialResult(result) if result.action == expected_action => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, expected_code, "{result:?}");
    result
}

async fn create(bot: &mut Bot, name: &str) {
    clan_create(bot, name);
    result(bot, SocialAction::ClanCreate, SocialCode::Ok).await;
}

async fn invite(from: &Bot, to: &mut Bot, target: u32) -> u32 {
    from.clan_invite(ClanInvite { target }).unwrap();
    receive(to, |message| match message {
        ServerMessage::ClanInvited(invite) => Some(invite.invite),
        _ => None,
    })
    .await
}

fn answer(bot: &Bot, invite: u32) {
    bot.clan_invite_answer(ClanInviteAnswer { invite, accept: true })
        .unwrap();
}

async fn join(from: &mut Bot, to: &mut Bot, target: u32) {
    let id = invite(from, to, target).await;
    answer(to, id);
    result(to, SocialAction::ClanJoin, SocialCode::Ok).await;
    result(from, SocialAction::ClanInvite, SocialCode::Ok).await;
}

async fn clan_event(bot: &mut Bot, kind: ClanEventKind) -> cs_bot::proto::ClanEvent {
    receive(bot, |message| match message {
        ServerMessage::ClanEvent(event) if event.kind == kind => Some(event),
        _ => None,
    })
    .await
}

pub(crate) fn seed_clan(db: &SqliteStorage, ids: &[CharId], name: &str) -> u32 {
    let mut members = ids
        .iter()
        .copied()
        .enumerate()
        .map(|(index, id)| db_clans::Member {
            character: id,
            clan: 0,
            name: String::new(),
            level: 3,
            class: 1,
            duty: if index == 0 { 1 } else { 2 },
            joined: 1,
            donated: 0,
            last_online: 1,
            note: String::new(),
        });
    let chief = members.next().unwrap();
    let mut clan = db_clans::Clan::new(1, name.into(), chief.character, 1, 5, 1);
    let WorldResponse::Clan(db_clans::Response::Created(id)) = db
        .world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Create {
            world: WORLD,
            clan: clan.clone(),
            chief,
            payment: None,
        })))
        .unwrap()
    else {
        unreachable!("failed seed clan")
    };
    clan.id = id;
    let upsert = members
        .map(|mut member| {
            member.clan = id;
            member
        })
        .collect();
    let change = db_clans::Change {
        clan,
        upsert,
        remove: vec![],
        pending: vec![],
        disband: None,
        conflict_end: None,
        alliances: Vec::new(),
    };
    db.world_request(&WorldRequest::Clan(Box::new(db_clans::Request::Change {
        actor: None,
        change,
    })))
    .unwrap();
    id
}

#[tokio::test]
async fn t_css_01_clan_profile_defaults_and_bounds() {
    let default = Fixture::launch("", &[("Alice", 1, 1)], |_, _, _| {}).await;
    let (mut bot, _) = default.enter("Alice", 0).await;
    create(&mut bot, "Defaults").await;
    bot.clan_members_request().unwrap();
    let list = receive(&mut bot, |message| match message {
        ServerMessage::ClanMembers(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!((list.max, list.members[0].duty), (50, 1));
    default.server.shutdown().await.unwrap();

    let bounded = Fixture::launch(
        "[clans]\nmember_max=250\nnotice_max=1024\ntransfer_rows=8\ninvite_timeout=300\n",
        &[("Alice", 1, 1)],
        |_, _, _| {},
    )
    .await;
    let (mut bot, _) = bounded.enter("Alice", 0).await;
    create(&mut bot, "Bounds").await;
    bot.clan_members_request().unwrap();
    assert_eq!(
        receive(&mut bot, |message| match message {
            ServerMessage::ClanMembers(list) => Some(list.max),
            _ => None,
        })
        .await,
        250
    );
    bounded.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_02_creation_order_money_fold_and_hold() {
    let f = Fixture::launch(
        "[clans]\ncreate_cost=40\n[clans.name]\nchars='ascii_alnum'\n",
        &[("Alice", 1, 1), ("Bobby", 2, 1)],
        |_, _, _| {},
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    clan_create(&a, "!");
    result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid).await;
    clan_create(&a, "TwentyfiveCharactersLonger");
    result(&mut a, SocialAction::ClanCreate, SocialCode::NameTooLong).await;
    clan_create(&a, "Blue");
    let changed = receive(&mut a, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_proto::InventoryReason::Clan => {
            Some(update)
        }
        ServerMessage::SocialResult(result) => panic!("reply before payment: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(changed.money, Some(60));
    assert_eq!(
        result(&mut a, SocialAction::ClanCreate, SocialCode::Ok)
            .await
            .amount,
        Some(40)
    );
    let db = f.sql();
    let audits: i64 = db
        .query_row("SELECT count(*) FROM item_log WHERE kind='clan'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(audits, 1);
    clan_create(&a, "!");
    result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid).await;
    clan_create(&a, "Red");
    result(&mut a, SocialAction::ClanCreate, SocialCode::AlreadyInClan).await;
    clan_create(&b, "bLUE");
    result(&mut b, SocialAction::ClanCreate, SocialCode::NameTaken).await;
    a.clan_disband().unwrap();
    result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    clan_create(&b, "blue");
    result(&mut b, SocialAction::ClanCreate, SocialCode::NameTaken).await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_02_npc_create_requires_an_open_offering() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[clans]\ncreate_npc=true")),
        extra_files: BTreeMap::from([
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=7\nkind='npc'\nnation=1\nrun_speed=0.0",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=7\naggression='peaceful'\nsearch_range=0.0\ntalk='auto'\nmenu=1",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='clan_create',action='clan_create'}]",
            ),
            (
                "zones/synthetic.cszsrv",
                "format=1\nstart={position=[4.0,0.0,4.0],heading=0.0}\n[[spawn]]\ntemplate=7\nposition=[4.0,0.0,4.0]\nheading=0.0",
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(&release, &[("Alice", 1, 1)], |_, _, _| {}, |_| {}, None).await;
    let mut a = world(&f.server, f.tls.clone(), "Alice").await;
    let entry = a.select_character(f.ids[0].0).await.unwrap();
    let entered = a.zone_ready(entry.zone).await.unwrap();
    let npc = entered.npcs().find(|npc| npc.template == 7).unwrap().id;
    clan_create(&a, "Blue");
    result(&mut a, SocialAction::ClanCreate, SocialCode::WrongPlace).await;
    a.interact(npc).unwrap();
    let menu = receive(&mut a, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu.menu),
        _ => None,
    })
    .await;
    a.npc_menu_choice(npc, menu, 0).unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::ClanCreateOpen(open) => Some(open),
        _ => None,
    })
    .await;
    create(&mut a, "Blue").await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_03_invitation_owner_reservation_blocks_and_tag() {
    let f = Fixture::launch(
        "[clans]\nmember_max=2\n",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |_, ids, path| {
            let raw = rusqlite::Connection::open(path).unwrap();
            raw.execute(
                "INSERT INTO blocks VALUES (?1, ?2, 0)",
                [i64::try_from(ids[2].0).unwrap(), i64::try_from(ids[0].0).unwrap()],
            )
            .unwrap();
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, be) = f.enter("Bobby", 1).await;
    let (mut c, ce) = f.enter("Carol", 2).await;
    create(&mut a, "Blue").await;
    a.clan_invite(ClanInvite { target: ce.entity }).unwrap();
    result(&mut a, SocialAction::ClanInvite, SocialCode::Declined).await;
    let id = invite(&a, &mut b, be.entity).await;
    answer(&c, id);
    a.clan_invite(ClanInvite { target: be.entity }).unwrap();
    result(&mut a, SocialAction::ClanInvite, SocialCode::Busy).await;
    answer(&b, id);
    result(&mut b, SocialAction::ClanJoin, SocialCode::Ok).await;
    let tag = receive(&mut c, |message| match message {
        ServerMessage::EntitySocial(update) if update.id == be.entity => update.social.clan,
        _ => None,
    })
    .await;
    assert_eq!(tag.name, "Blue");
    result(&mut a, SocialAction::ClanInvite, SocialCode::Ok).await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_04_transfer_interval_members_and_offline_removal() {
    let f = Fixture::launch(
        "[clans]\ntransfer_online=false\nlist_interval=0\n",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut c, _) = f.enter("Carol", 2).await;
    assert_eq!(
        clan_event(&mut a, ClanEventKind::Online).await.name.as_deref(),
        Some("Carol")
    );
    a.clan_members_request().unwrap();
    let list = receive(&mut a, |message| match message {
        ServerMessage::ClanMembers(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!(
        list.members
            .iter()
            .map(|m| (m.name.as_str(), m.online))
            .collect::<Vec<_>>(),
        [("Alice", true), ("Carol", true), ("Bobby", false)]
    );
    a.clan_transfer_candidates_request().unwrap();
    let names = receive(&mut a, |message| match message {
        ServerMessage::ClanTransferCandidates(list) => Some(list.names),
        _ => None,
    })
    .await;
    assert_eq!(names, ["Bobby", "Carol"]);
    a.clan_remove(ClanRemove { name: "Bobby".into() }).unwrap();
    result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    let (mut b, entry) = f.enter("Bobby", 1).await;
    assert!(entry.self_state.social.unwrap().clan.is_none());
    let removed = clan_event(&mut b, ClanEventKind::Removed).await;
    assert_eq!(
        (removed.name.as_deref(), removed.other.as_deref()),
        (Some("Bobby"), Some("Blue"))
    );
    a.clan_transfer(ClanTransfer { name: "Carol".into() }).unwrap();
    result(&mut a, SocialAction::ClanTransfer, SocialCode::Ok).await;
    c.clan_transfer(ClanTransfer { name: "Alice".into() }).unwrap();
    result(&mut c, SocialAction::ClanTransfer, SocialCode::TooSoon).await;
    c.clan_leave().unwrap();
    result(&mut c, SocialAction::ClanLeave, SocialCode::Ok).await;
    assert_eq!(
        f.server.clans(WORLD).unwrap().membership(f.ids[0]).unwrap().duty,
        1
    );
    f.server.shutdown().await.unwrap();
}

fn link_alliance(path: &std::path::Path, leader: u32, other: u32) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute(
        "UPDATE clans SET alliance = ?1 WHERE id IN (?1, ?2)",
        [leader, other],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO alliances (clan, alliance, joined) VALUES (?1, ?1, 0), (?2, ?1, 0)",
        [leader, other],
    )
    .unwrap();
}

#[tokio::test]
async fn t_css_05_disband_online_and_offline_members() {
    let offline: Vec<_> = (0..30).map(|index| format!("Offline{index:02}")).collect();
    let mut players = vec![
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Carol", 1, 1),
        ("Allied", 1, 2),
    ];
    players.extend(offline.iter().map(|name| (name.as_str(), 1, 1)));
    let f = Fixture::launch("", &players, |db, ids, path| {
        let members: Vec<_> = ids
            .iter()
            .enumerate()
            .filter_map(|(i, &id)| (i != 3).then_some(id))
            .collect();
        let leader = seed_clan(db, &members, "Blue");
        let other = seed_clan(db, &ids[3..4], "Gold");
        link_alliance(path, leader, other);
    })
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut c, _) = f.enter("Carol", 2).await;
    let (mut allied, _) = f.enter("Allied", 3).await;
    a.clan_disband().unwrap();
    result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
    clan_event(&mut b, ClanEventKind::Disbanded).await;
    clan_event(&mut c, ClanEventKind::Disbanded).await;
    let relations = receive(&mut allied, |message| match message {
        ServerMessage::ClanRelations(relations) => Some(relations.relations),
        _ => None,
    })
    .await;
    assert!(relations.is_empty());
    let conn = f.sql();
    let remaining: i64 = conn
        .query_row("SELECT count(*) FROM clan_members", [], |row| row.get(0))
        .unwrap();
    assert_eq!(remaining, 1, "only the allied clan's member remains");
    let alliances: i64 = conn
        .query_row("SELECT count(*) FROM alliances", [], |row| row.get(0))
        .unwrap();
    assert_eq!(alliances, 0);
    for (index, name) in offline.iter().enumerate() {
        let (mut member, entry) = f.enter(name, index + 4).await;
        assert!(entry.self_state.social.unwrap().clan.is_none());
        assert_eq!(
            clan_event(&mut member, ClanEventKind::Disbanded)
                .await
                .other
                .as_deref(),
            Some("Blue")
        );
        if index == 0 {
            create(&mut member, "Green").await;
        }
    }
    // Acknowledged entries are removed by a storage write that may still be in flight.
    let drained = tokio::time::timeout(crate::WAIT, async {
        loop {
            let remaining: i64 = conn
                .query_row("SELECT count(*) FROM social_pending", [], |row| row.get(0))
                .unwrap();
            if remaining == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;
    assert!(
        drained.is_ok(),
        "social_pending entries remain after acknowledgement"
    );
    f.server.shutdown().await.unwrap();
}

/// CSS-157 (CHA-004): a deleted chief leaves its clan as CSS-032, by `clans.chief_leave` with
/// `refuse` treated as `transfer`. The online successor is told at once; a disband reaches the
/// remaining member; the deleted character keeps no pending entry.
#[tokio::test]
async fn css_157_deleted_chief_leaves_by_chief_leave() {
    for mode in ["transfer", "disband", "refuse"] {
        let f = Fixture::launch(
            &format!("[clans]\nchief_leave='{mode}'\n"),
            &[("Alice", 1, 1), ("Bobby", 1, 1)],
            |db, ids, _| {
                seed_clan(db, ids, "Blue");
            },
        )
        .await;
        let (mut b, _) = f.enter("Bobby", 1).await;
        let mut a = world(&f.server, f.tls.clone(), "Alice").await;
        let deleted = a.delete_character(f.ids[0].0, "Alice").await.unwrap();
        assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok, "{mode}");
        let clans = f.server.clans(WORLD).unwrap();
        let (chief, disbanded): (i64, bool) = f
            .sql()
            .query_row(
                "SELECT chief, disbanded IS NOT NULL FROM clans WHERE name = 'Blue'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        if mode == "disband" {
            let event = clan_event(&mut b, ClanEventKind::Disbanded).await;
            assert_eq!(event.other.as_deref(), Some("Blue"));
            assert!(clans.membership(f.ids[1]).is_none());
            assert!(disbanded);
        } else {
            let event = clan_event(&mut b, ClanEventKind::Chief).await;
            assert_eq!(
                (event.name.as_deref(), event.other.as_deref()),
                (Some("Alice"), Some("Bobby")),
                "{mode}"
            );
            assert_eq!(clans.membership(f.ids[1]).unwrap().duty, 1, "{mode}");
            assert_eq!(
                (chief, disbanded),
                (i64::try_from(f.ids[1].0).unwrap(), false),
                "{mode}"
            );
        }
        assert!(clans.membership(f.ids[0]).is_none(), "{mode}");
        let pending: i64 = f
            .sql()
            .query_row(
                "SELECT count(*) FROM social_pending WHERE character = ?",
                [i64::try_from(f.ids[0].0).unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0, "{mode}");
        f.server.shutdown().await.unwrap();
    }
}

/// Clan events received before the answer to a member-list request. Both travel on the member's
/// ordered clan stream, so an event sent before the list was answered is among them.
async fn events_before_members(bot: &mut Bot) -> (Vec<cs_bot::proto::ClanEvent>, cs_bot::proto::ClanMembers) {
    bot.clan_members_request().unwrap();
    let mut events = Vec::new();
    let list = receive(bot, |message| match message {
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

async fn to_character_select(bot: &mut Bot) {
    bot.send(cs_bot::proto::ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(bot, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
}

/// T-CSS-02 (CSS-020): the clan name matrix for each `clans.name.chars` mode and a blocked word
/// for use `clan`. The name is checked before membership (CSS-022), so after its first clan the
/// creator gets `already_in_clan` for every name the rule accepts.
#[tokio::test]
async fn t_css_02_name_matrix_for_each_character_mode_and_filtered_words() {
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
        let social = format!("[clans.name]\nchars='{chars}'\n");
        let release = build_synthetic_release(ReleaseOverrides {
            profile_values: Some(("social", social.as_str())),
            blocked_name: Some("Admin"),
            ..Default::default()
        });
        let f = Fixture::launch_release(&release, &[("Alice", 1, 1)], |_, _, _| {}, |_| {}, None).await;
        let (mut a, _) = f.enter("Alice", 0).await;
        for name in refused.iter().chain(["aDmIn", "x"].iter()) {
            clan_create(&a, name);
            result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid).await;
        }
        create(&mut a, accepted[0]).await;
        for name in &accepted[1..] {
            clan_create(&a, name);
            result(&mut a, SocialAction::ClanCreate, SocialCode::AlreadyInClan).await;
        }
        for name in refused {
            clan_create(&a, name);
            result(&mut a, SocialAction::ClanCreate, SocialCode::NameInvalid).await;
        }
        f.server.shutdown().await.unwrap();
    }
}

/// T-CSS-04 (CSS-032): leaving in each `chief_leave` mode and outside `clans.action_zones`.
/// `refuse` answers `no_permission`; `disband` disbands (CSS-040, answered as CSS-041 says);
/// `transfer` hands the chief duty on and, for a chief left alone, disbands the clan.
#[tokio::test]
async fn t_css_04_leaving_in_each_chief_leave_mode() {
    for mode in ["refuse", "disband", "transfer", "zone"] {
        let social = if mode == "zone" {
            "[clans]\naction_zones=[2]\n".to_owned()
        } else {
            format!("[clans]\nchief_leave='{mode}'\n")
        };
        let f = Fixture::launch(&social, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids, _| {
            seed_clan(db, ids, "Blue");
        })
        .await;
        let (mut a, _) = f.enter("Alice", 0).await;
        let (mut b, _) = f.enter("Bobby", 1).await;
        let api = f.server.clans(WORLD).unwrap();
        let disbanded = || -> bool {
            f.sql()
                .query_row(
                    "SELECT disbanded IS NOT NULL FROM clans WHERE name = 'Blue'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        match mode {
            "zone" => {
                b.clan_leave().unwrap();
                result(&mut b, SocialAction::ClanLeave, SocialCode::WrongZone).await;
                a.clan_leave().unwrap();
                result(&mut a, SocialAction::ClanLeave, SocialCode::WrongZone).await;
                assert!(api.membership(f.ids[1]).is_some());
            }
            "refuse" => {
                a.clan_leave().unwrap();
                result(&mut a, SocialAction::ClanLeave, SocialCode::NoPermission).await;
                b.clan_leave().unwrap();
                result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
                let left = clan_event(&mut a, ClanEventKind::Left).await;
                assert_eq!(left.name.as_deref(), Some("Bobby"));
                // Even alone, a refusing chief must transfer or disband first.
                a.clan_leave().unwrap();
                result(&mut a, SocialAction::ClanLeave, SocialCode::NoPermission).await;
                assert_eq!(api.membership(f.ids[0]).unwrap().duty, 1);
                assert!(!disbanded());
            }
            "disband" => {
                a.clan_leave().unwrap();
                result(&mut a, SocialAction::ClanDisband, SocialCode::Ok).await;
                clan_event(&mut b, ClanEventKind::Disbanded).await;
                assert!(api.membership(f.ids[0]).is_none());
                assert!(api.membership(f.ids[1]).is_none());
                assert!(disbanded());
            }
            _ => {
                a.clan_leave().unwrap();
                result(&mut a, SocialAction::ClanLeave, SocialCode::Ok).await;
                let chief = clan_event(&mut b, ClanEventKind::Chief).await;
                assert_eq!(
                    (chief.name.as_deref(), chief.other.as_deref()),
                    (Some("Alice"), Some("Bobby"))
                );
                assert!(api.membership(f.ids[0]).is_none());
                assert_eq!(api.membership(f.ids[1]).unwrap().duty, 1);
                assert!(!disbanded());
                b.clan_leave().unwrap();
                result(&mut b, SocialAction::ClanDisband, SocialCode::Ok).await;
                assert!(api.membership(f.ids[1]).is_none());
                assert!(disbanded());
            }
        }
        f.server.shutdown().await.unwrap();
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
permissions=['appoint']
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

async fn set_duty(bot: &mut Bot, name: &str, duty: u8, code: SocialCode) {
    bot.clan_set_duty(cs_bot::proto::ClanSetDuty {
        name: name.into(),
        duty,
    })
    .unwrap();
    result(bot, SocialAction::ClanDuty, code).await;
}

/// T-CSS-04 (CSS-034): `ClanSetDuty` permission, appointable and external rows, membership,
/// `duty_offline`, the duty `max` and the `sort` checks, the chief's exemption, the join duty
/// removing an appointment, and the updates to the clan, the member and its viewers.
#[tokio::test]
async fn t_css_04_set_duty_checks_capacity_and_updates() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[clans]\nduty_offline=false\n")),
        extra_files: BTreeMap::from([("tables/clan_duties.toml", DUTIES)]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, bob) = f.enter("Bobby", 1).await;
    let (mut c, _) = f.enter("Carol", 2).await;
    let api = f.server.clans(WORLD).unwrap();
    let duty = |index: usize| api.membership(f.ids[index]).unwrap().duty;

    set_duty(&mut b, "Carol", 4, SocialCode::NoPermission).await;
    set_duty(&mut a, "Bobby", 5, SocialCode::NoPermission).await;
    set_duty(&mut a, "Bobby", 6, SocialCode::NoPermission).await;
    set_duty(&mut a, "Nobody", 4, SocialCode::NotMember).await;
    set_duty(&mut a, "Dave", 4, SocialCode::Offline).await;
    assert_eq!((duty(1), duty(2), duty(3)), (2, 2, 2));

    set_duty(&mut a, "Bobby", 3, SocialCode::Ok).await;
    let event = clan_event(&mut c, ClanEventKind::Duty).await;
    assert_eq!((event.name.as_deref(), event.value), (Some("Bobby"), Some(3)));
    let info = receive(&mut b, |message| match message {
        ServerMessage::ClanInfo(info) if info.duty == 3 => Some(info),
        _ => None,
    })
    .await;
    assert!(info.clan.is_some());
    let tag = receive(&mut c, |message| match message {
        ServerMessage::EntitySocial(update) if update.id == bob.entity => update.social.clan,
        _ => None,
    })
    .await;
    assert_eq!(tag.duty, 3);

    set_duty(&mut a, "Carol", 3, SocialCode::ClanFull).await;
    set_duty(&mut b, "Alice", 4, SocialCode::NoPermission).await;
    // Bobby (sort 10) appoints below both the old (100) and the new (50) duty.
    set_duty(&mut b, "Carol", 4, SocialCode::Ok).await;
    assert_eq!(duty(2), 4);
    // Not to a duty sorted at or above its own (5 < 10); the chief is exempt.
    set_duty(&mut b, "Carol", 7, SocialCode::NoPermission).await;
    set_duty(&mut a, "Carol", 7, SocialCode::Ok).await;
    set_duty(&mut b, "Carol", 2, SocialCode::NoPermission).await;
    // The join duty is not appointable but removes an appointment.
    set_duty(&mut a, "Carol", 2, SocialCode::Ok).await;
    assert_eq!((duty(1), duty(2)), (3, 2));
    f.server.shutdown().await.unwrap();
}

/// T-CSS-04 (CSS-036): online and offline lines reach the other online members, and
/// `clans.online_lines = false` suppresses both.
#[tokio::test]
async fn t_css_04_online_lines_and_their_suppression() {
    for lines in [true, false] {
        let social = format!("[clans]\nonline_lines={lines}\nlist_interval=0\n");
        let f = Fixture::launch(&social, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids, _| {
            seed_clan(db, ids, "Blue");
        })
        .await;
        let (mut a, _) = f.enter("Alice", 0).await;
        let (mut b, _) = f.enter("Bobby", 1).await;
        let (events, list) = events_before_members(&mut a).await;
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
        to_character_select(&mut b).await;
        let (events, list) = events_before_members(&mut a).await;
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
        f.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_css_06_notice_cleaning_and_clan_chat_audiences() {
    for scope in ["world", "zone"] {
        let social = format!("[clans]\nnotice_max=12\nchat_scope={scope:?}\n");
        let f = Fixture::launch(
            &social,
            &[("Alice", 1, 1), ("Bobby", 1, 2), ("Carol", 1, 1)],
            |db, ids, _| {
                seed_clan(db, &ids[..2], "Blue");
            },
        )
        .await;
        let (mut a, _) = f.enter("Alice", 0).await;
        let (mut b, be) = f.enter("Bobby", 1).await;
        let (mut c, _) = f.enter("Carol", 2).await;
        a.clan_notice_set(ClanNoticeSet {
            text: "0123456789abc".into(),
        })
        .unwrap();
        result(&mut a, SocialAction::ClanNotice, SocialCode::TooLong).await;
        for (text, expected) in [("Hi\r\nthere", "Hi\nthere"), ("", "")] {
            a.clan_notice_set(ClanNoticeSet { text: text.into() }).unwrap();
            clan_event(&mut b, ClanEventKind::Notice).await;
            let notice = receive(&mut b, |message| match message {
                ServerMessage::ClanInfo(info) => info.clan.map(|record| record.notice),
                _ => None,
            })
            .await;
            assert_eq!(notice, expected);
            result(&mut a, SocialAction::ClanNotice, SocialCode::Ok).await;
        }
        let message = ChatSend {
            channel: ChatChannel::Clan,
            to: None,
            text: "Hello clan".into(),
        };
        c.send_chat(message.clone()).unwrap();
        let reason = receive(&mut c, |message| match message {
            ServerMessage::ChatFail(failure) => Some(failure.reason),
            _ => None,
        })
        .await;
        assert_eq!(reason, ChatFailReason::NoChannel);
        a.send_chat(message).unwrap();
        let own = receive(&mut a, |message| match message {
            ServerMessage::ChatReceive(line) => Some(line),
            _ => None,
        })
        .await;
        assert_eq!(own.text, "Hello clan");
        if scope == "world" {
            let from = receive(&mut b, |message| match message {
                ServerMessage::ChatReceive(line) => Some(line.from),
                _ => None,
            })
            .await;
            assert_eq!(from, "Alice");
        } else {
            zone_barrier(&mut b, be.entity, |message| {
                matches!(message, ServerMessage::ChatReceive(_))
            })
            .await;
        }
        f.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_css_10_spawn_self_state_and_coalesced_cloak_updates() {
    let f = Fixture::launch(
        "",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |_, _, _| {},
    )
    .await;
    let (mut a, ae) = f.enter("Alice", 0).await;
    let (mut b, be) = f.enter("Bobby", 1).await;
    create(&mut a, "Blue").await;
    join(&mut a, &mut b, be.entity).await;
    let api = f.server.clans(WORLD).unwrap();
    let membership = api.membership(f.ids[0]).unwrap();
    api.set_cloak(membership.clan, 42, 0x123456).await.unwrap();
    let update = receive(&mut b, |message| match message {
        ServerMessage::EntitySocial(update) if update.id == ae.entity => {
            update.social.clan.filter(|clan| clan.cloak == 42)
        }
        _ => None,
    })
    .await;
    assert_eq!((update.grade, update.cloak_colour), (5, 0x123456));
    let mut c = world(&f.server, f.tls.clone(), "Carol").await;
    let entry = c.select_character(f.ids[2].0).await.unwrap();
    let zone = c.zone_ready(entry.zone).await.unwrap();
    let tag = zone
        .entities
        .iter()
        .find(|spawn| spawn.id == ae.entity)
        .unwrap()
        .social
        .as_ref()
        .unwrap();
    assert_eq!(tag.clan.as_ref().unwrap().cloak_colour, 0x123456);
    // A fresh entry returns the same clan tag in CharState after the previous connection leaves.
    b.send(ClientMessage::ReturnToCharacterSelect(
        cs_proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut b, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    let entry = b.select_character(f.ids[1].0).await.unwrap();
    b.zone_ready(entry.zone).await.unwrap();
    let own = entry.self_state.social.unwrap().clan.unwrap();
    assert_eq!((own.id, own.cloak_colour), (membership.clan, 0x123456));
    f.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_css_17_slow_and_failed_clan_writes_keep_the_zone_live() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let f = Fixture::launch_with(
        "",
        &[("Alice", 1, 1)],
        |_, _, _| {},
        |config| {
            config.worlds[0].tick_rate_hz = 20;
        },
        Some(delay.clone()),
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let api = f.server.clans(WORLD).unwrap();
    delay.set_delay(Duration::from_millis(500));
    clan_create(&a, "Blue");
    clan_create(&a, "Green");
    result(&mut a, SocialAction::ClanCreate, SocialCode::Busy).await;
    assert!(api.membership(f.ids[0]).is_none());
    timeout(Duration::from_millis(300), wait_for_ticks(&f.server, 1, 3))
        .await
        .unwrap();
    result(&mut a, SocialAction::ClanCreate, SocialCode::Ok).await;
    delay.set_delay(Duration::ZERO);
    let db = f.sql();
    db.execute_batch(
        "CREATE TRIGGER fail_notice BEFORE UPDATE OF notice ON clans
        BEGIN SELECT RAISE(ABORT, 'test clan write failure'); END;",
    )
    .unwrap();
    a.clan_notice_set(ClanNoticeSet {
        text: "Do not publish".into(),
    })
    .unwrap();
    result(&mut a, SocialAction::ClanNotice, SocialCode::Other).await;
    let (clan_count, notice) = db
        .query_row("SELECT count(*), notice FROM clans", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    assert_eq!(clan_count, 1);
    assert!(notice.is_empty());
    a.clan_members_request().unwrap();
    let count = receive(&mut a, |message| match message {
        ServerMessage::ClanMembers(list) => Some(list.members.len()),
        _ => None,
    })
    .await;
    assert_eq!(count, 1);
    f.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_css_10_three_changes_share_one_tick() {
    let f = Fixture::launch_with(
        "",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids, _| {
            seed_clan(db, ids, "Blue");
        },
        |config| {
            config.manual_zone_ticks_for_test = true;
        },
        None,
    )
    .await;
    let (mut a, ae) = f.enter("Alice", 0).await;
    let (mut b, be) = f.enter("Bobby", 1).await;
    let api = f.server.clans(WORLD).unwrap();
    let membership = api.membership(f.ids[0]).unwrap();
    for (cloak, colour) in [(40, 0xabcdef), (41, 0xbbccdd), (42, 0x12abcd)] {
        api.set_cloak(membership.clan, cloak, colour).await.unwrap();
    }
    assert_eq!(
        api.spend_points(membership.clan, i64::MAX as u64 + 1, "bound")
            .await,
        Err(cs_server::clans::api::ClanError::SpendAboveWireLimit)
    );
    advance_ticks(&f.server, 1).await;
    for (bot, entity) in [(&mut a, ae.entity), (&mut b, be.entity)] {
        let mut seen = BTreeSet::new();
        for _ in 0..2 {
            let update = receive(bot, |message| match message {
                ServerMessage::EntitySocial(update) => Some(update),
                _ => None,
            })
            .await;
            assert!(seen.insert(update.id));
            let tag = update.social.clan.unwrap();
            assert_eq!((tag.cloak, tag.cloak_colour), (42, 0x12abcd));
        }
        assert_eq!(seen, BTreeSet::from([ae.entity, be.entity]));
        zone_barrier(bot, entity, |message| {
            matches!(message, ServerMessage::EntitySocial(_))
        })
        .await;
    }
    f.server.shutdown().await.unwrap();
}

/// Q-1988 (specs/49 `rankings.at_midnight`): only a midnight the running clock crosses computes an
/// `at_midnight` ranking; a `clock` set to another day re-bases the remembered day without computing.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn q_1988_a_clock_set_rebases_at_midnight_rankings_and_a_crossing_computes() {
    use cs_server::server::{CombatTestCommand, CombatTestReply};

    async fn gm(bot: &mut Bot, line: &str) -> String {
        bot.gm_command(line).unwrap();
        let result = receive(bot, |message| match message {
            ServerMessage::GmResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert!(result.ok, "{line}: {result:?}");
        result.text
    }

    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "[[row]]\nid=1\nsubject='character'\nscore='level'\nevery=0\nat_midnight=true\n",
        )]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Keeper", 1, 1)],
        |db, ids, _| {
            let account = db.load_character(ids[0]).unwrap().unwrap().account_id.unwrap();
            db.set_gm_level(account, cs_storage::GmLevel::GameMaster).unwrap();
        },
        |config| config.manual_zone_ticks_for_test = true,
        None,
    )
    .await;
    let (mut keeper, _) = f.enter("Keeper", 0).await;
    let clans = f.server.clans(WORLD).unwrap();
    advance_ticks(&f.server, 2).await;
    let today = gm(&mut keeper, "clock").await;
    let [year, month, day]: [u16; 3] = today
        .split_whitespace()
        .next()
        .unwrap()
        .split('-')
        .map(|part| part.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let year = year + 1;

    // A set to another day, at noon and then a minute before midnight: no computation.
    for time in ["12 0", "23 59"] {
        gm(&mut keeper, &format!("clock {year} {month} {day} {time}")).await;
        advance_ticks(&f.server, 3).await;
        sleep(Duration::from_millis(300)).await;
        advance_ticks(&f.server, 1).await;
        assert_eq!(
            clans.ranking_computed_for_test(1),
            None,
            "computed after `clock … {time}`"
        );
    }

    // The running clock crosses midnight: the ranking computes.
    assert!(matches!(
        f.server
            .test_combat(
                WORLD,
                1,
                CombatTestCommand::AdvanceClock {
                    elapsed: Duration::ZERO,
                    game: Duration::from_secs(3600),
                }
            )
            .await,
        Some(CombatTestReply::ClockAdvanced(_))
    ));
    let crossed = gm(&mut keeper, "clock").await;
    assert!(
        !crossed.starts_with(&format!("{year:04}-{month:02}-{day:02}")),
        "{crossed}"
    );
    timeout(WAIT, async {
        while clans.ranking_computed_for_test(1).is_none() {
            advance_ticks(&f.server, 1).await;
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the midnight crossing computes the ranking");
    f.server.shutdown().await.unwrap();
}

#[path = "clans/extensions.rs"]
mod extensions;
