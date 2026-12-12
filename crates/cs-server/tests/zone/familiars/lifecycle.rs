use super::*;

const LIMITS: &str = "[limits]\nrate_items_burst=80\nrate_gm_burst=40\nrate_combat_burst=60";

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_fms_03_and_11_replacement_transfer_and_dismissal_reasons() {
    use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

    let zones = format!(
        "{}
[[row]]
id=3
name='zone.refused.name'
label='zone.refused.label'
zone='zones/synthetic.cszone'
environment='environment/synthetic.csenv'
server='zones/synthetic-second.cszsrv'",
        super::super::zone_rows()
    );
    let spells = SKILLS.replace("name='skill.call_hare'", "name='skill.call_hare'\nmp_cost=1");
    let release = release_with(
        BTreeMap::from([
            ("tables/skills.toml", spells.as_str()),
            (
                "profile/world/companions.toml",
                "[familiars]\nzones=[1,2]\nsummon_at_login=true\n[guards]\ndismiss_on_owner_death=true",
            ),
        ]),
        Some(zones),
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["Keeper"]);
    let character = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            mp: 20,
            ..Default::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", character).await;
    gm(&mut bot, "familiarmake hare Falcon", true).await;
    gm(&mut bot, "familiarmake hound Kestrel", true).await;
    let hare = equip(&mut bot, 1, 600).await;
    let first = summon(&mut bot, 2, 1).await;
    let hound = equip(&mut bot, 3, 601).await;
    assert_ne!(hare, hound);
    bot.skill_cast(skill(4, 1)).unwrap();
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Replaced).await.id,
        first.id
    );
    let replacement = info(&mut bot).await;
    assert_eq!(replacement.serial, Some(hound));
    let guard = summon(&mut bot, 5, 3).await;
    let mp_before = match server
        .test_combat(1, 1, Command::PlayerVitals(entered.entity))
        .await
        .unwrap()
    {
        Reply::PlayerVitals { mp, .. } => mp,
        reply => panic!("expected player vitals: {reply:?}"),
    };
    server
        .place_character_for_test(character, 2, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    let gone = two_gone(&mut bot, CompanionGoneReason::Zone).await;
    assert!(gone.contains(&replacement.id) && gone.contains(&guard.id));
    enter_zone(&mut bot, 2).await;
    let followed = info(&mut bot).await;
    assert_eq!(followed.serial, Some(hound));
    let mp_after = match server
        .test_combat(1, 2, Command::PlayerVitals(entered.entity))
        .await
        .unwrap()
    {
        Reply::PlayerVitals { mp, .. } => mp,
        reply => panic!("expected player vitals: {reply:?}"),
    };
    assert_eq!(mp_before, mp_after);
    server
        .place_character_for_test(character, 3, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Zone).await.id,
        followed.id
    );
    enter_zone(&mut bot, 3).await;
    bot.skill_cast(skill(6, 1)).unwrap();
    failure(&mut bot, 6, SkillCode::NotAllowed, Some("familiars.zone_refused")).await;
    server
        .place_character_for_test(character, 1, [4.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    enter_zone(&mut bot, 1).await;
    bot.skill_cast(skill(7, 2)).unwrap();
    failure(&mut bot, 7, SkillCode::NotAllowed, Some("familiars.none")).await;

    let familiar = summon(&mut bot, 8, 1).await;
    move_between(&mut bot, 9, [0, 1], [1, 12], hound, ItemCode::Ok).await;
    server.test_combat(1, 1, Command::AdvanceTicks(1)).await.unwrap();
    assert_eq!(
        wait_gone(&mut bot, CompanionGoneReason::Unequipped).await.id,
        familiar.id
    );
    equip(&mut bot, 10, 601).await;
    let familiar = summon(&mut bot, 11, 1).await;
    let guard = summon(&mut bot, 12, 3).await;
    dismiss_command(&mut bot, 13, familiar.id).await;
    dismiss_command(&mut bot, 14, guard.id).await;
    let familiar = summon(&mut bot, 15, 1).await;
    bot.gm_command("companiondismiss").unwrap();
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Gm).await.id, familiar.id);
    let reply = receive(&mut bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(reply.ok);
    let guard = summon(&mut bot, 16, 3).await;
    server.test_combat(1, 1, Command::Kill(guard.id)).await.unwrap();
    assert_eq!(wait_gone(&mut bot, CompanionGoneReason::Died).await.id, guard.id);

    let familiar = summon(&mut bot, 17, 1).await;
    let guard = summon(&mut bot, 18, 3).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    let gone = two_gone(&mut bot, CompanionGoneReason::Logout).await;
    assert!(gone.contains(&familiar.id) && gone.contains(&guard.id));
    tokio::time::timeout(super::super::WAIT, async { while bot.recv().await.is_ok() {} })
        .await
        .unwrap();
    // The server closes the connection before it drops the account (SES-003).
    crate::login_network::released(&server, "Keeper").await;
    let (mut bot, again, _) = login(&server, &tls, "Keeper", character).await;
    let restored = info(&mut bot).await;
    assert_eq!(restored.serial, Some(hound));
    let guard = summon(&mut bot, 19, 3).await;
    server
        .test_combat(1, 1, Command::Kill(again.entity))
        .await
        .unwrap();
    let gone = two_gone(&mut bot, CompanionGoneReason::OwnerDied).await;
    assert!(gone.contains(&restored.id) && gone.contains(&guard.id));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_11_gm_permission_matrix() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    let names = ["Player", "Helper", "Master", "Admin"];
    seed(&config, &names);
    let ids = [
        GmLevel::Player,
        GmLevel::Helper,
        GmLevel::GameMaster,
        GmLevel::Administrator,
    ]
    .into_iter()
    .zip(names)
    .map(|(level, name)| seed_player(&config, name, level, Default::default()))
    .collect::<Vec<_>>();
    let server = Server::start(config).await.unwrap();
    let mut bots = Vec::new();
    for (name, id) in names.into_iter().zip(ids) {
        bots.push(login(&server, &tls, name, id).await.0);
    }
    for (name, pet) in names.into_iter().zip(["Falcon", "Sparrow", "Raven", "Lark"]) {
        gm(&mut bots[3], &format!("familiarmake hare {pet} {name}"), true).await;
    }
    for (level, bot) in bots.iter_mut().enumerate() {
        equip(bot, 1, 600).await;
        summon(bot, 2, 1).await;
        for (minimum, command) in [
            (1, "familiar"),
            (2, "familiarlevel 11"),
            (2, "familiarfeed 45"),
            (2, "companiondismiss"),
            (3, "familiarmake hound Heron"),
        ] {
            gm(bot, command, level >= minimum).await;
        }
    }
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
async fn enter_zone(bot: &mut Bot, zone: u16) {
    let change = receive(bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, zone);
    assert_eq!(bot.zone_ready(zone).await.unwrap().entered.zone, zone);
}

#[cfg(feature = "test-hooks")]
async fn info(bot: &mut Bot) -> CompanionInfo {
    receive(bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await
}

#[cfg(feature = "test-hooks")]
async fn two_gone(bot: &mut Bot, reason: CompanionGoneReason) -> [EntityId; 2] {
    [wait_gone(bot, reason).await.id, wait_gone(bot, reason).await.id]
}

#[cfg(feature = "test-hooks")]
async fn dismiss_command(bot: &mut Bot, seq: u16, companion: EntityId) {
    bot.companion_command(CompanionCommand {
        seq,
        companion,
        command: CompanionCommandKind::Dismiss,
        stance: None,
        target: None,
        status: None,
    })
    .unwrap();
    assert_eq!(wait_gone(bot, CompanionGoneReason::Dismissed).await.id, companion);
    let reply = receive(bot, |message| match message {
        ServerMessage::CompanionCommandResult(reply) if reply.seq == seq => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.code, CompanionCode::Ok);
}

#[tokio::test]
async fn t_fms_02_live_refusals_trade_storage_mail_and_restart() {
    let areas = format!("{AREAS}\n[[row]]\nid=2\nkey='storage'\nkind='storage'\nsize=8\n");
    let release = release_with(
        BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'items', 'social']",
            ),
            (
                "profile/items.toml",
                "[ground]\nplayer_drop=true\n[trade]\nask_interval=0",
            ),
            ("profile/social.toml", "[mail]\ninterval=0"),
            ("tables/inventory_areas.toml", areas.as_str()),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\nhp_max=100\nmenu=1\nshop=1\nservice=1",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='shop', action='shop'}, {control='store',action='storage'}, {control='care',action='service'}]",
            ),
            ("tables/shops.toml", "[[row]]\nid=1"),
            (
                "tables/shop_items.toml",
                "[[row]]\nshop=1\nitem=603\npage=0\nplace=0",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Keeper", "Trader"]);
    let keeper = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            money: 1000,
            inventory: vec![bag_slot(7, 700, 602, 1), bag_slot(9, 701, 604, 1)].into(),
            ..Default::default()
        },
    );
    let trader = seed_player(
        &config,
        "Trader",
        GmLevel::Player,
        CharacterState {
            money: 1000,
            ..Default::default()
        },
    );
    let server = Server::start(config.clone()).await.unwrap();
    let (mut a, entered, entry) = login(&server, &tls, "Keeper", keeper).await;
    let (mut b, partner, _) = login(&server, &tls, "Trader", trader).await;
    let npc = entry.npcs().next().unwrap().id;
    menu_choice(&mut a, npc, 2).await;
    receive(&mut a, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    a.send(ClientMessage::ServiceRequest(ServiceRequest {
        seq: 1,
        npc,
        service: 1,
        action: ServiceAction::Perform,
        inputs: vec![ServiceInput {
            role: 0,
            pos: Pos { area: 1, index: 7 },
            serial: 700,
            count: 1,
        }],
        text: Some("Courier".into()),
    }))
    .unwrap();
    let (record, item) = changed_record(&mut a, 1).await;
    let serial = equip(&mut a, 2, 600).await;
    assert_eq!(serial, record.serial);
    summon(&mut a, 3, 1).await;
    move_between(&mut a, 4, [1, 9], [5, 0], 701, ItemCode::Ok).await;
    a.skill_cast(skill(5, 2)).unwrap();
    wait_gone(&mut a, CompanionGoneReason::Dismissed).await;
    let index = item.pos.index;
    move_between(&mut a, 6, [0, 1], [1, index], serial, ItemCode::Ok).await;
    let at = Pos { area: 1, index };

    a.drop_item(ItemDrop {
        seq: 7,
        at: at.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    not_empty(&mut a, 7).await;
    a.destroy_item(ItemDestroy {
        seq: 8,
        at: at.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    not_empty(&mut a, 8).await;
    menu_choice(&mut a, npc, 0).await;
    receive(&mut a, |message| match message {
        ServerMessage::ShopOpen(open) => Some(open),
        _ => None,
    })
    .await;
    a.send(ClientMessage::ShopSell(ShopSell {
        seq: 9,
        npc,
        at: at.clone(),
        serial,
        count: 1,
        price: 0,
    }))
    .unwrap();
    not_empty(&mut a, 9).await;
    menu_choice(&mut a, npc, 1).await;
    let storage = receive(&mut a, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!(storage.area, 2);
    a.move_item(ItemMove {
        seq: 10,
        from: at.clone(),
        to: Pos { area: 2, index: 0 },
        serial,
        count: 0,
    })
    .unwrap();
    not_empty(&mut a, 10).await;
    a.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    let refusal = send_letter(&mut a, "Trader", at.clone()).await;
    assert_eq!(
        (refusal.code, refusal.detail.unwrap().text.as_str()),
        (SocialCode::ItemNotAllowed, "familiars.not_empty")
    );
    start_trade(&mut a, &mut b, partner.entity).await;
    a.offer_trade(TradeOffer {
        seq: 11,
        at: at.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    not_empty(&mut a, 11).await;
    a.cancel_trade().unwrap();
    trade_state(&mut a, TradePhase::None, Some(TradeReason::Cancelled)).await;
    trade_state(&mut b, TradePhase::None, Some(TradeReason::Cancelled)).await;

    equip(&mut a, 12, 600).await;
    summon(&mut a, 13, 1).await;
    move_between(&mut a, 14, [5, 0], [1, 9], 701, ItemCode::Ok).await;
    a.skill_cast(skill(15, 2)).unwrap();
    wait_gone(&mut a, CompanionGoneReason::Dismissed).await;
    move_between(&mut a, 16, [0, 1], [1, index], serial, ItemCode::Ok).await;
    start_trade(&mut a, &mut b, partner.entity).await;
    a.offer_trade(TradeOffer {
        seq: 17,
        at,
        serial,
        count: 1,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 17).await.code, ItemCode::Ok);
    a.decide_trade().unwrap();
    b.decide_trade().unwrap();
    trade_state(&mut a, TradePhase::None, Some(TradeReason::Done)).await;
    trade_state(&mut b, TradePhase::None, Some(TradeReason::Done)).await;
    let received = find_item(&mut b, 600).await;
    assert_eq!(received.inst.serial, serial);

    menu_choice(&mut b, npc, 1).await;
    receive(&mut b, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    move_between(&mut b, 18, [1, received.pos.index], [2, 0], serial, ItemCode::Ok).await;
    assert_eq!(
        server.storage().load_familiars(trader).unwrap().await.unwrap()[0].serial,
        serial
    );
    move_between(&mut b, 19, [2, 0], [1, received.pos.index], serial, ItemCode::Ok).await;
    assert_eq!(
        send_letter(&mut b, "Keeper", received.pos).await.code,
        SocialCode::Ok
    );
    a.mail_list_request().unwrap();
    let mail = receive(&mut a, |message| match message {
        ServerMessage::MailList(mail) => Some(mail),
        _ => None,
    })
    .await;
    a.mail_take(MailTake {
        id: mail.letters[0].id,
    })
    .unwrap();
    assert_eq!(
        social_result(&mut a, SocialAction::MailTake).await.code,
        SocialCode::Ok
    );
    assert_eq!(find_item(&mut a, 600).await.inst.serial, serial);
    assert_ne!(entered.entity, partner.entity);
    server.shutdown().await.unwrap();

    let server = Server::start(config).await.unwrap();
    let (mut a, _, entry) = login(&server, &tls, "Keeper", keeper).await;
    assert!(entry.companion_state.iter().any(|message| matches!(message, ServerMessage::FamiliarRecords(records) if records.full && records.records.contains(&record))));
    let received = find_item(&mut a, 600).await;
    a.destroy_item(ItemDestroy {
        seq: 20,
        at: received.pos,
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 20).await.code, ItemCode::Ok);
    assert!(
        server
            .storage()
            .load_familiars(keeper)
            .unwrap()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        server
            .storage()
            .load_familiar_places(serial, 5)
            .unwrap()
            .await
            .unwrap()
            .is_empty()
    );
    server.shutdown().await.unwrap();
}

async fn move_between(bot: &mut Bot, seq: u16, from: [u16; 2], to: [u16; 2], serial: u64, code: ItemCode) {
    let pos = |[area, index]: [u16; 2]| Pos {
        area: u8::try_from(area).unwrap(),
        index,
    };
    bot.move_item(ItemMove {
        seq,
        from: pos(from),
        to: pos(to),
        serial,
        count: 0,
    })
    .unwrap();
    let reply = item_result(bot, seq).await;
    assert_eq!(reply.code, code, "{reply:?}");
}

async fn wait_gone(bot: &mut Bot, reason: CompanionGoneReason) -> CompanionGone {
    let gone = receive(bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!(gone.reason, reason);
    gone
}

async fn not_empty(bot: &mut Bot, seq: u16) {
    let result = item_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str())
        ),
        (ItemCode::NotAllowed, Some("familiars.not_empty"))
    );
}

async fn menu_choice(bot: &mut Bot, npc: EntityId, choice: u8) {
    bot.interact(npc).unwrap();
    let menu = receive(bot, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    assert_eq!(menu.npc, npc);
    bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice {
        npc,
        menu: menu.menu,
        choice,
    }))
    .unwrap();
}

async fn start_trade(a: &mut Bot, b: &mut Bot, partner: EntityId) {
    a.ask_trade(partner).unwrap();
    receive(b, |message| match message {
        ServerMessage::TradeAsked(ask) => Some(ask),
        _ => None,
    })
    .await;
    b.answer_trade(true).unwrap();
    trade_state(a, TradePhase::Open, None).await;
    trade_state(b, TradePhase::Open, None).await;
}

async fn trade_state(bot: &mut Bot, phase: TradePhase, reason: Option<TradeReason>) {
    receive(bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == phase => {
            assert_eq!(state.reason, reason);
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn social_result(bot: &mut Bot, action: SocialAction) -> SocialResult {
    receive(bot, |message| match message {
        ServerMessage::SocialResult(reply) if reply.action == action => Some(reply),
        _ => None,
    })
    .await
}

async fn send_letter(bot: &mut Bot, to: &str, pos: Pos) -> SocialResult {
    bot.mail_send(MailSend {
        to: to.into(),
        subject: "Companion".into(),
        text: "Courier".into(),
        money: 0,
        item: Some(MailAttachment { pos, count: 1 }),
        postage: 0,
    })
    .unwrap();
    social_result(bot, SocialAction::MailSend).await
}

#[tokio::test]
async fn t_fms_09_places_reopen_with_serial_bound_contents_after_server_restart() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Keeper"]);
    let character = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(4, 96, 604, 3), bag_slot(5, 97, 605, 1)].into(),
            ..Default::default()
        },
    );
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", character).await;
    gm(&mut bot, "familiarmake hare Dove", true).await;
    let serial = equip(&mut bot, 1, 600).await;
    let first = summon(&mut bot, 2, 1).await;
    for (seq, index, serial, place) in [(3, 4, 96, 0), (4, 5, 97, 1)] {
        bot.move_item(ItemMove {
            seq,
            from: Pos { area: 1, index },
            to: Pos {
                area: 5,
                index: place,
            },
            serial,
            count: 0,
        })
        .unwrap();
        assert_eq!(item_result(&mut bot, seq).await.code, ItemCode::Ok);
    }
    let expected = server
        .storage()
        .load_familiar_places(serial, 5)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(expected.len(), 2);
    bot.skill_cast(skill(5, 2)).unwrap();
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (first.id, CompanionGoneReason::Dismissed));
    let closed = companion_places(&mut bot).await;
    assert!(
        closed
            .areas
            .unwrap()
            .into_iter()
            .any(|area| area.area == 5 && area.size == 0)
    );
    server.shutdown().await.unwrap();

    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, &tls, "Keeper", character).await;
    assert!(
        matches!(entry.companion_state.as_slice(), [ServerMessage::FamiliarRecords(records)]
        if records.full && records.records.iter().any(|record| record.serial == serial && record.name == "Dove"))
    );
    bot.skill_cast(skill(6, 1)).unwrap();
    let update = companion_places(&mut bot).await;
    assert!(
        update
            .areas
            .unwrap()
            .into_iter()
            .any(|area| area.area == 5 && area.size == 3)
    );
    let restored = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(
        (restored.serial, restored.attack),
        (Some(serial), first.attack + 3)
    );
    bot.request_inventory().unwrap();
    // The restored familiar's vitals may arrive before the inventory reply.
    let inventory = receive(&mut bot, |message| match message {
        ServerMessage::Inventory(inventory) => Some(inventory),
        _ => None,
    })
    .await;
    let actual: Vec<_> = inventory
        .slots
        .iter()
        .filter(|slot| slot.pos.area == 5)
        .map(|slot| (slot.pos.index, slot.inst.serial, slot.inst.item, slot.inst.count))
        .collect();
    assert_eq!(actual, [(0, 96, 604, 3), (1, 97, 605, 1)]);
    assert_eq!(
        server
            .storage()
            .load_familiar_places(serial, 5)
            .unwrap()
            .await
            .unwrap(),
        expected
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_10_hatch_limit_untyped_egg_rename_transform_and_record_predicate() {
    let items = format!(
        "{ITEMS}\n[[row]]\nid=606\nname='item.certificate'\n[[row]]\nid=607\nname='item.unknown_egg'\nfamiliar='egg'\n"
    );
    let services = SERVICE.replace(
        "accept='number = 602'}]",
        "accept='number in [600, 601, 602, 607]'}, {role=1, key='certificate', slots=1, required=0, accept='number = 606'}]",
    );
    let recipes = format!("{}
[[row]]
service=1
id=2
text='required'
match=[{{role=0, condition='number = 600'}}]
materials=[{{item=606, count=1}}]
cost=0
chance=1000000
success={{outcome=1, target='keep', consume=[1], familiar='rename'}}
failure={{outcome=2, target='keep', consume=[]}}
[[row]]
service=1
id=3
match=[{{role=0, condition='number = 600'}}]
materials=[]
cost=0
chance=1000000
success={{outcome=1, target='change', change_to=601, consume=[], familiar='transform'}}
failure={{outcome=2, target='keep', consume=[]}}
[[row]]
service=1
id=4
match=[{{role=0, condition='number = 601 & familiar.level >= 20 & familiar.kind = 2 & familiar.satiety = 7300'}}]
materials=[]
cost=0
chance=1000000
success={{outcome=1, target='keep', consume=[]}}
failure={{outcome=2, target='keep', consume=[]}}", RECIPES.replace("number = 602", "number in [602, 607]"));
    let release = release_with(
        BTreeMap::from([
            ("tables/items.toml", items.as_str()),
            ("tables/item_services.toml", services.as_str()),
            ("tables/service_recipes.toml", recipes.as_str()),
            (
                "profile/world/companions.toml",
                "[familiars]\nmax_per_character=1",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Breeder"]);
    let character = seed_player(
        &config,
        "Breeder",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![
                bag_slot(7, 91, 602, 2),
                bag_slot(8, 92, 607, 1),
                bag_slot(9, 93, 606, 1),
            ]
            .into(),
            ..Default::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, &tls, "Breeder", character).await;
    let npc = entry.npcs().next().unwrap().id;
    bot.interact(npc).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    let request = |seq, index, serial, text: Option<&str>| {
        let mut inputs = vec![ServiceInput {
            role: 0,
            pos: Pos { area: 1, index },
            serial,
            count: 1,
        }];
        if seq == 4 {
            inputs.push(ServiceInput {
                role: 1,
                pos: Pos { area: 1, index: 9 },
                serial: 93,
                count: 1,
            });
        }
        ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc,
            service: 1,
            action: ServiceAction::Perform,
            inputs,
            text: text.map(str::to_owned),
        })
    };
    bot.send(request(1, 8, 92, Some("Unknown"))).unwrap();
    denied_service(&mut bot, 1, ItemCode::Unavailable, "familiars.cannot_hatch").await;
    bot.send(request(2, 7, 91, Some("Fleet"))).unwrap();
    let (created, created_item) = changed_record(&mut bot, 2).await;
    bot.send(request(3, 7, 91, Some("second"))).unwrap();
    denied_service(&mut bot, 3, ItemCode::NotAllowed, "familiars.limit").await;
    bot.send(request(4, created_item.pos.index, created.serial, Some("Swift")))
        .unwrap();
    let (renamed, _) = changed_record(&mut bot, 4).await;
    assert_eq!((renamed.serial, renamed.name.as_str()), (created.serial, "Swift"));
    let serial = equip(&mut bot, 5, 600).await;
    gm(&mut bot, "familiarlevel 10", true).await;
    gm(&mut bot, "familiarfeed 73", true).await;
    bot.move_item(ItemMove {
        seq: 6,
        from: Pos { area: 0, index: 1 },
        to: created_item.pos.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 6).await.code, ItemCode::Ok);
    bot.interact(npc).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    bot.send(request(7, created_item.pos.index, serial, None))
        .unwrap();
    let (changed, transformed) = changed_record(&mut bot, 7).await;
    assert_eq!(
        (
            changed.serial,
            changed.kind,
            changed.name.as_str(),
            changed.level,
            changed.satiety
        ),
        (created.serial, 2, "Swift", 10, 7300)
    );
    assert_eq!((transformed.inst.serial, transformed.inst.item), (serial, 601));
    bot.send(request(8, transformed.pos.index, serial, None)).unwrap();
    assert_eq!(service_result(&mut bot, 8).await.code, ItemCode::Requirements);
    assert_eq!(equip(&mut bot, 9, 601).await, serial);
    gm(&mut bot, "familiarlevel 20", true).await;
    bot.move_item(ItemMove {
        seq: 10,
        from: Pos { area: 0, index: 1 },
        to: transformed.pos.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 10).await.code, ItemCode::Ok);
    bot.interact(npc).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    bot.send(request(11, transformed.pos.index, serial, None))
        .unwrap();
    assert_eq!(service_result(&mut bot, 11).await.code, ItemCode::Ok);
    assert!(
        !inventory_snapshot(&mut bot)
            .await
            .slots
            .iter()
            .any(|slot| slot.inst.serial == 93)
    );
    server.shutdown().await.unwrap();
}

async fn service_result(bot: &mut Bot, seq: u16) -> ServiceResult {
    receive(bot, |message| match message {
        ServerMessage::ServiceResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

async fn denied_service(bot: &mut Bot, seq: u16, code: ItemCode, detail: &str) {
    let result = service_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str())
        ),
        (code, Some(detail))
    );
}

async fn changed_record(bot: &mut Bot, seq: u16) -> (FamiliarRecord, ItemSlot) {
    let records = receive(bot, |message| match message {
        ServerMessage::FamiliarRecords(records) if !records.full => Some(records),
        ServerMessage::ServiceResult(result) if result.seq == seq => {
            panic!("missing changed record: {result:?}")
        }
        _ => None,
    })
    .await;
    let reply = service_result(bot, seq).await;
    assert_eq!(reply.code, ItemCode::Ok, "{reply:?}");
    let result = reply.result.unwrap();
    (
        records.records.into_iter().next().unwrap(),
        ItemSlot {
            pos: result.pos.unwrap(),
            inst: result.inst,
        },
    )
}

/// Enter the world and return every message from `EnterWorld` to `ZoneEntered`, in wire order.
async fn enter_in_order(
    server: &Server,
    tls: &cs_bot::BotTls,
    name: &str,
    id: cs_storage::CharId,
) -> (Bot, Vec<ServerMessage>) {
    use crate::login_network::{PASSWORD, begin, connect, hello};
    tokio::time::timeout(crate::WAIT, async {
        let mut login = begin(server.login_addr().unwrap(), tls.clone()).await;
        login.login(name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(1).await.unwrap();
        let mut bot = connect(server.world_addr(1).unwrap(), tls.clone()).await;
        bot.hello(Hello {
            role: Role::World,
            ..hello()
        })
        .await
        .unwrap()
        .unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(id.0).await.unwrap();
        bot.send(ClientMessage::ZoneReady(ZoneReady { zone: entered.zone }))
            .unwrap();
        let mut messages = Vec::new();
        loop {
            let message = bot.recv().await.unwrap();
            if matches!(message, ServerMessage::ServerClock(_)) {
                continue;
            }
            let done = matches!(message, ServerMessage::ZoneEntered(_));
            messages.push(message);
            if done {
                return (bot, messages);
            }
        }
    })
    .await
    .expect("player did not enter the familiar record test zone")
}

/// Read until `last` matches, keeping every message in wire order.
async fn until(bot: &mut Bot, last: impl Fn(&ServerMessage) -> bool) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    receive(bot, |message| {
        let done = last(&message);
        messages.push(message);
        done.then_some(())
    })
    .await;
    messages
}

fn position(messages: &[ServerMessage], what: &str, found: impl Fn(&ServerMessage) -> bool) -> usize {
    messages
        .iter()
        .position(found)
        .unwrap_or_else(|| panic!("no {what} in {messages:?}"))
}

fn storage_npc(entry: &[ServerMessage]) -> EntityId {
    entry
        .iter()
        .find_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.kind == EntityKind::Npc => Some(spawn.id),
            _ => None,
        })
        .unwrap()
}

/// The record chunks before `index`, as (full, serials).
fn records_before(messages: &[ServerMessage], index: usize) -> Vec<(bool, Vec<u64>)> {
    messages[..index]
        .iter()
        .filter_map(|message| match message {
            ServerMessage::FamiliarRecords(chunk) => Some((
                chunk.full,
                chunk.records.iter().map(|record| record.serial).collect(),
            )),
            _ => None,
        })
        .collect()
}

/// T-MSG-67 (MSG-095): records before the first `Inventory` of a login (empty, then three), a partial record
/// before the `InventoryUpdate` that first shows a new familiar, and the stored fourth's record before
/// `StorageOpen`.
#[tokio::test]
async fn t_msg_67_familiar_records_precede_inventory_at_login_and_storage_open() {
    let areas = format!("{AREAS}\n[[row]]\nid=2\nkey='storage'\nkind='storage'\nsize=8\n");
    let release = release_with(
        BTreeMap::from([
            ("tables/inventory_areas.toml", areas.as_str()),
            ("tables/npc_combat.toml", "[[row]]\nid=1\nhp_max=100\nmenu=1"),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='store',action='storage'}]",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Keeper"]);
    let keeper = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let server = Server::start(config.clone()).await.unwrap();

    // A character with no familiar items gets one empty full list, before its Inventory.
    let (mut bot, entry) = enter_in_order(&server, &tls, "Keeper", keeper).await;
    let inventory = position(&entry, "Inventory", |m| matches!(m, ServerMessage::Inventory(_)));
    assert_eq!(records_before(&entry, inventory), [(true, vec![])]);
    assert!(
        records_before(&entry, entry.len()).len() == 1,
        "a second record list during entry: {entry:?}"
    );
    let npc = storage_npc(&entry);

    // Each new familiar's record arrives before the InventoryUpdate that shows its item.
    let mut made = Vec::new();
    for (kind, name) in [
        ("hare", "Ash"),
        ("hound", "Birch"),
        ("hare", "Cedar"),
        ("hound", "Doe"),
    ] {
        bot.gm_command(&format!("familiarmake {kind} {name}")).unwrap();
        let messages = until(&mut bot, |m| matches!(m, ServerMessage::GmResult(_))).await;
        let shown = position(
            &messages,
            "InventoryUpdate",
            |m| matches!(m, ServerMessage::InventoryUpdate(update) if update.changes.iter().any(|change| change.inst.as_ref().is_some_and(|inst| inst.item == 600 || inst.item == 601))),
        );
        let ServerMessage::InventoryUpdate(update) = &messages[shown] else {
            unreachable!()
        };
        let change = update
            .changes
            .iter()
            .find(|change| change.inst.is_some())
            .unwrap();
        let serial = change.inst.as_ref().unwrap().serial;
        assert_eq!(
            records_before(&messages, shown),
            [(false, vec![serial])],
            "{name}"
        );
        made.push((serial, change.pos.clone()));
    }

    // Store the fourth (its places are empty, ISV-019).
    let (stored, at) = made.pop().unwrap();
    menu_choice(&mut bot, npc, 0).await;
    receive(&mut bot, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    move_between(&mut bot, 1, [1, at.index], [2, 0], stored, ItemCode::Ok).await;
    server.shutdown().await.unwrap();
    drop(bot);

    // Login with three carried familiar items: one full list, before the first Inventory.
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry) = enter_in_order(&server, &tls, "Keeper", keeper).await;
    let npc = storage_npc(&entry);
    let inventory = position(&entry, "Inventory", |m| matches!(m, ServerMessage::Inventory(_)));
    let ServerMessage::Inventory(snapshot) = &entry[inventory] else {
        unreachable!()
    };
    let mut carried: Vec<u64> = made.iter().map(|(serial, _)| *serial).collect();
    carried.sort_unstable();
    let mut held: Vec<u64> = snapshot.slots.iter().map(|slot| slot.inst.serial).collect();
    held.sort_unstable();
    assert_eq!(held, carried);
    let lists = records_before(&entry, inventory);
    assert!(
        matches!(lists.as_slice(), [(true, serials)] if carried.iter().all(|serial| serials.contains(serial))),
        "{lists:?}"
    );
    assert_eq!(records_before(&entry, entry.len()).len(), 1, "{entry:?}");

    // Opening storage shows the fourth: its record arrives first, in a partial update.
    menu_choice(&mut bot, npc, 0).await;
    let messages = until(&mut bot, |m| matches!(m, ServerMessage::StorageOpen(_))).await;
    let ServerMessage::StorageOpen(open) = messages.last().unwrap() else {
        unreachable!()
    };
    assert!(open.slots.iter().any(|slot| slot.inst.serial == stored));
    let lists = records_before(&messages, messages.len() - 1);
    assert!(
        lists
            .iter()
            .any(|(full, serials)| !full && serials.contains(&stored)),
        "{lists:?}"
    );
    assert!(lists.iter().all(|(full, _)| !full), "{lists:?}");
    server.shutdown().await.unwrap();
}
