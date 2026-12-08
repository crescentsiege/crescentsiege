//! Connects the shared server scenario to the client release and HUD harnesses.

use std::{collections::BTreeMap, fs};

use tokio::time::timeout;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_bot::{Bot, BotTls, proto};
use cs_client::front::roles::FrontContent;
use cs_engine::assets::ReleaseProfile;
use cs_formats::layout;
use cs_net::ClientTls;
use cs_pack_core::Role;
use cs_profile::{MANIFEST_ID, MemorySource, Profile, ProfileSource, engine};
use cs_server::server::Server;
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter, SqliteStorage, Storage, password};
use rcgen::PublicKeyData;

use super::{
    super::fixture::{PASSWORD, REALM, WAIT, WORLD, release_with_roles},
    ARENA, TEAM_SIZE,
};

#[allow(
    clippy::needless_update,
    reason = "the shared fixture fills the two overrides supported by the client package builder"
)]
#[path = "../../../../cs-server/tests/zone/war_script/fixture.rs"]
mod shared;

type BuiltRelease = BTreeMap<String, Vec<u8>>;

#[derive(Default)]
struct ReleaseOverrides<'a> {
    zone_rows: Option<String>,
    extra_files: BTreeMap<&'a str, &'a str>,
}

fn zone_rows() -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
}

fn build_synthetic_release(overrides: ReleaseOverrides<'_>) -> BuiltRelease {
    let mut files = overrides
        .extra_files
        .into_iter()
        .map(|(id, text)| (id.to_owned(), text.as_bytes().to_vec()))
        .collect::<BTreeMap<_, _>>();
    files.insert(
        "tables/zones.toml".into(),
        overrides.zone_rows.unwrap().into_bytes(),
    );
    files
}

// These constants are private to the server acceptance harness.
const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";
const STANDING_STATS: &str = r#"
[[row]]
id = 80
key = "national_points"
[[row]]
id = 81
key = "national_points_month"
"#;

pub(super) mod wave_a3 {
    pub(in super::super) const DUTIES: &str = r#"
[[row]]
id=1
chief=true
permissions=["transfer","clan_war"]
[[row]]
id=2
[[row]]
id=3
external=true
permissions=["transfer"]
"#;
}

const STRINGS: &str = include_str!("strings.toml");
const SELECT_SCENE: &str = "profile/front/scenes/war14.toml";
const MAP: &str = "ui/hud/map.ktx2";
pub(super) const HOME: [f32; 3] = [20.0, 0.0, 4.0];

fn add_release_files(files: &mut BTreeMap<String, Vec<u8>>) {
    // The network harness adds logout settings for its other tests. The shared war manifest
    // declares its own profile groups.
    files.remove("profile/logout.toml");
    files.extend(shared::synthetic());
    files.insert("profile/wkc.toml".into(), include_bytes!("wkc.toml").to_vec());

    let zones = files.get_mut("tables/zones.toml").unwrap();
    let rows = String::from_utf8(std::mem::take(zones)).unwrap();
    *zones = rows
        .replacen(
            &format!("id = {ARENA}\n"),
            &format!("id = {ARENA}\nminimap = '{MAP}'\n"),
            1,
        )
        .into_bytes();
    let nations = files.get_mut("tables/nations.toml").unwrap();
    let mut rows = String::from_utf8(std::mem::take(nations)).unwrap();
    for nation in [1, 2] {
        rows = rows.replace(
            &format!("id = {nation}\n"),
            &format!("id = {nation}\nselect_scene = '{SELECT_SCENE}'\n"),
        );
    }
    *nations = rows.into_bytes();

    let slots: String = (0..3)
        .map(|index| format!("[[slots]]\nindex = {index}\nposition = [0, 0, 0]\nheading = 0\ncreate_heading = 0\nspot_from = [0, 1, 0]\n"))
        .collect();
    files.insert(SELECT_SCENE.into(), slots.into_bytes());
    files.insert(
        MAP.into(),
        cs_testdata::build_files()
            .unwrap()
            .remove("textures/rgba8_nomips.ktx2")
            .unwrap(),
    );
}

pub(super) fn package(path: &std::path::Path) {
    release_with_roles(
        path,
        add_release_files,
        &BTreeMap::from([
            ("tables/nation_homes.cstbl", Role::Server),
            ("tables/rankings.cstbl", Role::Server),
            ("tables/timer_kinds.cstbl", Role::Client),
        ]),
    );
}

pub(super) struct Player {
    pub name: String,
    pub id: CharId,
    pub nation: u8,
}

impl Player {
    pub(super) fn home(&self) -> u16 {
        home(self.nation)
    }
}

fn home(nation: u8) -> u16 {
    if nation == 1 { 1 } else { 3 }
}

pub(super) fn roster(config: &cs_server::config::ServerConfig) -> (Player, Vec<Player>) {
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
    let seed = |name: String, nation, gm| {
        let account = storage.create_account(&name, &hash).unwrap();
        if gm {
            storage.set_gm_level(account.id, GmLevel::Administrator).unwrap();
        }
        let row = storage
            .create_character(&NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: name.clone(),
                nation,
                race: 1,
                class: 1,
                appearance: Vec::new(),
                state: CharacterState {
                    zone: home(nation),
                    level: 1,
                    position: HOME,
                    hp: 100,
                    ..Default::default()
                },
            })
            .unwrap();
        let mut state = row.state;
        state.standing.points = 20;
        state.standing.points_month = 20;
        storage.save_character_state(row.id, &state).unwrap();
        Player {
            name,
            id: row.id,
            nation,
        }
    };
    let admin = seed("Admin".into(), 1, true);
    let players = [(1, "Amber"), (2, "Birch")]
        .into_iter()
        .flat_map(|(nation, prefix)| {
            (0..TEAM_SIZE).map(move |index| seed(format!("{prefix}{index:02}"), nation, false))
        })
        .collect();
    (admin, players)
}

pub(super) fn tls(
    dir: &std::path::Path,
    config: &mut cs_server::config::ServerConfig,
) -> (ClientTls, BotTls) {
    let identity = rcgen::generate_simple_self_signed(vec!["war.synthetic.test".into()]).unwrap();
    config.tls.dev_plaintext = false;
    config.tls.cert_path = dir.join("server.crt");
    config.tls.key_file = dir.join("server.key");
    fs::write(&config.tls.cert_path, identity.cert.pem()).unwrap();
    fs::write(&config.tls.key_file, identity.signing_key.serialize_pem()).unwrap();
    let pin = STANDARD.encode(
        ring::digest::digest(
            &ring::digest::SHA256,
            &identity.signing_key.subject_public_key_info(),
        )
        .as_ref(),
    );
    (
        ClientTls::from_pins([pin.as_str()]).unwrap(),
        BotTls::pinned(&[&pin]).unwrap(),
    )
}

pub(super) async fn join_bot(server: &Server, tls: BotTls, player: &Player) -> Bot {
    timeout(WAIT, async {
        let hello = |role| Bot::hello_request("fixture", proto::Platform::Other, REALM, role);
        let mut login = Bot::connect(server.login_addr().unwrap(), "localhost", tls.clone())
            .await
            .unwrap();
        login.hello(hello(proto::Role::Login)).await.unwrap().unwrap();
        login.login(&player.name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = Bot::connect(server.world_addr(WORLD).unwrap(), "localhost", tls)
            .await
            .unwrap();
        bot.hello(hello(proto::Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entry = bot.select_character(player.id.0).await.unwrap();
        assert_eq!((entry.zone, entry.position), (player.home(), HOME));
        bot.zone_ready(entry.zone).await.unwrap();
        bot
    })
    .await
    .unwrap_or_else(|_| panic!("{} did not enter their home zone", player.name))
}

pub(super) async fn gm_command(gm: &mut Bot, line: &str) {
    gm.gm_command(line).unwrap();
    let proto::ServerMessage::GmResult(result) =
        wait_for_bot(gm, line, |msg| matches!(msg, proto::ServerMessage::GmResult(_))).await
    else {
        unreachable!()
    };
    assert!(result.ok, "{line}: {}", result.text);
}

pub(super) async fn warp_bot(bot: &mut Bot, stage: &str, zone: u16, admitted: bool) {
    let reply = wait_for_bot(bot, stage, |msg| {
        matches!(
            msg,
            proto::ServerMessage::ZoneChange(_) | proto::ServerMessage::WarpResult(_)
        )
    })
    .await;
    match reply {
        proto::ServerMessage::ZoneChange(change) => {
            assert!(admitted, "{stage}: unexpected warp");
            assert_eq!(change.zone, zone);
            if zone != ARENA {
                assert_eq!(change.position, HOME);
            }
            timeout(WAIT, bot.zone_ready(zone)).await.unwrap().unwrap();
            if zone == ARENA {
                wait_for_bot(
                    bot,
                    stage,
                    |msg| matches!(msg, proto::ServerMessage::Timer(timer) if timer.seconds == Some(599)),
                )
                .await;
            }
        }
        proto::ServerMessage::WarpResult(result) => {
            assert!(!admitted, "{stage}: unexpected refusal");
            assert_eq!(
                (result.id, result.code, result.args),
                (1, proto::WarpCode::War, vec!["full".into()])
            );
        }
        _ => unreachable!(),
    }
}

pub(super) fn client_content(release: &ReleaseProfile<'_>) -> FrontContent {
    let mut source = cs_testdata::hud::source(
        &format!(
            "{}\n[top_notice]\nfade=0.0\nspeed=16000.0\n[notices.war]\nshow='top'\nqueue=3\npasses=1\n[notices.war_chat]\nshow='top'\nqueue=3\npasses=1\n",
            cs_testdata::hud::HUD
        ),
        false,
    )
    .unwrap()
    .with(
        MANIFEST_ID,
        "name='war-hud'\nversion='1.0.0'\nprofile_api='1.20'\n[parts]\nvalues=['hud','effects','wkc','social','war']",
    )
    .with("strings/en/war14.toml", STRINGS)
    .with("profile/wkc.toml", include_str!("wkc.toml"))
    .with(
        "profile/social.toml",
        "[clans]\nline_needs_symbol=false\nduty_symbols=[{duty=3,nation=1,texture='ui/hud/commander-one.ktx2'},{duty=3,nation=2,texture='ui/hud/commander-two.ktx2'}]",
    )
    .with(
        engine::items_ui::FILE,
        "[iwn.status]\ntabs=[{control='tab_stats',window='status_page'}]\nlines=[{control='points',text='war14.points'}]",
    )
    .with(
        "strings/en/items.toml",
        "\"items.cannot_equip\"='Cannot equip'\n\"items.destroy_confirm\"='Destroy?'\n\"items.count.quantity\"='Quantity'",
    );
    for id in ["profile/war.toml", SELECT_SCENE] {
        source.insert(id, release.read(id, usize::MAX).unwrap());
    }
    for name in [
        "zones",
        "nations",
        "stats",
        "hostility",
        "war_objectives",
        "timer_kinds",
    ] {
        let id = cs_profile::compiled_table_id(name);
        source.insert(&id, release.read(&id, usize::MAX).unwrap());
    }
    source.insert(MAP, release.read(MAP, usize::MAX).unwrap());
    for id in ["ui/hud/commander-one.ktx2", "ui/hud/commander-two.ktx2"] {
        source.insert(id, source.read(MAP, usize::MAX).unwrap());
    }
    add_windows(&mut source);
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    FrontContent::load(profile, &source).unwrap()
}

fn add_windows(source: &mut MemorySource) {
    let registry = source.read(layout::registry::ASSET_ID, usize::MAX).unwrap();
    let mut registry = String::from_utf8(registry).unwrap();
    registry.push_str("\n[war_timer]\nlayout='ui/war14/timer.cslayout'\ntemplate=true\n");
    registry.push_str("\n[status_page]\nlayout='ui/war14/status_page.cslayout'\n");
    source.insert(layout::registry::ASSET_ID, registry);
    for (asset, rect, controls) in [
        (
            "ui/war14/timer.cslayout",
            [20, 125, 120, 163],
            "kind='text'\nid='str_time'\nrect=[0,0,100,18]\nfont={role='ui',size=12}",
        ),
        (
            "ui/hud/status.cslayout",
            [0, 0, 160, 100],
            "kind='button'\nid='tab_stats'\nrect=[0,0,90,18]",
        ),
        (
            "ui/war14/status_page.cslayout",
            [18, 50, 195, 135],
            "kind='text'\nid='points'\nrect=[5,30,150,50]\nfont={role='ui',size=12}",
        ),
    ] {
        source.insert(asset, format!("format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect={rect:?}\n[[root.children]]\n{controls}"));
    }
    let id = "ui/hud/minimap.cslayout";
    let mut minimap = layout::read(&source.read(id, usize::MAX).unwrap()).unwrap();
    let authored = layout::read(
        br#"format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[0,0,160,140]
[[root.children]]
id='war_toggle'
kind='button'
rect=[56,4,82,24]
[[root.children]]
id='war_picture'
kind='image'
rect=[10,26,110,96]
texture='ui/hud/map.ktx2'
[[root.children]]
id='score_one'
kind='text'
font={role='ui',size=12}
rect=[0,102,60,120]
[[root.children]]
id='score_two'
kind='text'
font={role='ui',size=12}
rect=[61,102,120,120]
[[root.children]]
id='war_areas'
kind='window'
rect=[0,0,120,100]
[[root.children.children]]
id='marker_5'
kind='area'
area_kind='group'
rect=[20,40,29,49]
[[root.children.children]]
id='marker_6'
kind='area'
area_kind='group'
rect=[35,40,44,49]
[[root.children.children]]
id='marker_7'
kind='area'
area_kind='group'
rect=[50,40,59,49]
[[root.children.children]]
id='marker_8'
kind='area'
area_kind='group'
rect=[65,40,74,49]
[[root.children.children]]
id='marker_9'
kind='area'
area_kind='group'
rect=[80,40,89,49]
"#,
    )
    .unwrap();
    minimap.root.children.extend(authored.root.children);
    source.insert(id, layout::write(&minimap).unwrap());
}

pub(super) async fn wait_for_bot(
    bot: &mut Bot,
    stage: &str,
    predicate: impl Fn(&proto::ServerMessage) -> bool,
) -> proto::ServerMessage {
    timeout(WAIT, async {
        loop {
            let message = bot
                .recv()
                .await
                .unwrap_or_else(|error| panic!("{stage}: {error}"));
            if predicate(&message) {
                return message;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timeout waiting for {stage}"))
}
