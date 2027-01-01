//! In-process regression tests of session handling (specs/60 TST-044, TST-007,
//! Q-1545) on `cs_server::server::Harness`: the real server, sessions, zones, storage task and
//! protocol frames, with no socket, TLS, database file, tick timer or sleep.
//!
//! Engine #36: an `Interact` with a merchant closed the session with
//! `ProtocolError`. The fix (merge 561cc69b2) gives every valid in-world request the server cannot
//! act on in the sender's phase its reply's refusal, or ignores it with a debug line, and keeps
//! `ProtocolError` for malformed messages and the phases SES-030 defines. The sweep below sends
//! every client request specs/32 makes valid only in `in_world` (MSG-003) in each phase of a world
//! session and checks the outcome: in the world, dead and departing against [`EXPECTED`]; and
//! dropped and counted in `entering` (before `ZoneEntered`; SES-030 as amended by Q-1559), while a
//! zone loads and after leaving the world (MSG-003). fa4956dc5 had made the `entering` case a
//! protocol error again, which brought #36 back for a click before `ZoneEntered`.
//!
//! Run with `cargo test -p cs-server --features test-hooks --test unit_session`. Add
//! `-- --nocapture` to print each test's time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use cs_bot::proto::{
    ClientMessage, DEFAULT_CLIENT_FRAME_LIMIT, Direction, DisconnectReason, EnterWorld, EntityId,
    FrameWriter, Hello, Interact, Logout, Platform, ReturnToCharacterSelect, Role, ServerMessage,
    SessionState, ZoneReady,
};
use cs_bot::{Bot, BotError, LeaveAnswer, Motion, ZoneEntry};
use cs_server::server::{CombatTestCommand, Harness};
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};
use tokio::time::timeout;

#[path = "support/synthetic_release.rs"]
mod synthetic_release;
use synthetic_release::{REALM, SyntheticRelease};

#[path = "unit_session/handshake.rs"]
mod handshake;
#[path = "unit_session/queues.rs"]
mod queues;
#[path = "unit_session/requests.rs"]
mod requests;
#[path = "unit_session/wire_scripts.rs"]
mod wire_scripts;
use requests::Ids;

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
/// A watchdog for a reply that never comes. No passing test waits for it.
const WATCHDOG: Duration = Duration::from_secs(20);
/// How long a sweep waits for an expected reply that has not come after the barrier. Zones
/// complete storage work every 20 ms of Tokio's clock; no passing test waits for this.
const LATE_REPLY: Duration = Duration::from_secs(5);

/// Prints the test's time when it ends (`-- --nocapture`).
struct Timed(&'static str, Instant);

impl Timed {
    fn start(name: &'static str) -> Self {
        Self(name, Instant::now())
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        eprintln!("unit_session {}: {:?}", self.0, self.1.elapsed());
    }
}

/// The merchant's template: an auto-talk NPC with a shop and no menu, which opens the shop
/// straight from `Interact` (ISV-060), as the rehearsal's merchant 201 does.
const MERCHANT: u32 = 2;
/// Where every character starts: 1 m from the merchant, inside `npc.window_range`.
const START: [f32; 3] = [6.0, 0.0, 4.0];
/// A step east that crosses the warp into zone 2.
const INTO_WARP: [f32; 3] = [6.4, 0.0, 4.0];

const NPCS: &str = "[[row]]\nid = 2\n";
const COMBAT: &str = "[[row]]\nid = 2\naggression = 'peaceful'\nshop = 1\n";
const SHOPS: &str = "[[row]]\nid = 1\n";
const LISTINGS: &str = "[[row]]\nshop = 1\nitem = 2001\npage = 0\nplace = 1\nprice = 7\nstock = 8\n";
const ITEMS: &str = "[[row]]\nid = 2001\nname = 'items.stack'\nstack_max = 8\nprice = 20\n";
const AREAS: &str =
    "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\n[[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n";
const SLOTS: &str = "[[row]]\nid = 0\nkey = 'right_hand'\nrole = 'right_hand'\n";
const SPAWNS: &str = r#"
format = 1
start = { position = [6.0, 0.0, 4.0], heading = 0.0 }

[[spawn]]
template = 2
position = [7.0, 0.0, 4.0]
heading = 0.0

[[warp]]
id = 1
trigger = { circle = [6.5, 4.0, 0.15] }
to_zone = 2
to_position = [6.0, 0.0, 4.0]
"#;
/// The second zone has a merchant at the same place.
const SECOND_SPAWNS: &str = r#"
format = 1
start = { position = [6.0, 0.0, 4.0], heading = 0.0 }

[[spawn]]
template = 2
position = [7.0, 0.0, 4.0]
heading = 0.0
"#;

/// The synthetic release with one merchant beside the start of each zone, a warp from zone 1 to
/// zone 2, and a 30 s logout delay in combat (SES-015), so a departure can be held open.
fn release() -> SyntheticRelease {
    synthetic_release::build(&[
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'items', 'logout', 'interest', 'social']\n",
        ),
        ("profile/items.toml", "[npc]\nwindow_range = 3\n"),
        ("profile/logout.toml", "combat_delay = 30\n"),
        ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
        // A long contact interval: the refused friend and block changes start none (Q-1564), so the
        // remove after a refused add is still answered for itself, however slow the run.
        ("profile/social.toml", "[friends]\ninterval = 3600\n"),
        (
            "profile/rules/regen.luau",
            "return { regen = function() return {hp = 0, mp = 0} end }",
        ),
        // A first strike falls while its `AttackStart` is handled (WLD-080, Q-2553): a set grade
        // and loss keep that row's replies the same from run to run.
        (
            "profile/rules/combat.luau",
            "return { hit_chance = function() return \"normal\" end, damage = function() \
             return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end }",
        ),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        ("tables/npc_templates.toml", NPCS),
        ("tables/npc_combat.toml", COMBAT),
        ("tables/shops.toml", SHOPS),
        ("tables/shop_items.toml", LISTINGS),
        ("zones/synthetic.cszsrv", SPAWNS),
        ("zones/synthetic-second.cszsrv", SECOND_SPAWNS),
    ])
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, REALM, role)
}

/// A running harness on [`release`], with the request buckets raised: its limits clock never
/// refills one, and a sweep sends a few hundred requests from one address.
struct Server {
    harness: Harness,
    _release: SyntheticRelease,
    next: AtomicU16,
}

/// A world session and what the server told it on entering.
struct Session {
    bot: Bot,
    character: CharId,
    entered: EnterWorld,
}

impl Session {
    fn ids(&self) -> Ids {
        Ids {
            me: self.entered.entity,
            character: self.character.0,
            merchant: 0,
        }
    }
}

impl Server {
    async fn start() -> Self {
        let release = release();
        let mut config = Harness::config(&release.root, REALM).unwrap();
        let limits = &mut config.limits;
        for burst in [
            &mut limits.rate_movement_burst,
            &mut limits.rate_chat_burst,
            &mut limits.rate_combat_burst,
            &mut limits.rate_gm_burst,
            &mut limits.rate_items_burst,
            &mut limits.rate_social_burst,
            &mut limits.rate_war_burst,
            &mut limits.rate_other_burst,
        ] {
            *burst = 10_000;
        }
        limits.max_connections_per_ip = 1_000;
        limits.new_connections_per_ip_per_minute = 1_000;
        limits.auto_block_violations = 1_000;
        config.worlds[0].capacity = 1_000;
        config.worlds[0].outbound_capacity = 8_192;
        Self {
            harness: Harness::start(config).await.unwrap(),
            _release: release,
            next: AtomicU16::new(1),
        }
    }

    /// A new account and its one character in zone 1 at `position`, with `hp`.
    async fn seed(&self, hp: u32, position: [f32; 3]) -> (String, CharId) {
        let name = format!("Player{}", self.next.fetch_add(1, Ordering::Relaxed));
        let store = self.harness.storage();
        let settings = &self.harness.server().config().login.password_hash;
        let hash = cs_storage::password::hash(PASSWORD, settings).unwrap();
        let account = store.create_account(&name, hash).unwrap().await.unwrap();
        store
            .set_gm_level(account.id, GmLevel::Player)
            .unwrap()
            .await
            .unwrap();
        let id = store
            .create_character(NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: name.clone(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: 1,
                    position,
                    hp,
                    mp: 50,
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .await
            .unwrap()
            .id;
        (name, id)
    }

    /// A seeded character, logged in and selected: the session is in `entering`, before its
    /// first `ZoneReady`.
    async fn entering(&self, hp: u32, position: [f32; 3]) -> Session {
        let (name, character) = self.seed(hp, position).await;
        let n = self.next.load(Ordering::Relaxed);
        let from = SocketAddr::from(([198, 51, (n >> 8) as u8, n as u8], 1000));
        let mut login = self.harness.connect_from(from).unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login(&name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = self.harness.connect_world_from(WORLD, from).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(character.0).await.unwrap();
        Session {
            bot,
            character,
            entered,
        }
    }

    /// A seeded character in the world, and its first view of the zone.
    async fn in_world(&self, hp: u32, position: [f32; 3]) -> (Session, ZoneEntry) {
        let mut session = self.entering(hp, position).await;
        let entry = session.bot.zone_ready(session.entered.zone).await.unwrap();
        (session, entry)
    }

    fn stale(&self) -> u64 {
        self.harness.server().stale_world_requests()
    }

    async fn shutdown(self) {
        self.harness.shutdown().await.unwrap();
    }
}

fn merchant(entry: &ZoneEntry) -> EntityId {
    entry.npcs().find(|npc| npc.template == MERCHANT).unwrap().id
}

/// What became of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    /// The session stayed open and sent these messages in answer, in order (none: ignored).
    Open(Vec<String>),
    /// Dropped before decoding and counted as a stale world request (MSG-003).
    Dropped,
    /// The server closed the session.
    Closed(DisconnectReason),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(replies) if replies.is_empty() => f.write_str("-"),
            Self::Open(replies) => f.write_str(&replies.join(" + ")),
            Self::Dropped => f.write_str("dropped"),
            Self::Closed(reason) => write!(f, "closed {reason:?}"),
        }
    }
}

fn request_name(message: &ClientMessage) -> &'static str {
    cs_bot::proto::client_message_info(message.id()).unwrap().name
}

fn reply_name(message: &ServerMessage) -> &'static str {
    cs_bot::proto::server_message_info(message.id()).unwrap().name
}

/// A server message as the sweep's table names it: its name, and the first `code`, `reason` or
/// `result` it carries, which is how a refusal says why (MSG-004).
fn describe(message: &ServerMessage) -> String {
    let debug = format!("{message:?}");
    let code = ["code: ", "reason: ", "result: "]
        .iter()
        .filter_map(|key| debug.find(key).map(|at| at + key.len()))
        .min()
        .map(|at| {
            let rest = debug[at..].strip_prefix("Some(").unwrap_or(&debug[at..]);
            rest.chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
        })
        .filter(|code| !code.is_empty() && code != "None");
    match code {
        Some(code) => format!("{}({code})", reply_name(message)),
        None => reply_name(message).to_owned(),
    }
}

/// Messages the server sends on its own while a phase lasts, which answer no request.
fn unsolicited(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::ServerClock(_)
            | ServerMessage::TimeOfDay(_)
            | ServerMessage::FriendStatus(_)
            | ServerMessage::MailNotify(_)
    )
}

/// Send `message` in a live phase (in the world, dead, or counting down to leave) and collect
/// what the session answers, waiting for `expect` replies: some answers come from the zone's
/// storage completions, after the session has handled the request. A GM line marks the end of
/// what the session task handled; then a zone hook, a storage round trip and a second zone hook
/// mark the end of what the zone and the storage task did with it, and a second GM line the end
/// of what they sent back, so a reply beyond the expected ones is seen here too.
///
/// A request that ends the phase is answered by `CharacterList` or `ZoneChange`, after which the
/// session no longer handles in-world requests; its outcome ends there.
async fn live_outcome(
    server: &Server,
    session: &mut Session,
    message: Option<ClientMessage>,
    expect: usize,
) -> Outcome {
    let own_gm_results = usize::from(matches!(message, Some(ClientMessage::GmCommand(_))));
    let mut replies = Vec::new();
    let mut gm_results = 0;
    if let Some(message) = message
        && session.bot.send(message).is_err()
    {
        return closed(&mut session.bot).await;
    }
    for round in 1..=2 {
        let zone = session.entered.zone;
        if round == 2 {
            let inspect = CombatTestCommand::PlayerVitals(session.entered.entity);
            let _ = server.harness.server().test_combat(WORLD, zone, inspect).await;
            server.harness.storage().list_accounts().unwrap().await.unwrap();
            let inspect = CombatTestCommand::PlayerVitals(session.entered.entity);
            let _ = server.harness.server().test_combat(WORLD, zone, inspect).await;
        }
        if session.bot.gm_command("unit-session-barrier").is_err() {
            return closed(&mut session.bot).await;
        }
        let mut barrier = false;
        while !barrier || (round == 1 && replies.len() < expect) {
            // Past the barrier, a missing reply is reported by the comparison, not a hang.
            let wait = if barrier { LATE_REPLY } else { WATCHDOG };
            let message = match timeout(wait, session.bot.recv()).await {
                Err(_) if barrier => break,
                Err(_) => panic!("no barrier reply; so far {replies:?}"),
                Ok(Err(BotError::Disconnected(reason))) => return Outcome::Closed(reason),
                Ok(Err(error)) => panic!("{error}"),
                Ok(Ok(message)) => message,
            };
            if unsolicited(&message) {
                continue;
            }
            if matches!(message, ServerMessage::GmResult(_)) {
                gm_results += 1;
                if gm_results > own_gm_results {
                    barrier |= gm_results == own_gm_results + round;
                    continue;
                }
            }
            replies.push(describe(&message));
            if matches!(
                message,
                ServerMessage::CharacterList(_) | ServerMessage::ZoneChange(_)
            ) {
                return Outcome::Open(replies);
            }
        }
    }
    Outcome::Open(replies)
}

/// The reason the server closed the session, after the messages it sent first.
async fn closed(bot: &mut Bot) -> Outcome {
    loop {
        match timeout(WATCHDOG, bot.recv())
            .await
            .expect("the session stayed open")
        {
            Ok(_) => {}
            Err(BotError::Disconnected(reason)) => return Outcome::Closed(reason),
            Err(error) => panic!("{error}"),
        }
    }
}

/// Send `message` in a phase that drops in-world requests (zone loading, or character selection
/// after leaving) and see whether the session counted it, answered it, or closed.
async fn drop_outcome(server: &Server, bot: &mut Bot, message: ClientMessage) -> Outcome {
    let before = server.stale();
    if bot.send(message).is_err() {
        return closed(bot).await;
    }
    let counted = async {
        while server.stale() == before {
            tokio::task::yield_now().await;
        }
    };
    let answered = async {
        loop {
            match bot.recv().await {
                Ok(message) if unsolicited(&message) => {}
                Ok(message) => return Outcome::Open(vec![describe(&message)]),
                Err(BotError::Disconnected(reason)) => return Outcome::Closed(reason),
                Err(error) => panic!("{error}"),
            }
        }
    };
    let outcome = timeout(WATCHDOG, async {
        tokio::select! {
            biased;
            outcome = answered => outcome,
            () = counted => Outcome::Dropped,
        }
    })
    .await
    .expect("the request was neither counted nor answered");
    if outcome == Outcome::Dropped {
        assert_eq!(server.stale(), before + 1);
    }
    outcome
}

/// Send `message` in `entering`, then `ZoneReady`, and see what became of it: `dropped` when the
/// session counted it once and the character then entered (`ZoneEntered`), `closed` when the
/// session ended. The reader counts a dropped request before it reads the `ZoneReady` behind it,
/// so the count is final when `ZoneEntered` arrives. What the server sends while the character
/// enters is the entry's own traffic, so an entry that counted nothing reads `-`.
async fn entering_outcome(server: &Server, session: &mut Session, message: ClientMessage) -> Outcome {
    let before = server.stale();
    if session.bot.send(message).is_err() {
        return closed(&mut session.bot).await;
    }
    let ready = ClientMessage::ZoneReady(ZoneReady {
        zone: session.entered.zone,
    });
    if session.bot.send(ready).is_err() {
        return closed(&mut session.bot).await;
    }
    loop {
        match timeout(WATCHDOG, session.bot.recv())
            .await
            .expect("the character neither entered nor was disconnected")
        {
            Ok(ServerMessage::ZoneEntered(_)) => break,
            Ok(_) => {}
            Err(BotError::Disconnected(reason)) => return Outcome::Closed(reason),
            Err(error) => panic!("{error}"),
        }
    }
    match server.stale() - before {
        0 => Outcome::Open(Vec::new()),
        1 => Outcome::Dropped,
        counted => Outcome::Open(vec![format!("counted {counted} times")]),
    }
}

/// The phases of a world session the sweep sends requests in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// After `EnterWorld`, before the first `ZoneReady` (SES-030 `entering`).
    Entering,
    /// After `ZoneChange`, before its `ZoneReady` (`zone_loading`).
    ZoneLoading,
    /// In the world and alive (`in_world`).
    InWorld,
    /// In the world at 0 hp (WLD-032, MSG-004).
    Dead,
    /// In the world, counting down to leave after `Logout` in combat (SES-015).
    Departing,
    /// At character selection after leaving the world (`character_select`, left the world).
    Left,
}

/// The outcome each in-world request has in the live phases: the replies the session sends, in
/// order, each with the code, reason or result it carries (`ItemResult(Dead)`), or `-` for a
/// request ignored with a debug line. Per the fix's rules no row closes the session; a dead
/// sender's refusals carry `dead` where the reply's code has it (MSG-004, CSS-144), and a dead
/// sender's movement, interaction and combat requests are ignored (WLD-032). The samples name
/// objects that do not exist, so most rows are refusals; `ClanCreate`, `RoomCreate`, `StallOpen`
/// and `BoardRegister` succeed and the rows after them see that state.
const EXPECTED: &[(&str, &str, &str, &str)] = &[
    // (request, in the world, dead, departing); "=" repeats the in-world outcome.
    ("MoveInput", "-", "=", "="),
    ("Interact", "ShopOpen", "-", "="),
    ("Emote", "EntityAction", "-", "="),
    ("Posture", "-", "=", "="),
    ("ChatSend", "ChatReceive", "=", "="),
    ("WhisperBlock", "-", "=", "="),
    ("Target", "-", "=", "="),
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    ("AttackStart", "AttackResult(Hit) + EntityState", "-", "="),
    ("AttackStop", "-", "=", "="),
    ("TargetHpRequest", "-", "=", "="),
    ("GmCommand", "GmResult", "=", "="),
    ("ItemMove", "ItemResult(Stale)", "=", "="),
    ("ItemDestroy", "ItemResult(Stale)", "=", "="),
    ("ItemUse", "ItemResult(Stale)", "=", "="),
    ("ItemDrop", "ItemResult(Stale)", "=", "="),
    ("MoneyMove", "ItemResult(WrongState)", "ItemResult(Dead)", "="),
    ("InventoryRequest", "Inventory", "=", "="),
    ("LootOpen", "LootClosed(NotAllowed)", "=", "="),
    (
        "LootTake",
        "LootClosed(Gone) + ItemResult(Stale)",
        "ItemResult(Dead)",
        "=",
    ),
    (
        "NpcMenuChoice",
        "NpcWindowClose(WrongState)",
        "NpcWindowClose(Dead)",
        "=",
    ),
    ("ShopBuy", "ItemResult(WrongState)", "ItemResult(Dead)", "="),
    ("ShopSell", "ItemResult(Stale)", "=", "="),
    ("Repair", "ItemResult(Stale)", "=", "="),
    ("NpcWindowClose", "-", "=", "="),
    ("TradeAsk", "TradeState(NotAllowed)", "=", "="),
    ("TradeAnswer", "-", "=", "="),
    ("TradeOffer", "ItemResult(WrongState)", "ItemResult(Stale)", "="),
    ("TradeDecide", "-", "=", "="),
    ("TradeCancel", "-", "=", "="),
    (
        "ServiceRequest",
        "ServiceResult(WrongState)",
        "ServiceResult(Dead)",
        "=",
    ),
    (
        "SpendStatPoint",
        "ItemResult(NotAllowed)",
        "ItemResult(Dead)",
        "=",
    ),
    ("SkillCast", "SkillFailed(Unknown)", "=", "="),
    ("SkillCancel", "-", "=", "="),
    ("ProjectileHit", "-", "=", "="),
    ("StatusCancel", "-", "=", "="),
    ("SkillPointSpend", "SkillPoints(Refused)", "=", "="),
    ("SkillReset", "SkillResetResult(NotAllowed)", "=", "="),
    ("ClassChangeQuery", "ClassChangeOffer(NotAllowed)", "=", "="),
    ("ClassChange", "ClassChangeResult(NotAllowed)", "=", "="),
    ("NpcAnswer", "-", "=", "="),
    ("NpcPromptAnswer", "-", "=", "="),
    ("NpcDialogClose", "-", "=", "="),
    ("NpcQuestChoose", "-", "=", "="),
    ("StatReset", "StatResetResult(TooFar)", "=", "="),
    ("WarpChoose", "-", "=", "="),
    ("ObjectUse", "ObjectResult(Failed)", "=", "="),
    ("QuestRequest", "QuestResult(Requirements)", "=", "="),
    ("PartyInvite", "PartyRefused(NotFound)", "=", "="),
    ("PartyAnswer", "-", "=", "="),
    ("PartyLeave", "PartyResult(NotMember)", "=", "="),
    ("PartyKick", "PartyResult(NotMember)", "=", "="),
    ("PartyDisband", "PartyResult(NotMember)", "=", "="),
    ("PartyPromote", "PartyResult(NotMember)", "=", "="),
    ("PartyLoot", "PartyResult(NotMember)", "=", "="),
    ("BoardQuery", "BoardList", "=", "="),
    ("BoardRegister", "BoardResult(Ok)", "=", "="),
    ("BoardRemove", "BoardResult(Ok)", "=", "="),
    ("BoardJoinAsk", "BoardJoinDeclined(NotFound)", "=", "="),
    ("BoardJoinAnswer", "-", "=", "="),
    ("ClanCreate", "ClanInfo + ClanRelations", "=", "="),
    ("ClanInvite", "SocialResult(NotFound)", "=", "="),
    ("ClanInviteAnswer", "-", "=", "="),
    (
        "ClanLeave",
        "SocialResult(Ok) + ClanInfo + ClanRelations + ClanEvent",
        "=",
        "=",
    ),
    ("ClanRemove", "SocialResult(NotInClan)", "=", "="),
    ("ClanSetDuty", "SocialResult(NotInClan)", "=", "="),
    ("ClanDisband", "SocialResult(NotInClan)", "=", "="),
    ("ClanNoticeSet", "SocialResult(NotInClan)", "=", "="),
    ("ClanMembersRequest", "ClanMembers", "=", "="),
    (
        "ClanTransferCandidatesRequest",
        "SocialResult(NotInClan)",
        "=",
        "=",
    ),
    ("ClanTransfer", "SocialResult(NotInClan)", "=", "="),
    ("ClanMemberNoteSet", "SocialResult(NotInClan)", "=", "="),
    ("ClanPointsRequest", "ClanPoints", "=", "="),
    ("ClanDonate", "SocialResult(NotInClan)", "=", "="),
    ("ClanMethodSet", "SocialResult(NotInClan)", "=", "="),
    ("ClanDonationsRequest", "ClanDonations", "=", "="),
    ("AllianceInvite", "SocialResult(NotFound)", "=", "="),
    ("AllianceAnswer", "-", "=", "="),
    ("AllianceRemove", "SocialResult(NotInClan)", "=", "="),
    ("AllianceLeave", "SocialResult(NotInClan)", "=", "="),
    ("AllianceListRequest", "AllianceList", "=", "="),
    ("AllianceNoticeSet", "SocialResult(NotInClan)", "=", "="),
    ("SymbolCheck", "SymbolAllowed(NoPermission)", "=", "="),
    ("SymbolUpload", "SocialResult(NoPermission)", "=", "="),
    ("SymbolRequest", "ClanSymbol", "=", "="),
    ("ClanWarDeclare", "SocialResult(NotInClan)", "=", "="),
    ("ClanWarAnswer", "-", "=", "="),
    ("ClanWarWithdraw", "SocialResult(NotInProgress)", "=", "="),
    ("ClanWarSurrender", "SocialResult(NotInProgress)", "=", "="),
    ("FriendListRequest", "FriendList", "=", "="),
    ("FriendAdd", "SocialResult(NotFound)", "=", "="),
    ("FriendRemove", "SocialResult(NotFound)", "=", "="),
    ("BlockAdd", "SocialResult(NotFound)", "=", "="),
    ("BlockRemove", "SocialResult(NotFound)", "=", "="),
    ("MailListRequest", "MailList", "=", "="),
    ("MailRead", "SocialResult(NotFound)", "=", "="),
    ("MailTake", "SocialResult(NotFound)", "=", "="),
    ("MailDelete", "SocialResult(NotFound)", "=", "="),
    ("MailSend", "SocialResult(NotFound)", "SocialResult(Dead)", "="),
    ("RoomCreate", "EntityState + RoomState", "SocialResult(Dead)", "="),
    ("RoomEnter", "SocialResult(NotAllowed)", "SocialResult(Dead)", "="),
    ("RoomLeave", "RoomEvent", "SocialResult(NotMember)", "="),
    ("RoomSay", "SocialResult(NotMember)", "=", "="),
    ("RoomSetPassword", "SocialResult(NoPermission)", "=", "="),
    ("RoomKick", "SocialResult(NoPermission)", "=", "="),
    ("NameChange", "SocialResult(Expired)", "=", "="),
    ("RankingRequest", "SocialResult(NotAllowed)", "=", "="),
    ("Recommend", "-", "=", "="),
    (
        "CompanionCommand",
        "CompanionCommandResult",
        "CompanionCommandResult(Dead)",
        "=",
    ),
    (
        "FamiliarFeed",
        "FamiliarFeedResult(Stale)",
        "FamiliarFeedResult(Dead)",
        "=",
    ),
    ("FamiliarSpeak", "-", "=", "="),
    ("FamiliarLootFilter", "-", "=", "="),
    (
        "StallOpen",
        "StallPlaces + ItemResult(Ok)",
        "ItemResult(Dead)",
        "=",
    ),
    ("StallAdd", "ItemResult(Stale)", "=", "="),
    ("StallRemove", "ItemResult(Stale)", "ItemResult(Dead)", "="),
    ("StallStart", "ItemResult(WrongState)", "ItemResult(Dead)", "="),
    ("StallClose", "StallPlaces", "-", "="),
    ("StallBrowse", "ItemResult(Stale)", "ItemResult(Dead)", "="),
    ("StallBuy", "ItemResult(WrongState)", "ItemResult(Dead)", "="),
    ("StallLeave", "-", "=", "="),
    ("MallRequest", "ItemResult(Unavailable)", "=", "="),
    ("MallBuy", "ItemResult(Unavailable)", "=", "="),
    ("MallClose", "-", "=", "="),
    ("FormChoose", "ItemResult(Stale)", "ItemResult(Dead)", "="),
    ("FormChoiceClose", "-", "=", "="),
    ("FortuneDraw", "ItemResult(Stale)", "ItemResult(Dead)", "="),
    ("FortuneAccept", "ItemResult(Stale)", "ItemResult(Dead)", "="),
    ("FortuneClose", "-", "=", "="),
    ("SealList", "ItemResult(Unavailable)", "=", "="),
    ("SealCharacter", "ItemResult(Unavailable)", "=", "="),
    ("UnsealCharacter", "ItemResult(Unavailable)", "=", "="),
    ("SealInfoRequest", "ItemResult(Unavailable)", "=", "="),
    ("SaleBoardQuery", "ItemResult(Unavailable)", "=", "="),
    ("SaleBoardRegister", "ItemResult(Unavailable)", "=", "="),
    ("SaleBoardRemove", "ItemResult(Unavailable)", "=", "="),
    ("SaleBoardTrade", "ItemResult(Unavailable)", "=", "="),
    ("WarInfoRequest", "WarObjectives + WarScore", "=", "="),
    (
        "EventJoin",
        "EventJoinResult(NotFound)",
        "EventJoinResult(Dead)",
        "=",
    ),
    ("RoomEventJoin", "RoomEventState(NotOpen)", "=", "="),
    ("DuelChallenge", "DuelState(NotFound)", "DuelState(Dead)", "="),
    ("DuelAnswer", "DuelState(Nothing)", "=", "="),
    ("ArenaListRequest", "ArenaResult(NotAllowed)", "=", "="),
    ("ArenaCreate", "ArenaResult(NotAllowed)", "ArenaResult(Dead)", "="),
    ("ArenaJoin", "ArenaResult(NotAllowed)", "ArenaResult(Dead)", "="),
    ("LobbyAction", "LobbyResult(NotMember)", "=", "="),
    ("LobbyChat", "-", "=", "="),
    ("LobbyBet", "LobbyBets(NotMember)", "=", "="),
    ("Report", "ReportResult(NotFound)", "=", "="),
    ("ReportListRequest", "ReportList(NotAllowed)", "=", "="),
    ("ReportVote", "ReportVoteResult(NotAllowed)", "=", "="),
    ("Question", "Question(NotAllowed)", "=", "="),
    ("ElectionRequest", "ElectionReply(NotAllowed)", "=", "="),
    ("ImpeachRequest", "ImpeachReply(NotAllowed)", "=", "="),
    ("RulerCommand", "RulerCommandResult(NotRuler)", "=", "="),
    ("TreasuryRequest", "TreasuryReply(NotAllowed)", "=", "="),
    ("MapVoteRequest", "MapVoteReply(NotAllowed)", "=", "="),
    ("SiegeRequest", "SiegeReply(NotAllowed)", "=", "="),
    ("CloakBuy", "CloakResult(NotAllowed)", "CloakResult(Dead)", "="),
    (
        "RespawnRequest",
        "-",
        "Respawn + SelfStats + EntitySpawn + EntityState",
        "=",
    ),
    (
        "TownReturn",
        "Teleport + TownResult(Ok) + EntitySpawn",
        "TownResult(Dead)",
        "=",
    ),
    ("ReturnToCharacterSelect", "CharacterList", "=", "-"),
    ("Logout", "closed Other", "=", "-"),
];

fn expected(name: &str, phase: Phase) -> String {
    match phase {
        // MSG-003, ZON-091 (Q-1686): taken in `entering` and answered at once, with no countdown.
        Phase::Entering if name == "ReturnToCharacterSelect" => "CharacterList".to_owned(),
        // SES-030 (Q-1559), MSG-003: dropped and counted in `entering`, in `zone_loading` and after
        // leaving the world, `Logout` included. `ReturnToCharacterSelect`, valid in `zone_loading`
        // (Q-1684), is not swept there: `msg_003_zon_091_return_to_character_select_while_a_zone_loads_releases_the_character`.
        Phase::Entering | Phase::ZoneLoading | Phase::Left => Outcome::Dropped.to_string(),
        Phase::InWorld | Phase::Dead | Phase::Departing => {
            let Some(&(_, world, dead, departing)) = EXPECTED.iter().find(|row| row.0 == name) else {
                return "(no row)".to_owned();
            };
            let outcome = match phase {
                Phase::InWorld => world,
                Phase::Dead => dead,
                _ => departing,
            };
            if outcome == "=" { world } else { outcome }.to_owned()
        }
    }
}

/// How many replies [`EXPECTED`] gives a request in a live phase.
fn expected_replies(name: &str, phase: Phase) -> usize {
    match expected(name, phase).as_str() {
        "-" | "(no row)" => 0,
        replies if replies.starts_with("closed") => 0,
        replies => replies.split(" + ").count(),
    }
}

/// Requests that end the phase they are sent in, so each runs in a session of its own:
/// `TownReturn` moves the character, `RespawnRequest` revives it, and the two departures leave.
fn ends_phase(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::TownReturn(_)
            | ClientMessage::RespawnRequest(_)
            | ClientMessage::ReturnToCharacterSelect(_)
            | ClientMessage::Logout(_)
    )
}

/// Every in-world-only request, the two departures last.
fn all_requests(ids: Ids) -> Vec<ClientMessage> {
    let mut all = requests::samples(ids);
    all.push(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}));
    all.push(ClientMessage::Logout(Logout {}));
    all
}

/// The sweep covers every client message specs/32 makes valid only in `in_world`.
fn assert_complete(sent: &[ClientMessage]) {
    let mut names: Vec<&str> = sent.iter().map(request_name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), sent.len(), "a request is listed twice");
    let missing: Vec<&str> = ClientMessage::IDS
        .iter()
        .filter_map(|&id| cs_bot::proto::client_message_info(id))
        .filter(|info| info.states == [SessionState::InWorld])
        .map(|info| info.name)
        .filter(|name| !names.contains(name))
        .collect();
    assert!(missing.is_empty(), "requests without a sweep row: {missing:?}");
}

/// A session of `phase`, live (in the world, dead or departing), with its merchant's id.
async fn live_session(server: &Server, phase: Phase, position: [f32; 3]) -> (Session, Ids) {
    let hp = if phase == Phase::Dead { 0 } else { 100 };
    let (mut session, entry) = server.in_world(hp, position).await;
    if phase == Phase::Departing {
        assert!(
            server
                .harness
                .server()
                .set_character_combat(WORLD, 1, session.character, true)
                .await
        );
        assert!(matches!(
            session.bot.logout().await.unwrap(),
            LeaveAnswer::Countdown(countdown) if countdown.seconds == 30
        ));
    }
    let ids = Ids {
        merchant: entry
            .npcs()
            .find(|npc| npc.template == MERCHANT)
            .map_or(0, |npc| npc.id),
        ..session.ids()
    };
    // What the server sends after entering (a dead character's `Death`, the friend and block
    // lists) answers no request of the sweep.
    assert!(matches!(
        live_outcome(server, &mut session, None, 0).await,
        Outcome::Open(_)
    ));
    (session, ids)
}

/// Send every in-world request in `phase` and compare each outcome with [`expected`]. Requests
/// share one session per phase, except those that end it ([`ends_phase`]) and those that need a
/// fresh session to reach the phase again (`entering`).
async fn sweep(phase: Phase) {
    let server = Server::start().await;
    let mut table = Vec::new();
    match phase {
        Phase::Entering => {
            let probe = server.entering(100, START).await;
            let count = all_requests(probe.ids()).len();
            assert_complete(&all_requests(probe.ids()));
            drop(probe);
            for index in 0..count {
                let mut session = server.entering(100, START).await;
                let message = all_requests(session.ids()).swap_remove(index);
                let name = request_name(&message);
                let outcome = if matches!(message, ClientMessage::ReturnToCharacterSelect(_)) {
                    // Valid in `entering` (MSG-003, Q-1686): it ends the phase, so no `ZoneReady`
                    // follows it. Answered rather than counted.
                    drop_outcome(&server, &mut session.bot, message).await
                } else {
                    entering_outcome(&server, &mut session, message).await
                };
                table.push((name, outcome));
            }
        }
        Phase::ZoneLoading | Phase::Left => {
            let (mut session, entry) = server.in_world(100, START).await;
            let ids = Ids {
                merchant: merchant(&entry),
                ..session.ids()
            };
            if phase == Phase::ZoneLoading {
                walk_into_warp(&server, &mut session).await;
            } else {
                assert!(matches!(
                    session.bot.return_to_character_select().await.unwrap(),
                    LeaveAnswer::CharacterList(_)
                ));
            }
            let mut requests = all_requests(ids);
            assert_complete(&requests);
            if phase == Phase::ZoneLoading {
                // Valid while a zone loads (MSG-003, Q-1684): it would end the phase.
                requests.retain(|message| !matches!(message, ClientMessage::ReturnToCharacterSelect(_)));
            }
            for message in requests {
                let name = request_name(&message);
                table.push((name, drop_outcome(&server, &mut session.bot, message).await));
            }
            // The session is still whole: it enters the next zone, or the world again.
            if phase == Phase::ZoneLoading {
                let arrived = session.bot.zone_ready(2).await.unwrap();
                assert_eq!(arrived.entered.zone, 2);
            } else {
                let again = session.bot.select_character(session.character.0).await.unwrap();
                session.bot.zone_ready(again.zone).await.unwrap();
            }
        }
        Phase::InWorld | Phase::Dead | Phase::Departing => {
            let (mut shared, ids) = live_session(&server, phase, START).await;
            let requests = all_requests(ids);
            assert_complete(&requests);
            let (last, shared_requests): (Vec<_>, Vec<_>) = requests.into_iter().partition(ends_phase);
            for message in shared_requests {
                let name = request_name(&message);
                let expect = expected_replies(name, phase);
                let outcome = live_outcome(&server, &mut shared, Some(message), expect).await;
                if matches!(outcome, Outcome::Closed(_)) {
                    shared = live_session(&server, phase, START).await.0;
                }
                table.push((name, outcome));
            }
            drop(shared);
            // Each in a session of its own, out of sight of the others (`interest.radius`).
            for (index, message) in last.into_iter().enumerate() {
                let x = 30.0 + 20.0 * index as f32;
                let (mut own, own_ids) = live_session(&server, phase, [x, 0.0, 60.0]).await;
                let message = retarget_ids(&message, own_ids);
                let name = request_name(&message);
                let expect = expected_replies(name, phase);
                table.push((name, live_outcome(&server, &mut own, Some(message), expect).await));
            }
        }
    }
    let rows: Vec<String> = table
        .iter()
        .map(|(name, outcome)| format!("{name}: {outcome}"))
        .collect();
    eprintln!("unit_session sweep {phase:?}:\n  {}", rows.join("\n  "));
    let wrong: Vec<String> = table
        .iter()
        .filter(|(name, outcome)| outcome.to_string() != expected(name, phase))
        .map(|(name, outcome)| format!("{name}: got {outcome}, expected {}", expected(name, phase)))
        .collect();
    assert!(wrong.is_empty(), "{phase:?}:\n  {}", wrong.join("\n  "));
    server.shutdown().await;
}

/// The sample of the same request built for another session's own ids.
fn retarget_ids(message: &ClientMessage, ids: Ids) -> ClientMessage {
    all_requests(ids)
        .into_iter()
        .find(|sample| sample.id() == message.id())
        .unwrap()
}

/// Walk into the warp beside the start: the session gets `ZoneChange` and is in `zone_loading`.
async fn walk_into_warp(server: &Server, session: &mut Session) {
    session
        .bot
        .move_input(cs_bot::proto::MoveInput {
            seq: 1,
            tick: u32::MAX,
            position: INTO_WARP,
            heading: 0.0,
            mode: cs_bot::proto::MoveMode::Walk,
            speed: None,
        })
        .unwrap();
    session.bot.gm_command("unit-session-barrier").unwrap();
    loop {
        if let ServerMessage::GmResult(_) = timeout(WATCHDOG, session.bot.recv()).await.unwrap().unwrap() {
            break;
        }
    }
    server.harness.tick_zone(WORLD, 1, 1).await.unwrap();
    let Motion::ZoneChange(change) = timeout(WATCHDOG, session.bot.motion()).await.unwrap().unwrap() else {
        panic!("expected ZoneChange");
    };
    assert_eq!(change.zone, 2);
}

/// Engine #36: the client clicks the merchant while its zone is still
/// loading, and again once it has entered. Neither click closes the session. While the zone
/// loads (after `ZoneChange`, before `ZoneReady`) the request is dropped and counted (MSG-003);
/// once in the world the merchant opens its shop from 1 m (ISV-060). Before 561cc69b2 a request
/// the session could not act on closed it with `ProtocolError`.
#[tokio::test]
async fn engine_36_interact_before_zone_ready_keeps_the_session_and_the_merchant_answers() {
    let _timed = Timed::start("engine_36");
    let server = Server::start().await;
    let (mut session, entry) = server.in_world(100, START).await;
    let first = merchant(&entry);
    session
        .bot
        .send(ClientMessage::Interact(Interact { target: first }))
        .unwrap();
    let shop = loop {
        match timeout(WATCHDOG, session.bot.recv()).await.unwrap().unwrap() {
            ServerMessage::ShopOpen(shop) => break shop,
            message => assert!(
                !matches!(
                    message,
                    ServerMessage::NpcWindowClose(_) | ServerMessage::NpcMenu(_)
                ),
                "{message:?}"
            ),
        }
    };
    assert_eq!((shop.npc, shop.shop), (first, 1));

    // The click during the zone change, before `ZoneReady`: counted, not a disconnect.
    walk_into_warp(&server, &mut session).await;
    let before = server.stale();
    let outcome = drop_outcome(
        &server,
        &mut session.bot,
        ClientMessage::Interact(Interact { target: first }),
    )
    .await;
    assert_eq!(outcome, Outcome::Dropped);
    assert_eq!(server.stale(), before + 1);

    // The session goes on: it enters zone 2 and that zone's merchant answers.
    let arrived = session.bot.zone_ready(2).await.unwrap();
    let next = merchant(&arrived);
    session
        .bot
        .send(ClientMessage::Interact(Interact { target: next }))
        .unwrap();
    let shop = loop {
        if let ServerMessage::ShopOpen(shop) = timeout(WATCHDOG, session.bot.recv()).await.unwrap().unwrap() {
            break shop;
        }
    };
    assert_eq!(shop.npc, next);
    server.shutdown().await;
}

/// Engine #36 after fa4956dc5: the client clicks the merchant
/// right after `EnterWorld`, before `ZoneReady`, while it is still `entering`. The click is dropped
/// and counted once (SES-030 as amended by Q-1559), the session stays open, the character enters,
/// and the merchant then opens its shop from 1 m (ISV-060). On fa4956dc5's rule the click closed
/// the session with `ProtocolError`.
#[tokio::test]
async fn engine_36_interact_while_entering_is_dropped_and_the_merchant_answers_after_zone_entered() {
    let _timed = Timed::start("engine_36_entering");
    let server = Server::start().await;
    // The merchant's id, as a client may already draw it before `ZoneEntered`: another player in
    // the zone sees the same entity.
    let (_observer, seen) = server.in_world(100, START).await;
    let target = merchant(&seen);

    let mut session = server.entering(100, START).await;
    let before = server.stale();
    session
        .bot
        .send(ClientMessage::Interact(Interact { target }))
        .unwrap();
    let arrived = match timeout(WATCHDOG, session.bot.zone_ready(session.entered.zone))
        .await
        .unwrap()
    {
        Ok(arrived) => arrived,
        Err(error) => panic!("the click before ZoneReady ended the session: {error}"),
    };
    assert_eq!(arrived.entered.zone, session.entered.zone);
    assert_eq!(server.stale(), before + 1, "the click is counted once");
    assert_eq!(merchant(&arrived), target);

    // In the world the same click opens the shop.
    session
        .bot
        .send(ClientMessage::Interact(Interact { target }))
        .unwrap();
    let shop = loop {
        match timeout(WATCHDOG, session.bot.recv()).await.unwrap().unwrap() {
            ServerMessage::ShopOpen(shop) => break shop,
            message => assert!(
                !matches!(
                    message,
                    ServerMessage::NpcWindowClose(_) | ServerMessage::NpcMenu(_)
                ),
                "{message:?}"
            ),
        }
    };
    assert_eq!((shop.npc, shop.shop), (target, 1));
    assert_eq!(server.stale(), before + 1);
    server.shutdown().await;
}

/// Every message the session sends up to its barrier's `GmResult`, after a tick of `zone`, so
/// what the zone sent on that tick is in too.
async fn zone_round(server: &Server, session: &mut Session, zone: u16) -> Vec<ServerMessage> {
    server.harness.tick_zone(WORLD, zone, 1).await.unwrap();
    let inspect = CombatTestCommand::PlayerVitals(session.entered.entity);
    let _ = server.harness.server().test_combat(WORLD, zone, inspect).await;
    session.bot.gm_command("unit-session-barrier").unwrap();
    let mut seen = Vec::new();
    loop {
        match timeout(WATCHDOG, session.bot.recv()).await.unwrap().unwrap() {
            ServerMessage::GmResult(_) => return seen,
            message => seen.push(message),
        }
    }
}

/// MSG-003, ZON-091, SES-015 (Q-1684): a client whose next zone fails to load sends
/// `ReturnToCharacterSelect` in `zone_loading`, after `ZoneChange` and before `ZoneReady`. The
/// server takes it (it is not counted as a stale request) and releases the character as from the
/// world: it saves it where the zone change put it and answers `CharacterList`, with no
/// `ZoneEntered` first. The zone it left saw it go at the change; the zone it was loading never
/// sees it appear. The character can be selected again at once and enters that zone, where the
/// player waiting there now sees it.
#[tokio::test]
async fn msg_003_zon_091_return_to_character_select_while_a_zone_loads_releases_the_character() {
    let _timed = Timed::start("zon_091_return_while_loading");
    let server = Server::start().await;
    // One player stays beside the warp in zone 1; another waits at the arrival point in zone 2.
    let (mut behind, _) = server.in_world(100, START).await;
    let (mut ahead, _) = server.in_world(100, START).await;
    walk_into_warp(&server, &mut ahead).await;
    ahead.bot.zone_ready(2).await.unwrap();
    ahead.entered.zone = 2;

    let (mut session, _) = server.in_world(100, START).await;
    let first = session.entered.entity;
    walk_into_warp(&server, &mut session).await;
    timeout(WATCHDOG, async {
        loop {
            if let ServerMessage::EntityDespawn(gone) = behind.bot.recv().await.unwrap()
                && gone.id == first
            {
                return;
            }
        }
    })
    .await
    .expect("the zone left behind never saw the character go");

    let stale = server.stale();
    session
        .bot
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    let list = timeout(WATCHDOG, async {
        loop {
            match session.bot.recv().await.unwrap() {
                ServerMessage::CharacterList(list) => return list,
                message => assert!(
                    !matches!(
                        message,
                        ServerMessage::ZoneEntered(_) | ServerMessage::EntitySpawn(_)
                    ),
                    "{message:?}"
                ),
            }
        }
    })
    .await
    .expect("no CharacterList");
    // The list already shows the character in the zone it was loading.
    let summary = list
        .slots
        .iter()
        .flatten()
        .find(|summary| summary.id == session.character.0)
        .unwrap();
    assert_eq!(summary.zone, 2);
    assert_eq!(server.stale(), stale, "the request was taken, not dropped");

    // Saved where the zone change put it, before the reply.
    let saved = server
        .harness
        .storage()
        .load_character(session.character)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    assert_eq!((saved.zone, saved.position), (2, START));

    // Zone 2 never saw the character, on any tick.
    let seen = zone_round(&server, &mut ahead, 2).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == first)),
        "{seen:?}"
    );

    // Released: selected again at once, it enters zone 2, and the player there sees it now.
    let again = session.bot.select_character(session.character.0).await.unwrap();
    assert_eq!((again.zone, again.position), (2, START));
    let arrived = session.bot.zone_ready(2).await.unwrap();
    assert_eq!(arrived.entered.zone, 2);
    let seen = zone_round(&server, &mut ahead, 2).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == again.entity)),
        "{seen:?}"
    );
    server.shutdown().await;
}

/// The messages `bot` is sent up to its `CharacterList`, which is returned last. None of them may
/// be `ZoneEntered`, an `EntitySpawn` or a `LogoutCountdown`.
async fn until_character_list(bot: &mut Bot) -> cs_bot::proto::CharacterList {
    timeout(WATCHDOG, async {
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::CharacterList(list) => return list,
                message => assert!(
                    !matches!(
                        message,
                        ServerMessage::ZoneEntered(_)
                            | ServerMessage::EntitySpawn(_)
                            | ServerMessage::LogoutCountdown(_)
                    ),
                    "{message:?}"
                ),
            }
        }
    })
    .await
    .expect("no CharacterList")
}

/// MSG-003, ZON-091, SES-015 (Q-1686): a client whose first zone fails to load sends
/// `ReturnToCharacterSelect` in `entering`, after `EnterWorld` and before any `ZoneReady`. The
/// server takes it (it is not counted as a stale request) and releases the character at once,
/// with no SES-015 countdown: it saves it unmoved, where it was stored, and answers
/// `CharacterList`, with no `ZoneEntered` first. A player in that zone never sees it spawn. The
/// character can be selected again at once and enters normally, and that player sees it then.
#[tokio::test]
async fn msg_003_zon_091_ses_015_return_to_character_select_while_entering_releases_the_character_unmoved() {
    let _timed = Timed::start("zon_091_return_while_entering");
    let server = Server::start().await;
    // A player in zone 1 within sight of where the returning character is stored.
    let (mut observer, _) = server.in_world(100, START).await;
    let stored = [12.0, 0.0, 9.0];
    let mut session = server.entering(100, stored).await;
    let first = session.entered.entity;
    assert_eq!((session.entered.zone, session.entered.position), (1, stored));
    let before = server
        .harness
        .storage()
        .load_character(session.character)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;

    let stale = server.stale();
    session
        .bot
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    let list = until_character_list(&mut session.bot).await;
    let summary = list
        .slots
        .iter()
        .flatten()
        .find(|summary| summary.id == session.character.0)
        .unwrap();
    assert_eq!(summary.zone, 1);
    assert_eq!(server.stale(), stale, "the request was taken, not dropped");

    // Saved unmoved before the reply.
    let saved = server
        .harness
        .storage()
        .load_character(session.character)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    assert_eq!(
        (saved.zone, saved.position, saved.heading, saved.hp),
        (before.zone, before.position, before.heading, before.hp)
    );
    assert_eq!((saved.zone, saved.position), (1, stored));

    // Zone 1 never saw the character, on any tick.
    let seen = zone_round(&server, &mut observer, 1).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == first)),
        "{seen:?}"
    );

    // Released: selected again at once (nothing holds it as online), it enters where it was,
    // and the player there sees it now.
    let again = session.bot.select_character(session.character.0).await.unwrap();
    assert_eq!((again.zone, again.position), (1, stored));
    let arrived = session.bot.zone_ready(1).await.unwrap();
    assert_eq!(arrived.entered.zone, 1);
    let seen = zone_round(&server, &mut observer, 1).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == again.entity)),
        "{seen:?}"
    );
    server.shutdown().await;
}

type TapWriter = Arc<Mutex<WriteHalf<DuplexStream>>>;

/// A world client's stream that a test also writes raw bytes on, between the frames the client's
/// own codec writes ([`Harness::raw_connection`]).
struct Tap {
    read: ReadHalf<DuplexStream>,
    write: TapWriter,
}

impl Tap {
    fn new(stream: DuplexStream) -> (Self, TapWriter) {
        let (read, write) = tokio::io::split(stream);
        let write = Arc::new(Mutex::new(write));
        (
            Self {
                read,
                write: write.clone(),
            },
            write,
        )
    }
}

impl AsyncRead for Tap {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().read).poll_read(cx, buf)
    }
}

impl AsyncWrite for Tap {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_shutdown(cx)
    }
}

/// Write `bytes` on the tap while the client writes nothing, so they land between its frames.
async fn inject(writer: &TapWriter, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let written = std::future::poll_fn(|cx| Pin::new(&mut *writer.lock().unwrap()).poll_write(cx, bytes))
            .await
            .unwrap();
        bytes = &bytes[written..];
    }
}

/// The bytes of one client frame with message `id` and `body` (NET-010), whatever the body.
fn raw_frame(id: u16, body: &[u8]) -> Vec<u8> {
    FrameWriter::new(Direction::ClientToServer, DEFAULT_CLIENT_FRAME_LIMIT)
        .write(id, body)
        .unwrap()
}

/// SES-030 and MSG-003 (Q-1559, Q-1561): after `EnterWorld` and before `ZoneReady` (`entering`),
/// a frame with an in-world-only id (`Interact`) and a truncated body is dropped without
/// decoding and counted once; the session stays open and the entry completes. The same frame in
/// `in_world` is decoded and closes the session as a protocol error, so the body is malformed.
#[tokio::test]
async fn ses_030_malformed_in_world_request_while_entering_is_dropped_and_counted() {
    let _timed = Timed::start("ses_030_malformed_entering");
    let server = Server::start().await;
    let (name, character) = server.seed(100, START).await;
    let from = SocketAddr::from(([198, 51, 100, 7], 1000));
    let mut login = server.harness.connect_from(from).unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(&name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();

    let stream = server.harness.raw_connection(Some(WORLD), from).unwrap();
    let (tap, writer) = Tap::new(stream);
    let peer = server.harness.server().world_addr(WORLD).unwrap();
    let connection = cs_net::testing::client_over(tap, cs_net::ConnectionConfig::default(), peer).unwrap();
    let mut bot = Bot::from_connection(connection);
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(character.0).await.unwrap();

    // `Interact` carries a 4-byte entity id; this body has 2 bytes.
    let interact = ClientMessage::Interact(Interact { target: 1 }).id();
    let malformed = raw_frame(interact, &[7, 0]);
    let before = server.stale();
    inject(&writer, &malformed).await;
    timeout(WATCHDOG, async {
        while server.stale() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the malformed request was not counted");
    let arrived = match timeout(WATCHDOG, bot.zone_ready(entered.zone)).await.unwrap() {
        Ok(arrived) => arrived,
        Err(error) => panic!("the malformed request ended the session: {error}"),
    };
    assert_eq!(arrived.entered.zone, entered.zone);
    assert_eq!(server.stale(), before + 1, "counted once");

    inject(&writer, &malformed).await;
    assert_eq!(
        closed(&mut bot).await,
        Outcome::Closed(DisconnectReason::ProtocolError)
    );
    assert_eq!(server.stale(), before + 1);
    server.shutdown().await;
}

/// T-MSG-33 (`SkillCast.power`): in the world a `SkillCast` with `power` 0 or 100 is a request
/// the session keeps the connection open for (here refused as an unknown skill); one whose
/// `power` byte is 101 is a protocol error that closes the connection.
#[tokio::test]
async fn t_msg_33_skill_cast_power_over_100_closes_the_connection() {
    let _timed = Timed::start("t_msg_33");
    let server = Server::start().await;
    let (name, character) = server.seed(100, START).await;
    let from = SocketAddr::from(([198, 51, 100, 33], 1000));
    let mut login = server.harness.connect_from(from).unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(&name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();

    let stream = server.harness.raw_connection(Some(WORLD), from).unwrap();
    let (tap, writer) = Tap::new(stream);
    let peer = server.harness.server().world_addr(WORLD).unwrap();
    let connection = cs_net::testing::client_over(tap, cs_net::ConnectionConfig::default(), peer).unwrap();
    let mut bot = Bot::from_connection(connection);
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(character.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();

    let cast = |seq, power| {
        ClientMessage::SkillCast(cs_bot::proto::SkillCast {
            seq,
            skill: 999,
            target: None,
            point: None,
            power: Some(power),
            status: None,
            familiar: None,
        })
    };
    for (seq, power) in [(1, 0), (2, 100)] {
        bot.send(cast(seq, power)).unwrap();
        let failed = timeout(WATCHDOG, async {
            loop {
                if let ServerMessage::SkillFailed(failed) = bot.recv().await.unwrap() {
                    return failed;
                }
            }
        })
        .await
        .expect("the cast was not answered");
        assert_eq!(failed.seq, Some(seq));
    }

    // seq (2 bytes), skill (4), no target (1), no point (1), the power tag (1), then its value.
    let message = cast(3, 100);
    let mut body = message.encode(0).unwrap();
    assert_eq!(body[9], 100);
    body[9] = 101;
    inject(&writer, &raw_frame(message.id(), &body)).await;
    assert_eq!(
        closed(&mut bot).await,
        Outcome::Closed(DisconnectReason::ProtocolError)
    );
    server.shutdown().await;
}

#[tokio::test]
async fn msg_003_sweep_entering() {
    let _timed = Timed::start("sweep_entering");
    sweep(Phase::Entering).await;
}

#[tokio::test]
async fn msg_003_sweep_zone_loading() {
    let _timed = Timed::start("sweep_zone_loading");
    sweep(Phase::ZoneLoading).await;
}

#[tokio::test]
async fn msg_003_sweep_in_world() {
    let _timed = Timed::start("sweep_in_world");
    sweep(Phase::InWorld).await;
}

#[tokio::test]
async fn msg_004_sweep_dead() {
    let _timed = Timed::start("sweep_dead");
    sweep(Phase::Dead).await;
}

#[tokio::test]
async fn msg_003_sweep_departing() {
    let _timed = Timed::start("sweep_departing");
    sweep(Phase::Departing).await;
}

#[tokio::test]
async fn msg_003_sweep_left_world() {
    let _timed = Timed::start("sweep_left_world");
    sweep(Phase::Left).await;
}
