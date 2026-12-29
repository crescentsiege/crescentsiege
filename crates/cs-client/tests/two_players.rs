//! TST-056 on the synthetic release: two clients on one embedded server play the features that take two players,
//! by pointer and key input alone. One test per feature, each runnable alone by name; a feature whose steps fail
//! until an issue is fixed is ignored with that issue, and its failure names the step and the issue.

#![cfg(all(feature = "dev", feature = "dev-plaintext"))]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    fs,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use cs_client::capture::{TwoPlayerContent, TwoPlayerFeature as Feature, run_two_players};
use cs_pack_core::{ClientVersions, Limits, ReleaseIdentity, ReleaseManifest, ReleasePackage};
use cs_render::GpuDevice;
use cs_testdata::smoke;

#[test]
fn tst_056_player_menu() {
    play(Feature::PlayerMenu);
}

#[test]
fn tst_056_whisper() {
    play(Feature::Whisper);
}

#[test]
fn tst_056_trade() {
    play(Feature::Trade);
}

#[test]
fn tst_056_stall() {
    play(Feature::Stall);
}

#[test]
fn tst_056_chat_room() {
    play(Feature::ChatRoom);
}

#[test]
fn tst_056_clan_chat() {
    play(Feature::ClanChat);
}

#[test]
fn tst_056_party() {
    play(Feature::Party);
}

#[test]
fn tst_056_party_board() {
    play(Feature::PartyBoard);
}

#[test]
fn tst_056_friends() {
    play(Feature::Friends);
}

#[test]
fn tst_056_letters() {
    play(Feature::Letters);
}

#[test]
fn tst_056_clan() {
    play(Feature::Clan);
}

#[test]
fn tst_056_duel() {
    play(Feature::Duel);
}

/// Plays `feature` on a fresh synthetic two-player release and fails with the first failed step.
fn play(feature: Feature) {
    with_gpu(move |gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate_two_players(&input).unwrap();
        let release = build_release(&input, &temp.path().join("store"));
        let dir = temp.path().join("report");
        let report = run_two_players(&release, &dir, gpu, &TwoPlayerContent::synthetic(), feature).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        if let Some(failure) = report.failure() {
            panic!("{failure}");
        }
        assert!(report.passed());
    });
}

fn with_gpu(run: impl FnOnce(&GpuDevice) + Send + 'static) {
    let gpu =
        GpuDevice::headless().unwrap_or_else(|error| panic!("off-screen renderer setup failed: {error}"));
    std::thread::Builder::new()
        .name("two-players".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || run(&gpu))
        .unwrap()
        .join()
        .unwrap();
}

fn build_release(input: &Path, store: &Path) -> PathBuf {
    let limits = Limits::default();
    let hash = cs_pack::build_folder(input, store, limits).unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "synthetic".parse().unwrap(),
            channel: "live".parse().unwrap(),
            release: NonZeroU64::MIN,
        },
        time::OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: cs_testdata::PACKAGE_NAME.parse().unwrap(),
            version: semver::Version::new(1, 0, 0),
            manifest_hash: hash,
        }],
        ClientVersions {
            minimum: semver::Version::new(0, 1, 0),
            recommended: semver::Version::new(0, 1, 0),
        },
    )
    .unwrap();
    let path = store.join("channels/live.release");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, release.encode_zstd(&limits).unwrap()).unwrap();
    path
}
