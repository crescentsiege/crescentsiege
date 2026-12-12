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
        let local = Embedded::start(&recording, &source, &release).unwrap();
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
        let error = Embedded::start(&recording, &source, &release).err().unwrap();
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
