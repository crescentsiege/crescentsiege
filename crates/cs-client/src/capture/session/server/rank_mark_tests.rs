#[path = "../../../../tests/net_session/fixture.rs"]
#[allow(
    dead_code,
    reason = "Only the release builder is needed from the network test fixtures"
)]
pub(super) mod fixture;

use super::*;
use crate::{
    front::roles::FrontContent, m11::clan::plate_symbols, session::messages::ServerMessage,
    world::entities::WorldEntities,
};

#[test]
fn q1035_replay_entry_tag_supplies_the_plate_rank_mark() {
    const TEXTURE: &str = "textures/fixture-rank.ktx2";
    let temp = tempfile::tempdir().unwrap();
    fixture::release_with_roles(
        temp.path(),
        |files| {
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            *manifest = std::str::from_utf8(manifest)
                .unwrap()
                .replace("\"logout\"", "\"logout\", \"social\"")
                .into_bytes();
            files.insert(
                "profile/social.toml".into(),
                format!(
                    r#"
[rankings]
mark_textures = [{{mark=513, texture="{TEXTURE}"}}, {{mark=514, texture="{TEXTURE}"}}, {{mark=516, texture="{TEXTURE}"}}]
marks = [
  {{ranking=1, nation=2, from=1, to=10, mark=514}},
  {{ranking=2, nation=1, from=1, to=1, mark=514}},
  {{ranking=1, nation=0, from=1, to=2, mark=514}},
  {{ranking=1, nation=1, from=2, to=4, mark=513}},
]
"#
                )
                .into_bytes(),
            );
            files.insert(
                "tables/rankings.toml".into(),
                br#"
[[row]]
id = 1
subject = "character"
score = "level"
partition = "nation"
every = 0

[[row]]
id = 2
subject = "character"
score = "level"
min_score = 2
"#
                .to_vec(),
            );
            files.insert(
                TEXTURE.into(),
                cs_testdata::build_files()
                    .unwrap()
                    .remove("textures/rgba8_nomips.ktx2")
                    .unwrap(),
            );
        },
        &BTreeMap::from([("tables/rankings.cstbl", cs_pack_core::Role::Server)]),
    );
    let release = temp.path().join("channels/live.release");
    let source = Content::open(&release).unwrap();
    let profile = source.profile().unwrap();
    let presentation = FrontContent::load(profile, source.as_ref()).unwrap();

    fs::write(
        temp.path().join("steps.toml"),
        "[[step]]\nt=0\naction='mark'\nname='arrival'\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("checkpoints.csv"),
        "name,t,frame,kind,settle,draw_rate\narrival,0,0,still,0,20\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("frames.csv"),
        "file,t\nframes/frame-00000.png,0\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("traffic.csv"),
        "t,direction,message,fields,bundled\n",
    )
    .unwrap();
    let manifest = temp.path().join("capture.toml");
    for (field, level, expected) in [("rank_mark=513", 2, 513), ("", 1, 0)] {
        write_rank_manifest(&manifest, field, level);
        let recording = Recording::read(temp.path(), false).unwrap();
        let local = Embedded::start(&recording, &source, &release, temp.path()).unwrap();
        let endpoint = &local.endpoint;
        let pin = STANDARD.encode(endpoint.pin.unwrap());
        let login = Login {
            addr: local.server.login_addr().unwrap(),
            world_addr: local.server.world_addr(local.world).unwrap(),
            world: local.world,
            realm: endpoint.realm.as_deref().unwrap(),
            tls: cs_bot::BotTls::pinned(&[&pin]).unwrap(),
            secret: endpoint.password.as_deref().unwrap(),
            inviter: local.replay.unwrap().0,
            traffic: Default::default(),
        };
        let bot = local
            .runtime
            .block_on(login.enter(SeededBot {
                placement: "self".into(),
                account: local.account_name.clone(),
                character: local.replay.unwrap().0,
                name: local.character_name.clone(),
                party: false,
                goods: Vec::new(),
            }))
            .unwrap();
        let enter = bot.enter;
        let character = Box::new(enter.self_state.into());
        let mut world = WorldEntities::new(&presentation.profile, enter.zone);
        world.observe(
            &ServerMessage::EnterWorld {
                entity: enter.entity,
                zone: enter.zone,
                position: enter.position,
                heading: enter.heading,
                character,
                tick: enter.tick,
                tick_rate: enter.tick_rate,
                time_of_day: enter.time_of_day,
            },
            &presentation,
            0.0,
        );
        let entity = world.store.own_entity().unwrap();
        assert_eq!(entity.social.as_ref().unwrap().mark, expected);
        let symbols = plate_symbols(
            &presentation.profile,
            &presentation.tables,
            entity,
            0,
            10.0,
            false,
            |_, _| None,
        );
        let assets: Vec<_> = symbols.iter().map(|symbol| symbol.asset.as_str()).collect();
        let expected_assets: &[_] = if expected == 0 { &[] } else { &[TEXTURE] };
        assert_eq!(assets, expected_assets);
        local.shutdown().unwrap();
    }

    for (mark, reason) in [
        (515, "rank_mark 515 is missing from rankings.mark_textures"),
        (516, "rank_mark 516: no rankings.marks row can produce it"),
    ] {
        write_rank_manifest(&manifest, &format!("rank_mark={mark}"), 1);
        let recording = Recording::read(temp.path(), false).unwrap();
        let error = Embedded::start(&recording, &source, &release, temp.path())
            .err()
            .unwrap();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

fn write_rank_manifest(path: &Path, field: &str, level: u16) {
    fs::write(
        path,
        format!(
            r#"
id = "synthetic-rank"
kind = "session"
[session]
rate = 20
steps = "steps.toml"
video = "frames/frame-%05d.png"
[session.start.character]
race = 1
class = 1
level = {level}
zone = 1
position = [5, 0, 5]
heading = 0
{field}
"#
        ),
    )
    .unwrap();
}

/// A release whose ranking 2 ranks characters per nation by monthly national points, computed only at game-clock
/// midnight, and whose rank mark 30 is that ranking's first place (mark 20, a clan ranking's, comes first); with the
/// session files of a one-step recording in `dir`.
fn midnight_ladder_release(dir: &Path) -> std::path::PathBuf {
    const TEXTURE: &str = "textures/fixture-rank.ktx2";
    fixture::release_with_roles(
        dir,
        |files| {
            let manifest = files.get_mut(cs_profile::MANIFEST_ID).unwrap();
            *manifest = std::str::from_utf8(manifest)
                .unwrap()
                .replace("\"logout\"", "\"logout\", \"social\"")
                .into_bytes();
            files.insert(
                "profile/social.toml".into(),
                format!(
                    r#"
[rankings]
mark_choice = "best_place"
mark_textures = [{{mark=20, texture="{TEXTURE}"}}, {{mark=30, texture="{TEXTURE}"}}]
marks = [
  {{ranking=1, nation=0, from=1, to=1, mark=20}},
  {{ranking=2, nation=0, from=1, to=1, mark=30}},
]
"#
                )
                .into_bytes(),
            );
            files.insert(
                "tables/rankings.toml".into(),
                br#"
[[row]]
id = 1
subject = "clan"
score = "points"

[[row]]
id = 2
subject = "character"
score = "stat.national_points_month"
tiebreak = "stat.national_points"
partition = "nation"
size = 100
at_midnight = true
"#
                .to_vec(),
            );
            files.insert(
                TEXTURE.into(),
                cs_testdata::build_files()
                    .unwrap()
                    .remove("textures/rgba8_nomips.ktx2")
                    .unwrap(),
            );
        },
        &BTreeMap::from([("tables/rankings.cstbl", cs_pack_core::Role::Server)]),
    );
    for (name, text) in [
        ("steps.toml", "[[step]]\nt=0\naction='mark'\nname='arrival'\n"),
        (
            "checkpoints.csv",
            "name,t,frame,kind,settle,draw_rate\narrival,0,0,still,0,20\n",
        ),
        ("frames.csv", "file,t\nframes/frame-00000.png,0\n"),
        ("traffic.csv", "t,direction,message,fields,bundled\n"),
    ] {
        fs::write(dir.join(name), text).unwrap();
    }
    dir.join("channels/live.release")
}

/// The replay character's world connection after its zone entry, and its entry.
async fn enter_replay(local: &Embedded) -> (cs_bot::Bot, cs_proto::EnterWorld) {
    let (character, _) = local.replay.unwrap();
    let endpoint = &local.endpoint;
    let pin = STANDARD.encode(endpoint.pin.unwrap());
    let tls = cs_bot::BotTls::pinned(&[&pin]).unwrap();
    let realm = endpoint.realm.as_deref().unwrap();
    let hello = |role| cs_bot::Bot::hello_request("capture", cs_proto::Platform::Other, realm, role);
    let mut login = cs_bot::Bot::connect(local.server.login_addr().unwrap(), "127.0.0.1", tls.clone())
        .await
        .unwrap();
    login.hello(hello(cs_proto::Role::Login)).await.unwrap().unwrap();
    login
        .login(&local.account_name, endpoint.password.as_deref().unwrap())
        .await
        .unwrap()
        .unwrap();
    let ticket = login.select_server(local.world).await.unwrap();
    let world_addr = local.server.world_addr(local.world).unwrap();
    let mut bot = cs_bot::Bot::connect(world_addr, "127.0.0.1", tls).await.unwrap();
    bot.hello(hello(cs_proto::Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let enter = bot.select_character(character.0).await.unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    (bot, enter)
}

/// REF-030 `[session.start]` (Q-1986, Q-1987): a start's `rank_mark` from a nation ranking computed at game-clock
/// midnight (no month points, so a computation leaves the character out) stays on the character's tag after the
/// replay sets the start's game date with the GM `clock` line, as it does after entry.
#[test]
fn q1987_seeded_midnight_ranking_mark_survives_the_start_date() {
    let temp = tempfile::tempdir().unwrap();
    let release = midnight_ladder_release(temp.path());
    let source = Content::open(&release).unwrap();
    write_rank_manifest(&temp.path().join("capture.toml"), "rank_mark=30", 1);
    let recording = Recording::read(temp.path(), false).unwrap();
    let local = Embedded::start(&recording, &source, &release, temp.path()).unwrap();
    let (character, _) = local.replay.unwrap();
    let marks = local.runtime.block_on(async {
        let (mut bot, enter) = enter_replay(&local).await;
        let mut marks = vec![enter.self_state.social.as_ref().map_or(0, |tag| tag.mark)];
        // As the replay sets a start's `date` (and its hour): the character briefly a GM, the GM `clock` line.
        assert!(
            local
                .server
                .set_character_gm_level_for_test(
                    local.world,
                    enter.zone,
                    character,
                    cs_storage::GmLevel::GameMaster
                )
                .await
        );
        bot.send(cs_proto::ClientMessage::GmCommand(cs_proto::GmCommand {
            line: "clock 1 1 2 12 0".into(),
        }))
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(message) = tokio::time::timeout_at(deadline, bot.recv()).await {
            match message.unwrap() {
                cs_proto::ServerMessage::GmResult(result) => assert!(result.ok, "{}", result.text),
                cs_proto::ServerMessage::EntitySocial(update) if update.id == enter.entity => {
                    marks.push(update.social.mark);
                }
                _ => {}
            }
        }
        marks
    });
    local.shutdown().unwrap();
    assert_eq!(marks.first(), Some(&30), "the entry tag carries the seeded mark");
    assert_eq!(
        marks.last(),
        Some(&30),
        "own tag marks after the start date: {marks:?}"
    );
}

/// CSS-090, WAR-075 (REF-030, Q-1987): a GM start with a `rank_mark` and national points but no monthly points keeps
/// its mark, yet the ranking that gives the mark does not list it on its pages (nor, as the server builds it from the
/// same list, on the board's `ranking:` section): the replay seeds the tag mark, not a place in the stored list.
#[test]
fn css_090_a_start_rank_mark_lists_no_gm_without_monthly_points() {
    let temp = tempfile::tempdir().unwrap();
    let release = midnight_ladder_release(temp.path());
    let source = Content::open(&release).unwrap();
    write_rank_manifest(
        &temp.path().join("capture.toml"),
        "rank_mark=30\ngm=true\nnational_points=100",
        1,
    );
    let recording = Recording::read(temp.path(), false).unwrap();
    let local = Embedded::start(&recording, &source, &release, temp.path()).unwrap();
    let (mark, page) = local.runtime.block_on(async {
        let (mut bot, enter) = enter_replay(&local).await;
        let mark = enter.self_state.social.as_ref().map_or(0, |tag| tag.mark);
        // Nation 0 answers every partition's page at once (CSS-093).
        bot.send(cs_proto::ClientMessage::RankingRequest(
            cs_proto::RankingRequest {
                ranking: 2,
                nation: 0,
                page: 0,
            },
        ))
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let page = loop {
            let message = tokio::time::timeout_at(deadline, bot.recv())
                .await
                .unwrap()
                .unwrap();
            if let cs_proto::ServerMessage::RankingPage(page) = message {
                break page;
            }
        };
        (mark, page)
    });
    local.shutdown().unwrap();
    assert_eq!(mark, 30, "the entry tag carries the start's mark");
    assert!(page.entries.is_empty(), "the ladder lists no one: {page:?}");
    assert!(page.own.is_none(), "{page:?}");
}
