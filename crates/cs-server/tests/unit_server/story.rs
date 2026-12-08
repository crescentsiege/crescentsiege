//! The `story_scene` event action on the running server (specs/4F BLS-020, BLS-021).

use cs_bot::proto::{PartyAnswer, PartyInvite, StoryScene};

use super::*;

const EVENTS: &str = "format = 1
[[event]]
id = 1
do = [
  {op = 'give_money', amount = 19},
  {op = 'story_scene', scene = 7, to = 'zone'},
  {op = 'story_scene', scene = 8},
]
[[event]]
id = 3
do = [{op = 'story_scene', scene = 9, to = 'party'}]
";

fn story_content() -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'quests_party']\n",
        )
        .file("profile/world/quests_party.toml", "[party]\nsame_zone = false\ninvite_interval = 0.0\n")
        .templates("[[row]]\nid = 1\nkind = 'npc'\n[[row]]\nid = 10\nkind = 'npc'\n")
        .combat(
            "[[row]]\nid = 1\naggression = 'peaceful'\ntalk = 'event'\ntalk_arg = 1\n\
             [[row]]\nid = 10\naggression = 'peaceful'\ntalk = 'event'\ntalk_arg = 3\n",
        )
        .zone(
            "[[spawn]]\ntemplate = 1\nposition = [4.0, 0.0, 5.0]\nheading = 0.0\n\
             [[spawn]]\ntemplate = 10\nposition = [5.0, 0.0, 5.0]\nheading = 0.0\n",
        )
        .file("events/global.csevt", EVENTS)
}

fn is_scene(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::StoryScene(_))
}

async fn scene(bot: &mut Bot, scene: u32) {
    let shown = message(bot, |message| is_scene(&message).then_some(message)).await;
    assert_eq!(shown, ServerMessage::StoryScene(StoryScene { scene }));
}

/// No (further) scene reached `bot` before a round trip through its session.
async fn no_scene(bot: &mut Bot) {
    let seen = session_barrier(bot).await;
    assert!(!seen.iter().any(is_scene), "{seen:?}");
}

/// BLS-020, BLS-021: `story_scene` sends `StoryScene { scene }` to the run's character (`self`,
/// the default), every living player of its zone (`zone`) or the members of its party in its zone
/// (`party`), after the event's earlier actions are committed; dead characters, players of
/// another zone and anyone the audience leaves out get nothing, and nothing else sends a scene.
#[tokio::test]
async fn bls_020_021_story_scene_audiences_skip_the_dead_and_other_zones() {
    let _timed = Timed::start("bls_020_021");
    let world = World::start(story_content()).await;
    let caller_id = world.player(Seed::new("Caller")).await;
    let ally_id = world.player(Seed::new("Ally").at(5.0, 4.0)).await;
    let passerby_id = world.player(Seed::new("Passerby").at(70.0, 4.0)).await;
    let distant_id = world
        .player(Seed {
            zone: 2,
            ..Seed::new("Distant")
        })
        .await;
    let fallen_id = world
        .player(Seed {
            hp: 0,
            ..Seed::new("Fallen").at(5.0, 4.0)
        })
        .await;
    let (mut caller, caller_entity, entry) = world.join("Caller", caller_id).await;
    let npc = |template| entry.npcs().find(|spawn| spawn.template == template).unwrap().id;
    let (mut ally, _, _) = world.join("Ally", ally_id).await;
    let (mut passerby, _, _) = world.join("Passerby", passerby_id).await;
    let (mut distant, _, _) = world.join("Distant", distant_id).await;
    let (mut fallen, _, fallen_entry) = world.join("Fallen", fallen_id).await;
    assert_eq!(fallen_entry.stats.unwrap().hp, 0);
    for (bot, id, name) in [
        (&mut ally, ally_id, "Ally"),
        (&mut distant, distant_id, "Distant"),
    ] {
        caller.party_invite(PartyInvite { name: name.into() }).unwrap();
        message(bot, |message| {
            matches!(message, ServerMessage::PartyInvited(invite) if invite.from == caller_id.0).then_some(())
        })
        .await;
        bot.party_answer(PartyAnswer {
            from: caller_id.0,
            accept: true,
            blocked: false,
        })
        .unwrap();
        message(&mut caller, |message| {
            matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == id.0).then_some(())
        })
        .await;
    }

    // `zone` then `self`: the caller sees both, its zone's living players the first.
    caller.interact(npc(1)).unwrap();
    scene(&mut caller, 7).await;
    scene(&mut caller, 8).await;
    scene(&mut ally, 7).await;
    scene(&mut passerby, 7).await;
    assert_eq!(world.saved(caller_id).await.money, 19);
    let seen = zone_barrier(&mut caller, caller_entity).await;
    assert!(!seen.iter().any(is_scene), "{seen:?}");
    for bot in [&mut ally, &mut passerby, &mut distant, &mut fallen] {
        no_scene(bot).await;
    }

    // `party`: the caller and its party in its zone, not the member in zone 2.
    caller.interact(npc(10)).unwrap();
    scene(&mut caller, 9).await;
    scene(&mut ally, 9).await;
    let seen = zone_barrier(&mut caller, caller_entity).await;
    assert!(!seen.iter().any(is_scene), "{seen:?}");
    for bot in [&mut ally, &mut passerby, &mut distant, &mut fallen] {
        no_scene(bot).await;
    }
    drop((caller, ally, passerby, distant, fallen));
    world.end().await;
}
