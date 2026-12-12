//! The companion content and helpers the specs/4C unit tests share: two familiar kinds and one
//! guard kind, their items, places, skills, effects and a hatching service, built through the real
//! writers by [`start`]; owners and familiar records written through the storage task as the
//! server writes them; and the request and reply helpers the tests repeat.

use std::collections::BTreeMap;

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::config::ServerConfig;
use cs_server::content::ContentBundle;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Harness};
use cs_storage::{
    CharId, CharacterState, FamiliarRecord as StoredRecord, FamiliarWrite, GmLevel, NewCharacter,
    SqliteStorage, StorageError,
};

use cs_bot::ZoneEntry;

use super::super::{PASSWORD, WORLD, World, hello, instance, manifest, message};

pub(super) const KINDS: &str = "
[[row]]
id=1
key='hare'
role='familiar'
template=1
item=600
level_max=40
hp=100
hp_level=0.7
mp=20
attack=12
attack_level=0.7
defence=7
resists=[2, 4]
[[row]]
id=2
key='hound'
role='familiar'
template=1
item=601
level_max=40
[[row]]
id=3
key='sentry'
role='guard'
template=1
stances=['guard', 'hold', 'watch', 'hide', 'rest', 'formation']
";

pub(super) const ITEMS: &str = "
[[row]]
id=600
name='item.hare'
slots=[1]
familiar='familiar'
familiar_kind=1
[[row]]
id=601
name='item.hound'
slots=[1]
familiar='familiar'
familiar_kind=2
[[row]]
id=602
name='item.egg'
familiar='egg'
familiar_kind=1
[[row]]
id=603
name='item.feed'
stack_max=10
familiar_food=50
[[row]]
id=604
name='item.supply'
stack_max=10
[[row]]
id=605
name='item.charm'
category='accessory'
attack=3
";

pub(super) const AREAS: &str = "
[[row]]
id=0
key='equipment'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=16
[[row]]
id=5
key='places'
kind='companion'
size=3
place_accept=['number = 604', 'number = 605']
distinct='category'
";

pub(super) const SKILLS: &str = "
[[row]]
id=1
name='skill.call_hare'
aim='self'
affects='self'
[[row]]
id=2
name='skill.dismiss_hare'
aim='self'
affects='self'
[[row]]
id=3
name='skill.call_guard'
aim='self'
affects='self'
[[row]]
id=4
name='skill.familiar_spell'
caster='familiar'
page=0
required=10
aim='self'
affects='self'
mp_cost=5
cooldown=30
item=604
item_count=1
";

pub(super) const EFFECTS: &str = "
[[row]]
skill=1
order=0
kind='familiar'
familiar_action='summon'
[[row]]
skill=2
order=0
kind='familiar'
familiar_action='dismiss'
[[row]]
skill=3
order=0
kind='summon'
companion=3
duration=2
";

pub(super) const SERVICE: &str = "
[[row]]
id=1
key='caretaker'
text='optional'
inputs=[{role=0, key='companion', slots=1, required=1, accept='number = 602'}]
outcomes=[{id=1, key='hatched', animation='success'}, {id=2, key='no_change', animation='failure'}]
";

pub(super) const RECIPES: &str = "
[[row]]
service=1
id=1
text='required'
match=[{role=0, condition='number = 602'}]
materials=[]
cost=0
chance=1000000
success={outcome=1, target='keep', consume=[], familiar='hatch'}
failure={outcome=2, target='keep', consume=[]}
";

/// Templates for the combat tests: the service NPC, an enemy and a veteran of another nation.
pub(super) const NPCS: &str = "
[[row]]
id=1
kind='npc'
name='npc.sentry'
nation=1
[[row]]
id=2
kind='monster'
name='npc.enemy'
nation=2
[[row]]
id=3
kind='monster'
name='npc.veteran'
nation=2
";

pub(super) const COMBAT: &str = "
[[row]]
id=1
hp_max=100
mp_max=20
attack=11
defence=1
aggression='peaceful'
service=1
[[row]]
id=2
hp_max=100
aggression='peaceful'
[[row]]
id=3
hp_max=100
aggression='peaceful'
";

/// The rate limits the companion tests raise (the harness's limits clock never refills).
fn raise_limits(config: &mut ServerConfig) {
    config.limits.rate_items_burst = 400;
    config.limits.rate_gm_burst = 400;
    config.limits.rate_combat_burst = 400;
    config.limits.rate_social_burst = 400;
    config.limits.rate_other_burst = 400;
}

/// The rows of `tables/zones.toml` as `cs-testdata` builds them (zones 1 and 2).
pub(super) fn zone_rows() -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
}

/// The companion content with `overrides` added or replaced, on a server ticking `hz` times a
/// second. The manifest lists `looks`, `companions` and `companions_world`
/// (`profile/world/companions.toml`) unless `overrides` replaces `profile/profile.toml`.
pub(super) async fn start_hz(overrides: &[(&str, &str)], hz: u16) -> World {
    launch(overrides, hz, false).await
}

/// [`start`] on an in-memory database that `World::restart` keeps.
pub(super) async fn start_restartable(overrides: &[(&str, &str)]) -> World {
    launch(overrides, 20, true).await
}

async fn launch(overrides: &[(&str, &str)], hz: u16, restartable: bool) -> World {
    let files = files(overrides);
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
    let configure = |config: &mut ServerConfig| {
        raise_limits(config);
        config.worlds[0].tick_rate_hz = hz;
    };
    if restartable {
        World::start_restartable_with(&files, configure).await
    } else {
        World::start_with(&files, configure).await
    }
}

/// [`start`] on a storage that `seed` writes before the server loads it, as a replay seeds a start
/// state (REF-020A): `seed` gets the release's content as the server loads it, for its helpers.
pub(super) async fn start_seeded(
    overrides: &[(&str, &str)],
    seed: impl FnOnce(&SqliteStorage, &ContentBundle) -> Result<(), StorageError> + Send + 'static,
) -> World {
    let files = files(overrides);
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
    let release = super::super::synthetic_release::build(&files);
    let mut config = Harness::config(&release.root, super::super::synthetic_release::REALM).unwrap();
    raise_limits(&mut config);
    let content = cs_server::content::load_content(&config.content).unwrap();
    World {
        harness: Harness::start_seeded(config, move |db| seed(db, &content))
            .await
            .unwrap(),
        _release: release,
    }
}

/// The companion content's release files with `overrides` added or replaced.
fn files<'a>(overrides: &[(&'a str, &str)]) -> BTreeMap<&'a str, String> {
    let mut files: BTreeMap<&str, String> = BTreeMap::from([
        (
            "profile/profile.toml",
            manifest(&["looks", "companions", "companions_world"]),
        ),
        (
            "profile/companions.toml",
            "[familiars]\nslot=1\nloot_supply='number = 604'\n".to_owned(),
        ),
        ("profile/world/companions.toml", String::new()),
        ("tables/companion_kinds.toml", KINDS.to_owned()),
        ("tables/items.toml", ITEMS.to_owned()),
        ("tables/inventory_areas.toml", AREAS.to_owned()),
        ("tables/skills.toml", SKILLS.to_owned()),
        ("tables/skill_effects.toml", EFFECTS.to_owned()),
        ("tables/item_services.toml", SERVICE.to_owned()),
        ("tables/service_recipes.toml", RECIPES.to_owned()),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid=1\nkind='npc'\nname='npc.sentry'".to_owned(),
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid=1\nhp_max=100\nmp_max=20\nattack=11\ndefence=1\naggression='peaceful'\nservice=1"
                .to_owned(),
        ),
        (
            "zones/synthetic.cszsrv",
            "format=1\nstart={position=[4.0, 0.0, 4.0], heading=0.0}\n[[spawn]]\ntemplate=1\nposition=[5.0, 0.0, 4.0]\nheading=0.0"
                .to_owned(),
        ),
    ]);
    for &(path, text) in overrides {
        files.insert(path, text.to_owned());
    }
    files
}

/// [`start_hz`] at the default 20 ticks a second.
pub(super) async fn start(overrides: &[(&str, &str)]) -> World {
    start_hz(overrides, 20).await
}

/// An account and its one character in zone 1 at (4, 0, 4), level 3 with 100 hp, holding what
/// `state` holds.
pub(super) async fn owner(world: &World, name: &str, gm: GmLevel, mut state: CharacterState) -> CharId {
    let account = world.account(name, gm).await;
    state.zone = 1;
    state.position = [4.0, 0.0, 4.0];
    state.hp = 100;
    state.level = 3;
    world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state,
        })
        .unwrap()
        .await
        .unwrap()
        .id
}

/// As `World::join`, returning the `EnterWorld` reply (position, heading, entity) too.
pub(super) async fn join_entered(
    world: &World,
    account: &str,
    character: CharId,
) -> (Bot, EnterWorld, ZoneEntry) {
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = world.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(character.0).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    (bot, entered, entry)
}

/// A character state holding `items`.
pub(super) fn holding(items: Vec<cs_storage::InventorySlot>) -> CharacterState {
    CharacterState {
        inventory: items.into(),
        ..CharacterState::default()
    }
}

/// The familiar item `item` (600 hare, 601 hound) worn in `familiars.slot`.
pub(super) fn worn(serial: u64, item: u32) -> cs_storage::InventorySlot {
    instance(0, 1, serial, item, 1)
}

/// A level-1 record of `kind` with full satiety, hp 100 and mp 20, held by `holder`, as hatching
/// writes it; `change` adjusts it before the write.
pub(super) async fn record(
    world: &World,
    holder: CharId,
    serial: u64,
    kind: u16,
    name: &str,
    change: impl FnOnce(&mut StoredRecord),
) {
    record_with_places(world, holder, serial, kind, name, None, change).await;
}

/// [`record`], also replacing the record's stored familiar places when `places` is set.
pub(super) async fn record_with_places(
    world: &World,
    holder: CharId,
    serial: u64,
    kind: u16,
    name: &str,
    places: Option<Vec<cs_storage::InventorySlot>>,
    change: impl FnOnce(&mut StoredRecord),
) {
    let mut record = StoredRecord {
        serial,
        kind,
        name: name.to_owned(),
        name_key: name.to_lowercase(),
        level: 1,
        experience: 0,
        satiety: 10_000,
        hp: 100,
        mp: 20,
        stance: None,
        holder: Some(holder),
        created_at: 0,
        died_at: None,
        summon_at_login: false,
        has_contents: false,
    };
    change(&mut record);
    world
        .storage()
        .write_familiar(FamiliarWrite {
            record,
            unique_name: true,
            places,
        })
        .unwrap()
        .await
        .unwrap();
}

/// The stored records held by `holder`.
pub(super) async fn stored(world: &World, holder: CharId) -> Vec<StoredRecord> {
    world.storage().load_familiars(holder).unwrap().await.unwrap()
}

/// The stored items of a familiar's places.
pub(super) async fn places(world: &World, serial: u64) -> Vec<cs_storage::InventorySlot> {
    world
        .storage()
        .load_familiar_places(serial, 5)
        .unwrap()
        .await
        .unwrap()
}

/// A zone test command of world 1, zone 1, which the zone must answer.
pub(super) async fn run(world: &World, command: Command) -> Reply {
    world.zone(command).await
}

pub(super) async fn spawn(world: &World, template: u32, at: [f32; 3]) -> EntityId {
    match run(world, Command::SpawnCopy { template, at }).await {
        Reply::Spawned(id) => id,
        reply => panic!("spawn returned {reply:?}"),
    }
}

pub(super) async fn ticks(world: &World, count: u64) {
    run(world, Command::AdvanceTicks(count)).await;
}

pub(super) async fn npc_position(world: &World, id: EntityId) -> [f32; 3] {
    match run(world, Command::InspectBrain(id)).await {
        Reply::Brain { position, .. } => position,
        reply => panic!("unexpected NPC position: {reply:?}"),
    }
}

pub(super) async fn target_of(world: &World, id: EntityId) -> Option<EntityId> {
    match run(world, Command::InspectBrain(id)).await {
        Reply::Brain { target, .. } => target,
        reply => panic!("unexpected brain snapshot: {reply:?}"),
    }
}

/// A companion's hp and mp.
pub(super) async fn vitals(world: &World, id: EntityId) -> (u32, u32) {
    match run(world, Command::Inspect(id)).await {
        Reply::Npc { hp, mp, .. } => (hp, mp),
        reply => panic!("unexpected companion snapshot: {reply:?}"),
    }
}

pub(super) async fn npc_strike(world: &World, attacker: EntityId, target: EntityId) {
    run(
        world,
        Command::NpcStrike {
            attacker,
            target,
            skill: None,
        },
    )
    .await;
}

pub(super) fn skill(seq: u16, skill: u32) -> SkillCast {
    SkillCast {
        seq,
        skill,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    }
}

/// Cast summon skill `spell` and wait for its `CompanionInfo`.
pub(super) async fn summon(bot: &mut Bot, seq: u16, spell: u32) -> CompanionInfo {
    bot.skill_cast(skill(seq, spell)).unwrap();
    message(bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => {
            panic!("summon {spell} was refused: {failure:?}")
        }
        _ => None,
    })
    .await
}

pub(super) async fn info(bot: &mut Bot) -> CompanionInfo {
    message(bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await
}

/// The `SkillFailed` of request `seq`, which must carry `code` and `detail`.
pub(super) async fn failure(bot: &mut Bot, seq: u16, code: SkillCode, detail: Option<&str>) -> SkillFailed {
    let failure = message(bot, |message| match message {
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => Some(failure),
        _ => None,
    })
    .await;
    assert_eq!(
        (failure.code, failure.detail.as_ref().map(|d| d.text.as_str())),
        (code, detail),
        "{failure:?}"
    );
    failure
}

/// A familiar cast of `spell` at `target` that must fail with `code` and `detail`.
pub(super) async fn cast_failure(
    bot: &mut Bot,
    seq: u16,
    spell: u32,
    target: Option<EntityId>,
    code: SkillCode,
    detail: Option<&str>,
) {
    bot.familiar_cast(SkillCast {
        target,
        ..skill(seq, spell)
    })
    .unwrap();
    failure(bot, seq, code, detail).await;
}

pub(super) async fn item_result(bot: &mut Bot, seq: u16) -> ItemResult {
    message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

/// Move `serial` between two places; the move must answer `code`.
pub(super) async fn move_between(
    bot: &mut Bot,
    seq: u16,
    from: (u8, u16),
    to: (u8, u16),
    serial: u64,
    code: ItemCode,
) {
    super::super::move_item(bot, seq, serial, from, to, 0);
    let reply = item_result(bot, seq).await;
    assert_eq!(reply.code, code, "{reply:?}");
}

/// Wear the familiar item at `from` in `familiars.slot`.
pub(super) async fn equip(bot: &mut Bot, seq: u16, from: (u8, u16), serial: u64) {
    move_between(bot, seq, from, (0, 1), serial, ItemCode::Ok).await;
}

pub(super) async fn wait_gone(bot: &mut Bot, reason: CompanionGoneReason) -> CompanionGone {
    let gone = message(bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!(gone.reason, reason, "{gone:?}");
    gone
}

/// A GM command that must answer `ok`; its reply.
pub(super) async fn gm_as(bot: &mut Bot, line: &str, ok: bool) -> GmResult {
    bot.gm_command(line).unwrap();
    let reply = message(bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.ok, ok, "{line}: {reply:?}");
    reply
}

/// A `CompanionCommand` and its result.
pub(super) async fn command(
    bot: &mut Bot,
    seq: u16,
    companion: EntityId,
    command: CompanionCommandKind,
    stance: Option<Stance>,
    target: Option<EntityId>,
    status: Option<u32>,
) -> CompanionCommandResult {
    bot.companion_command(CompanionCommand {
        seq,
        companion,
        command,
        stance,
        target,
        status,
    })
    .unwrap();
    message(bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == seq => Some(reply),
        _ => None,
    })
    .await
}

/// The code of a command with no stance, target or status.
pub(super) async fn order(
    bot: &mut Bot,
    seq: u16,
    companion: EntityId,
    kind: CompanionCommandKind,
) -> CompanionCode {
    command(bot, seq, companion, kind, None, None, None).await.code
}

/// The code of an `attack` command at `target`.
pub(super) async fn attack(bot: &mut Bot, seq: u16, companion: EntityId, target: EntityId) -> CompanionCode {
    command(
        bot,
        seq,
        companion,
        CompanionCommandKind::Attack,
        None,
        Some(target),
        None,
    )
    .await
    .code
}

pub(super) async fn set_stance(
    bot: &mut Bot,
    seq: u16,
    companion: EntityId,
    stance: Stance,
    expected: CompanionCode,
) {
    let reply = command(
        bot,
        seq,
        companion,
        CompanionCommandKind::Stance,
        Some(stance),
        None,
        None,
    )
    .await;
    assert_eq!(reply.code, expected, "{reply:?}");
    if expected == CompanionCode::Ok {
        assert_eq!(reply.stance, Some(stance));
    }
}

/// The companion's next `FamiliarProgress`; a death dismissal before it fails (FMS-055).
pub(super) async fn progress(bot: &mut Bot, id: EntityId) -> FamiliarProgress {
    message(bot, |message| match message {
        ServerMessage::FamiliarProgress(progress) if progress.id == id => Some(progress),
        ServerMessage::CompanionGone(gone) if gone.id == id && gone.reason == CompanionGoneReason::Died => {
            panic!("death dismissal before progress: {gone:?}")
        }
        _ => None,
    })
    .await
}

pub(super) async fn feed_result(bot: &mut Bot, seq: u16) -> FamiliarFeedResult {
    message(bot, |message| match message {
        ServerMessage::FamiliarFeedResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

/// The next `InventoryUpdate { reason: companion }`; `CompanionInfo` or a despawn before it fails
/// (MSG-096).
pub(super) async fn companion_places(bot: &mut Bot) -> InventoryUpdate {
    message(bot, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion => Some(update),
        ServerMessage::CompanionInfo(info) => panic!("companion info before its places: {info:?}"),
        ServerMessage::EntityDespawn(gone) => panic!("companion despawn before its places closed: {gone:?}"),
        _ => None,
    })
    .await
}

/// The size an update gives the familiar places (area 5).
pub(super) fn places_size(update: &InventoryUpdate) -> Option<u16> {
    update
        .areas
        .as_ref()?
        .iter()
        .find(|area| area.area == 5)
        .map(|area| area.size)
}

/// The items an update puts in the familiar places, as (index, serial, item, count).
pub(super) fn places_items(update: &InventoryUpdate) -> Vec<(u16, u64, u32, u32)> {
    update
        .changes
        .iter()
        .filter(|change| change.pos.area == 5)
        .filter_map(|change| {
            let item = change.inst.as_ref()?;
            Some((change.pos.index, item.serial, item.item, item.count))
        })
        .collect()
}

/// Strike a fresh enemy of `template` as the owner (`owner` gets the kill credit) and kill it.
pub(super) async fn kill_with_credit(world: &World, owner: EntityId, template: u32) {
    let enemy = spawn(world, template, [5.0, 0.0, 4.0]).await;
    run(
        world,
        Command::Strike {
            attacker: owner,
            target: enemy,
        },
    )
    .await;
    run(world, Command::Kill(enemy)).await;
}
