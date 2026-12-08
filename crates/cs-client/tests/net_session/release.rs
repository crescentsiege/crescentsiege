//! Loads the server and client data from the same composed release.

use std::{
    fs,
    path::{Path, PathBuf},
};

use cs_client::front::roles::FrontContent;
use cs_engine::assets::{ReleaseProfile, load_item_profile};
use cs_formats::{table::Value, terrain, zone::Zone};
use cs_pack_core::{BlobHash, Channel, ReleaseManifest};
use cs_profile::{
    LoadError, ProblemKind, ProfileSource,
    engine::{engine_tables, profile_schema, terrain::TerrainSettings, zone::ZONES},
};
use cs_server::config::ContentConfig;
use cs_world::terrain::Terrain;

pub fn configure_release(config: &mut ContentConfig, path: &Path) {
    let root = canonical_release_path(path);
    assert!(root.is_dir(), "expected a packaged release directory");
    let manifest = release_file(&root, &config.channel);
    let bytes = fs::read(&manifest).expect("could not read release manifest");
    let identity = ReleaseManifest::decode_zstd(&bytes, &config.limits)
        .unwrap_or_else(|_| panic!("could not decode release manifest"))
        .identity();
    config.path = root.clone();
    config.realm = identity.realm;
    config.channel = identity.channel;
    let realm = root.join("realm.toml");
    if realm.is_file() {
        let realm = canonical_release_path(&realm);
        assert!(
            realm.starts_with(&root),
            "realm file must stay inside the release"
        );
        config.realm_file = Some(realm);
    }
}

pub fn stored_release_hash(config: &ContentConfig, channel: &Channel) -> [u8; 32] {
    let path = config.release_dir.as_deref().unwrap_or(&config.path);
    let path = canonical_release_path(path);
    let file = if path.is_dir() {
        release_file(&path, channel)
    } else {
        path
    };
    let bytes = fs::read(file).expect("could not read stored release manifest");
    *BlobHash::digest(&bytes).as_bytes()
}

fn canonical_release_path(path: &Path) -> PathBuf {
    let forbidden = Path::new("/srv/cs");
    assert!(!path.starts_with(forbidden), "expected a packaged release path");
    let resolved = path
        .canonicalize()
        .expect("expected an accessible packaged release path");
    assert!(
        !resolved.starts_with(forbidden),
        "expected a packaged release path"
    );
    resolved
}

fn release_file(root: &Path, channel: &Channel) -> PathBuf {
    let channel_release = root.join("channels").join(format!("{channel}.release"));
    let marker = root.join("current");
    let file = if channel_release.is_file() {
        channel_release
    } else if marker.is_file() {
        let marker = canonical_release_path(&marker);
        assert!(
            marker.starts_with(root),
            "current marker must stay inside the release"
        );
        let current = fs::read_to_string(marker).expect("could not read the current marker");
        root.join(current.trim())
    } else {
        let channels = canonical_release_path(&root.join("channels"));
        assert!(
            channels.starts_with(root),
            "channels must stay inside the release"
        );
        let mut files = fs::read_dir(channels)
            .expect("could not list release channels")
            .map(|entry| entry.expect("could not read a channel entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "release"));
        let file = files.next().expect("expected a .release file");
        assert!(files.next().is_none(), "select a release with a current marker");
        file
    };
    let file = canonical_release_path(&file);
    assert!(file.starts_with(root), "manifest must stay inside the release");
    file
}

pub fn front_content(source: &ReleaseProfile<'_>) -> FrontContent {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let (items, _) = load_item_profile(source, &schema, &tables).unwrap_or_else(|error| {
        // Report the failure without printing authored profile values or asset names.
        let Some(error) = error.downcast_ref::<LoadError>() else {
            panic!("client rule sandbox load failed");
        };
        let missing_parts = |key| {
            error.problems.iter().filter(|problem| {
                problem.key.as_deref() == Some(key) && matches!(problem.kind, ProblemKind::MissingFile(_))
            }).count()
        };
        panic!(
            "client profile load failed ({} problems, {} missing declared value groups, {} missing declared table schemas)",
            error.problems.len(),
            missing_parts("parts.values"),
            missing_parts("parts.tables"),
        );
    });
    FrontContent::load(items.profile().clone(), source)
        .unwrap_or_else(|_| panic!("client front content load failed"))
}

pub fn ground(source: &ReleaseProfile<'_>, content: &FrontContent, zone: u16) -> Terrain {
    let row = content
        .tables
        .get(ZONES)
        .and_then(|zones| zones.get(u32::from(zone)))
        .expect("missing client zone row");
    let Some(Value::Asset(asset)) = row.get("zone") else {
        panic!("missing client zone asset");
    };
    let read = |id| {
        source
            .read(id, usize::MAX)
            .unwrap_or_else(|_| panic!("could not read client zone geometry"))
    };
    let zone = Zone::from_slice(&read(asset)).unwrap_or_else(|_| panic!("could not decode client zone"));
    terrain::read(&read(&zone.header.terrain))
        .and_then(|asset| Terrain::new(asset, TerrainSettings::from_profile(&content.profile)))
        .unwrap_or_else(|_| panic!("could not load client terrain"))
}
