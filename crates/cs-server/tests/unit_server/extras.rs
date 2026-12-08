//! Item extras replies (specs/32 MSG-155, MSG-157, MSG-158, MSG-159) on the running server:
//! form choices, fortunes and showcases.

use cs_bot::proto::{
    FormChoiceClose, FormChoiceCloseReason, FormChoose, FortuneAccept, FortuneDraw, SkillCode,
};
use cs_formats::strings;
use cs_pack_core::{AssetKind, Role as AssetRole};

use super::*;

/// The scroll a form choice row casts with (`cast_item`), and the item the other row's skill
/// needs three of.
const SCROLL: u32 = 502;
const REAGENT: u32 = 501;

const EVENTS: &str = "format = 1
[[event]]
id = 4
do = [{op = 'showcase', item = 501, durability = 12, delay = 0.75, text = 'test.item', announce = {kind = 'system', text = 'test.offer', to = 'zone'}}]
";

fn extras_content() -> Content {
    let source: String = ["item", "offer", "pick", "menu"]
        .iter()
        .map(|key| format!("test.{key} = '{key}'\n"))
        .collect();
    let table = strings::parse_source("en", "test", source.as_bytes()).unwrap();
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n\
             [parts]\nvalues = ['looks', 'item_extras', 'item_extras_world']\n",
        )
        .file(
            "profile/item_extras.toml",
            "[fortune]\nenabled = true\ncards = 4\n[showcase]\ndelay = 0.25\n",
        )
        .file(
            "profile/world/item_extras.toml",
            "[form_choice]\ntimeout = 60.0\n[fortune]\nper_day = 5\ntimeout = 60.0\n",
        )
        .rules("return { regen = function() return {hp = 0, mp = 0} end }")
        .file(
            "tables/items.toml",
            "[[row]]\nid = 501\nname = 'test.item'\nstack_max = 10\ndurability_max = 30\n\
             [[row]]\nid = 502\nname = 'test.item'\nstack_max = 10\n",
        )
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 601\nname = 'test.menu'\naim = 'self'\naffects = 'self'\n\
             [[row]]\nid = 602\nname = 'test.pick'\naim = 'self'\naffects = 'self'\nitem = 501\nitem_count = 3\n\
             [[row]]\nid = 603\nname = 'test.item'\naim = 'self'\naffects = 'self'\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 601\norder = 0\nkind = 'choice'\nchoice_list = 4\n\
             [[row]]\nskill = 602\norder = 0\nkind = 'spell'\namount = 1\n\
             [[row]]\nskill = 603\norder = 0\nkind = 'spell'\namount = 1\n",
        )
        .file(
            "tables/form_choices.toml",
            "[[row]]\nid = 1\nlist = 4\nname = 'test.pick'\ngroup = 1\nskill = 602\n\
             [[row]]\nid = 4\nlist = 4\nname = 'test.pick'\ngroup = 1\nskill = 602\ncast_item = 502\n",
        )
        .file(
            "tables/fortunes.toml",
            "[[row]]\nid = 1\ncard = 1\nstars = 8\ntitle = 'test.offer'\ntext = 'test.item'\n",
        )
        .file("tables/fortune_weights.toml", "[[row]]\nfortune = 1\nweight = 99\nskill = 603\n")
        .file(
            "tables/fortune_cards.toml",
            "[[row]]\ncard = 1\npicture = 'textures/rgba8_mips.ktx2'\n",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{control = 'fortune', action = 'fortune'}]\n",
        )
        .templates("[[row]]\nid = 1\nkind = 'npc'\n[[row]]\nid = 7\nkind = 'npc'\n")
        .combat(
            "[[row]]\nid = 1\naggression = 'peaceful'\ntalk = 'event'\ntalk_arg = 4\n\
             [[row]]\nid = 7\naggression = 'peaceful'\nmenu = 1\n",
        )
        .zone(
            "[[spawn]]\ntemplate = 1\nposition = [4.0, 0.0, 5.0]\nheading = 0.0\n\
             [[spawn]]\ntemplate = 7\nposition = [5.0, 0.0, 5.0]\nheading = 0.0\n",
        )
        .file("events/global.csevt", EVENTS)
        .asset(
            "strings/en/test.csstr",
            AssetKind::Strings,
            AssetRole::Client,
            strings::write(&table).unwrap(),
        )
}

/// The item extras messages and what a cast sends, in order.
fn extras_kinds(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::SkillFire(fire) => Some(format!("fire {}", fire.skill)),
            ServerMessage::SkillEffect(effect) => Some(format!("effect {}", effect.skill)),
            ServerMessage::SkillFailed(failed) => Some(format!("failed {:?} {:?}", failed.seq, failed.code)),
            ServerMessage::FormChoiceOpen(open) => Some(format!("form open {}", open.list)),
            ServerMessage::FormChoiceClose(close) => Some(format!("form close {:?}", close.reason)),
            ServerMessage::FortuneOpen(_) => Some("fortune open".to_owned()),
            ServerMessage::FortuneCard(card) => Some(format!("card {}", card.fortune)),
            ServerMessage::FortuneClose(_) => Some("fortune close".to_owned()),
            ServerMessage::ItemShowcase(show) => Some(format!("showcase {}", show.item)),
            ServerMessage::ItemResult(result) => Some(format!("result {} {:?}", result.seq, result.code)),
            _ => None,
        })
        .collect()
}

async fn through_result(bot: &mut Bot, seq: u16) -> Vec<String> {
    extras_kinds(
        &until(
            bot,
            |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
        )
        .await,
    )
}

/// Open the form choice of skill 601 (a `choice` effect) with a GM cast; its token.
async fn form_open(bot: &mut Bot) -> u32 {
    bot.gm_command("cast 601").unwrap();
    let seen = until(bot, |message| matches!(message, ServerMessage::FormChoiceOpen(_))).await;
    let kinds = extras_kinds(&seen);
    // The choice opens after the cast's effect.
    let effect = kinds.iter().position(|kind| kind == "effect 601");
    assert!(
        effect.is_some_and(|effect| effect + 1 == kinds.len() - 1),
        "{kinds:?}"
    );
    let Some(ServerMessage::FormChoiceOpen(open)) = seen.last() else {
        unreachable!()
    };
    open.token
}

/// MSG-157: `FormChoose` sends the skill messages, then `ItemResult`; refused at the cast,
/// `SkillFailed` without a seq, then `ItemResult { failed }`; the choice opens after the cast's
/// `SkillEffect`. `FortuneDraw` sends `FortuneCard` then the result; `FortuneAccept` the skill
/// messages, then the result.
/// MSG-158: the tokens are the server's, a fresh one for each session; a request naming a token
/// that is not the open session is `stale`, a close naming one is ignored, and a zone change ends
/// the session without a message.
/// MSG-155: all of it goes to the one character; a player near by sees only the casts.
#[tokio::test]
async fn msg_155_157_158_form_choices_and_fortunes_answer_in_order_to_their_character_with_server_tokens() {
    let _timed = Timed::start("msg_155_157_158");
    let world = World::start(extras_content()).await;
    let actor = world
        .player(
            Seed::new("Kestrel")
                .gm(GmLevel::Administrator)
                .items(vec![instance(1, 0, (1 << 48) + 6000, SCROLL, 2)]),
        )
        .await;
    let observer = world.player(Seed::new("Falcon").at(6.5, 4.0)).await;
    let (mut bot, _, entry) = world.join("Kestrel", actor).await;
    let (mut other, other_entity, _) = world.join("Falcon", observer).await;
    let fortune_npc = entry.npcs().find(|npc| npc.template == 7).unwrap().id;
    let choose = |bot: &Bot, seq, token, row| bot.form_choose(FormChoose { seq, token, row }).unwrap();

    // Form choice: a token that is not the open one is stale; a close naming it is ignored.
    let token = form_open(&mut bot).await;
    choose(&bot, 1, token + 1, 4);
    assert_eq!(through_result(&mut bot, 1).await, ["result 1 Stale"]);
    bot.form_choice_close(FormChoiceClose {
        token: token + 1,
        reason: FormChoiceCloseReason::Closed,
    })
    .unwrap();
    // Refused at the cast (three reagents needed): `SkillFailed` without a seq, then failed.
    choose(&bot, 2, token, 1);
    assert_eq!(
        through_result(&mut bot, 2).await,
        [
            format!("failed None {:?}", SkillCode::NoItem),
            "result 2 Failed".to_owned()
        ]
    );
    // Chosen with the scroll: the skill messages, then the result.
    choose(&bot, 3, token, 4);
    let kinds = through_result(&mut bot, 3).await;
    assert_eq!(kinds.first().map(String::as_str), Some("fire 602"), "{kinds:?}");
    assert!(kinds.contains(&"effect 602".to_owned()), "{kinds:?}");
    assert_eq!(kinds.last().map(String::as_str), Some("result 3 Ok"), "{kinds:?}");
    // The session ended with the choice: its token is stale now.
    choose(&bot, 4, token, 4);
    assert_eq!(through_result(&mut bot, 4).await, ["result 4 Stale"]);
    // A new session has a new token.
    let second = form_open(&mut bot).await;
    assert_ne!(second, token);

    // Fortune: opened from the menu, a card then the result, the cast then the result.
    bot.interact(fortune_npc).unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::NpcMenu(menu) if menu.npc == fortune_npc => Some(()),
        _ => None,
    })
    .await;
    bot.npc_menu_choice(fortune_npc, 1, 0).unwrap();
    let open = message(&mut bot, |message| match message {
        ServerMessage::FortuneOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!((open.npc, open.cards), (Some(fortune_npc), 4));
    assert!(![token, second].contains(&open.token));
    bot.fortune_draw(FortuneDraw {
        seq: 5,
        token: open.token + 1,
        pick: 0,
    })
    .unwrap();
    assert_eq!(through_result(&mut bot, 5).await, ["result 5 Stale"]);
    bot.fortune_draw(FortuneDraw {
        seq: 6,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    assert_eq!(through_result(&mut bot, 6).await, ["card 1", "result 6 Ok"]);
    bot.fortune_accept(FortuneAccept {
        seq: 7,
        token: open.token,
    })
    .unwrap();
    let kinds = through_result(&mut bot, 7).await;
    assert_eq!(kinds.first().map(String::as_str), Some("fire 603"), "{kinds:?}");
    assert_eq!(kinds.last().map(String::as_str), Some("result 7 Ok"), "{kinds:?}");

    // A zone change ends the open form choice without a message on either side.
    gm(&mut bot, "goto 2 6 4").await;
    let entered = message(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    bot.zone_ready(entered).await.unwrap();
    let seen = session_barrier(&mut bot).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::FormChoiceClose(_))),
        "{seen:#?}"
    );
    choose(&bot, 8, second, 4);
    assert_eq!(through_result(&mut bot, 8).await, ["result 8 Stale"]);

    // The observer saw casts only: no choice, fortune or result of the actor's.
    let seen = zone_barrier(&mut other, other_entity).await;
    let kinds = extras_kinds(&seen);
    assert!(
        kinds
            .iter()
            .all(|kind| kind.starts_with("fire ") || kind.starts_with("effect ")),
        "{kinds:?}"
    );
    assert!(kinds.contains(&"fire 602".to_owned()), "{kinds:?}");
    drop((bot, other));
    world.end().await;
}

/// MSG-159: `ItemShowcase` is sent at once with its `delay` (the server does not wait it out:
/// no tick and no time passes before it arrives). MSG-155: the showcase goes to its character;
/// its announcement is a `Notice` to the announcement's scope.
#[tokio::test]
async fn msg_155_159_showcase_is_sent_at_once_to_its_character_and_announced_to_the_scope() {
    let _timed = Timed::start("msg_155_159");
    let world = World::start(extras_content()).await;
    let actor = world.player(Seed::new("Kestrel")).await;
    let observer = world.player(Seed::new("Falcon").at(6.5, 4.0)).await;
    let (mut bot, _, entry) = world.join("Kestrel", actor).await;
    let (mut other, other_entity, _) = world.join("Falcon", observer).await;
    let showcase_npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;

    bot.interact(showcase_npc).unwrap();
    let show = message(&mut bot, |message| match message {
        ServerMessage::ItemShowcase(show) => Some(show),
        _ => None,
    })
    .await;
    assert_eq!(
        (show.item, show.durability, show.delay),
        (REAGENT, Some(12), 0.75)
    );
    let notice = message(&mut other, |message| match message {
        ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.offer") => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.args.first().map(String::as_str), Some("Kestrel"));
    let seen = zone_barrier(&mut other, other_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::ItemShowcase(_))),
        "{seen:#?}"
    );
    drop((bot, other));
    world.end().await;
}
